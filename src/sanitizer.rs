use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

pub fn sanitize(input_path: &Path, output_path: &Path) -> anyhow::Result<()> {
    // Load the PDF
    let mut doc =
        Document::load(input_path).map_err(|e| anyhow::anyhow!("Failed to load PDF: {}", e))?;

    // Decompress all streams first so we can modify content
    doc.decompress();

    // Find branding pages first: page detection counts manualslib link
    // annotations, which find_annotation_objects below blanks out.
    let pages_to_remove = find_watermark_pages(&doc);

    // Find annotation objects with manualslib URI
    let annotations_to_remove = find_annotation_objects(&doc);

    // Remove annotation objects by replacing with empty dictionary
    for obj_id in &annotations_to_remove {
        if let Some(obj) = doc.objects.get_mut(&(*obj_id, 0)) {
            *obj = Object::Dictionary(Dictionary::new());
        }
    }

    // Prune every reference to a removed annotation from all arrays.
    // Covers direct /Annots arrays and indirect /Annots N 0 R objects.
    for obj in doc.objects.values_mut() {
        if let Object::Array(arr) = obj {
            arr.retain(
                |it| !matches!(it, Object::Reference(r) if annotations_to_remove.contains(&r.0)),
            );
        }
    }

    // Remove page objects and update Pages tree
    remove_pages(&mut doc, &pages_to_remove)?;

    // Clean metadata
    clean_metadata(&mut doc)?;

    // Remove watermark text from content streams
    clean_watermark_text(&mut doc)?;

    // Update xref and save
    doc.renumber_objects();
    doc.compress();

    // Fix stale /Length left by content edits so the output isn't malformed.
    normalize_stream_lengths(&mut doc);

    // Save the document
    doc.save(output_path)
        .map_err(|e| anyhow::anyhow!("Failed to save PDF: {}", e))?;

    Ok(())
}

/// Find annotation objects with manualslib URI
fn find_annotation_objects(doc: &Document) -> HashSet<u32> {
    let mut to_remove = HashSet::new();

    for (obj_id, obj) in doc.objects.iter() {
        if let Object::Dictionary(dict) = obj {
            // Check if this is an annotation
            let is_link = dict
                .get(b"Subtype")
                .ok()
                .and_then(|o| o.as_name().ok())
                .map(|n| n == b"Link")
                .unwrap_or(false);

            if is_link {
                let mut has_manualslib = false;

                // Check for manualslib URI in /A dictionary
                if let Ok(a) = dict.get(b"A").and_then(|o| o.as_dict()) {
                    if let Ok(uri) = a.get(b"URI").and_then(|o| o.as_str()) {
                        let uri_str = std::str::from_utf8(uri).unwrap_or("");
                        if uri_str.to_lowercase().contains("manualslib") {
                            has_manualslib = true;
                        }
                    }
                }

                // Also check direct URI in annotation
                if let Ok(uri) = dict.get(b"URI").and_then(|o| o.as_str()) {
                    let uri_str = std::str::from_utf8(uri).unwrap_or("");
                    if uri_str.to_lowercase().contains("manualslib") {
                        has_manualslib = true;
                    }
                }

                if has_manualslib {
                    to_remove.insert(obj_id.0);
                }
            }
        }
    }

    to_remove
}

/// Find first and last pages (ManualsLib watermarks)
/// Find ManualsLib branding pages: first/last page, size outlier, AND carries
/// ManualsLib's own chrome. ManualsLib wraps manuals in cover/back pages that are
/// physically a different MediaBox than the real document pages (verified: real
/// pages 612x792, branding 596x902 / 596x709). The watermark *text* and the
/// watermark footer *link* appear on every page, so neither discriminates alone —
/// the conjunction of (end) + (size outlier) + (branding chrome) does.
// ponytail: branding-chrome marker = >= 2 manualslib link annotations (cover/back
// nav has many; a content page only has the single footer link). A real odd-sized
// first/last page with no ManualsLib links is kept (false negative, safe).
fn find_watermark_pages(doc: &Document) -> Vec<u32> {
    // Effective size of every page (resolving /Parent inheritance).
    let sizes: Vec<(ObjectId, (i32, i32))> = doc
        .page_iter()
        .filter_map(|id| page_size(doc, id).map(|s| (id, s)))
        .collect();
    if sizes.len() < 2 {
        return Vec::new();
    }

    // Dominant size = the "real" document size.
    let mut counts: HashMap<(i32, i32), usize> = HashMap::new();
    for (_, size) in &sizes {
        *counts.entry(*size).or_insert(0) += 1;
    }
    let Some(&doc_size) = counts.iter().max_by_key(|(_, c)| **c).map(|(s, _)| s) else {
        return Vec::new();
    };

    // Only the first and last pages can be ManualsLib branding; a size outlier
    // in the middle is real content, not branding.
    let (Some(first), Some(last)) = (sizes.first(), sizes.last()) else {
        return Vec::new();
    };
    let mut to_remove = Vec::new();
    for (id, size) in [first, last] {
        let is_branding = *size != doc_size
            && doc
                .get_dictionary(*id)
                .map(|p| page_manualslib_link_count(doc, p) >= 2)
                .unwrap_or(false);
        if is_branding {
            to_remove.push(id.0);
        }
    }
    to_remove
}

/// Count link annotations on a page that point to manualslib. The cover/back
/// chrome (breadcrumbs, TOC, "Other projects") has many; a content page only has
/// the single watermark footer link. >= 2 therefore means ManualsLib branding.
fn page_manualslib_link_count(doc: &Document, page: &Dictionary) -> usize {
    let annots = match page.get(b"Annots") {
        Ok(Object::Array(a)) => a,
        Ok(Object::Reference(r)) => match doc.get_object(*r) {
            Ok(Object::Array(a)) => a,
            _ => return 0,
        },
        _ => return 0,
    };
    let mut count = 0;
    for a in annots {
        let Ok(id) = a.as_reference() else { continue };
        let Ok(annot) = doc.get_dictionary(id) else {
            continue;
        };
        if !matches!(
            annot.get(b"Subtype").and_then(|s| s.as_name()),
            Ok(name) if name == b"Link"
        ) {
            continue;
        }
        let is_ml = annot
            .get(b"A")
            .and_then(|o| o.as_dict())
            .and_then(|a| a.get(b"URI"))
            .and_then(|u| u.as_str())
            .map(|u| {
                std::str::from_utf8(u)
                    .unwrap_or("")
                    .to_lowercase()
                    .contains("manualslib")
            })
            .unwrap_or(false);
        if is_ml {
            count += 1;
        }
    }
    count
}

/// Resolve a page's effective MediaBox, walking /Parent if the page inherits it.
/// Returns the size quantized to integer points (tolerates tiny fp drift).
fn page_size(doc: &Document, page_id: ObjectId) -> Option<(i32, i32)> {
    let mut cur = Some(page_id);
    while let Some(id) = cur {
        let Ok(dict) = doc.get_dictionary(id) else {
            break;
        };
        if let Ok(b) = dict.get(b"MediaBox").and_then(|o| o.as_array()) {
            if b.len() == 4 {
                let w = b[2].as_float().unwrap_or(0.0) - b[0].as_float().unwrap_or(0.0);
                let h = b[3].as_float().unwrap_or(0.0) - b[1].as_float().unwrap_or(0.0);
                if w > 0.0 && h > 0.0 {
                    return Some((w.round() as i32, h.round() as i32));
                }
            }
        }
        cur = dict.get(b"Parent").and_then(|o| o.as_reference()).ok();
    }
    None
}

/// Remove pages and update Pages tree
fn remove_pages(doc: &mut Document, pages_to_remove: &[u32]) -> anyhow::Result<()> {
    // Get Pages object
    let catalog_id = doc.trailer.get(b"Root").and_then(|o| o.as_reference())?;
    let catalog = doc.get_dictionary(catalog_id)?;
    let pages_id = catalog.get(b"Pages").and_then(|o| o.as_reference())?;
    let pages_dict = doc.get_dictionary_mut(pages_id)?;

    // Update Kids array
    let mut kids_count = 0;
    if let Ok(kids) = pages_dict.get_mut(b"Kids").and_then(|o| o.as_array_mut()) {
        kids.retain(|kid| {
            if let Object::Reference(id) = kid {
                let keep = !pages_to_remove.contains(&id.0);
                if keep {
                    kids_count += 1;
                }
                keep
            } else {
                kids_count += 1;
                true
            }
        });
    }

    // Update Count
    if let Ok(count) = pages_dict.get_mut(b"Count") {
        *count = Object::Integer(kids_count as i64);
    }

    // Remove page objects
    for &page_id in pages_to_remove {
        let _ = doc.remove_object(&(page_id, 0));
    }

    Ok(())
}

/// Clean metadata
fn clean_metadata(doc: &mut Document) -> anyhow::Result<()> {
    // Get Info dictionary
    if let Ok(info_id) = doc.trailer.get(b"Info").and_then(|o| o.as_reference()) {
        if let Ok(info_dict) = doc.get_dictionary_mut(info_id) {
            // Remove or clean fields containing manualslib
            let keys_to_check: &[&[u8]] = &[b"Title", b"Author", b"Subject", b"Keywords"];

            for key in keys_to_check {
                if let Ok(value) = info_dict.get_mut(*key) {
                    if let Object::String(s, _) = value {
                        if std::str::from_utf8(s)
                            .unwrap_or("")
                            .to_lowercase()
                            .contains("manualslib")
                        {
                            // Clear the field
                            *value = Object::String(vec![], lopdf::StringFormat::Literal);
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

/// Remove watermark text from content streams
fn clean_watermark_text(doc: &mut Document) -> anyhow::Result<()> {
    for (_, obj) in doc.objects.iter_mut() {
        if let Object::Stream(stream) = obj {
            // Check if this content contains watermark patterns
            if has_watermark_marker(&stream.content) {
                // Remove the entire watermark block
                let new_content = remove_watermark_block(&stream.content);
                if new_content != stream.content {
                    stream.content = new_content;
                }
            }
        }
    }

    Ok(())
}

/// Normalize every stream's /Length to its actual content length. Editing a
/// stream's content (clean_watermark_text) without fixing /Length yields a PDF
/// readers reject ("missing endstream" / wrong stream length). Run after compress
/// so the value matches the final (compressed) bytes.
fn normalize_stream_lengths(doc: &mut Document) {
    for (_, obj) in doc.objects.iter_mut() {
        if let Object::Stream(ref mut stream) = obj {
            let len = stream.content.len() as i64;
            match stream.dict.get_mut(b"Length") {
                Ok(l) => *l = Object::Integer(len),
                Err(_) => {
                    let _ = stream.dict.set(b"Length", len);
                }
            }
        }
    }
}

/// True if a content stream carries the ManualsLib watermark branding.
fn has_watermark_marker(content: &[u8]) -> bool {
    let s = std::str::from_utf8(content).unwrap_or("");
    s.contains("Downloaded from") || s.contains("Manualslib")
}

/// Remove watermark content block from stream
fn remove_watermark_block(content: &[u8]) -> Vec<u8> {
    // ponytail: regex heuristic for PDF text ops, breaks if 'E' appears mid-operator
    let patterns = watermark_patterns();
    let content_str = std::str::from_utf8(content).unwrap_or("");
    let mut result = content_str.to_string();

    for re in patterns {
        result = re.replace_all(&result, "").to_string();
    }

    // Clean up empty BT/ET blocks
    result = regex::Regex::new(r"(?s)BT\s*ET")
        .unwrap()
        .replace_all(&result, "")
        .to_string();

    result.into_bytes()
}

/// Compile watermark regexes once per process.
fn watermark_patterns() -> &'static [regex::Regex] {
    static P: OnceLock<Vec<regex::Regex>> = OnceLock::new();
    P.get_or_init(|| {
        vec![
            regex::Regex::new(r"(?s)BT[^E]*?0\.412\s+0\.412\s+0\.412\s+rg[^E]*?\(Downloaded\s+from\s*\)Tj.*?\(www\.Manualslib\.com\)Tj.*?\(manuals\s+search\s+engine\)Tj[^E]*?ET").unwrap(),
            regex::Regex::new(r"\(Downloaded\s+from\s*\)Tj").unwrap(),
            regex::Regex::new(r"\(www\.Manualslib\.com\)Tj").unwrap(),
            regex::Regex::new(r"\(manuals\s+search\s+engine\)Tj").unwrap(),
            regex::Regex::new(r"\(Manualslib\.com\)Tj").unwrap(),
        ]
    }).as_slice()
}
