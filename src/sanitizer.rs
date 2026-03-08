use lopdf::{Document, Object, Dictionary};
use std::collections::HashSet;
use std::path::Path;

pub struct Sanitizer;

impl Sanitizer {
    pub fn new() -> Self {
        Self
    }

    pub fn sanitize(&mut self, input_path: &Path, output_path: &Path) -> anyhow::Result<()> {
        // Load the PDF
        let mut doc = Document::load(input_path)
            .map_err(|e| anyhow::anyhow!("Failed to load PDF: {}", e))?;

        // Decompress all streams first so we can modify content
        doc.decompress();

        // First pass: find and remove annotation objects with manualslib URI
        let annotations_to_remove = self.find_annotation_objects(&doc);

        // Second pass: find first and last pages (watermarks)
        let pages_to_remove = self.find_watermark_pages(&doc);

        // Remove annotation objects by replacing with empty dictionary
        for obj_id in &annotations_to_remove {
            if let Some(obj) = doc.objects.get_mut(&(*obj_id, 0)) {
                *obj = Object::Dictionary(Dictionary::new());
            }
        }

        // Remove page objects and update Pages tree
        self.remove_pages(&mut doc, &pages_to_remove)?;

        // Clean metadata
        self.clean_metadata(&mut doc)?;

        // Clean /Annots references in remaining pages
        self.clean_annots_references(&mut doc, &annotations_to_remove)?;

        // Remove watermark text from content streams
        self.clean_watermark_text(&mut doc)?;

        // Update xref and save
        doc.renumber_objects();
        doc.compress();

        // Save the document
        doc.save(output_path)
            .map_err(|e| anyhow::anyhow!("Failed to save PDF: {}", e))?;

        Ok(())
    }

    /// Find annotation objects with manualslib URI
    fn find_annotation_objects(&self, doc: &Document) -> HashSet<u32> {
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

        // Also find array objects that only reference these annotations
        let array_objects = self.find_annotation_arrays(doc, &to_remove);
        to_remove.extend(array_objects);

        to_remove
    }

    /// Find array objects containing only annotation references
    fn find_annotation_arrays(&self, doc: &Document, annotation_objects: &HashSet<u32>) -> HashSet<u32> {
        let mut array_objects = HashSet::new();

        for (obj_id, obj) in doc.objects.iter() {
            if let Object::Array(arr) = obj {
                let mut all_annotations = true;
                let mut has_refs = false;

                for item in arr {
                    if let Object::Reference(id) = item {
                        has_refs = true;
                        if !annotation_objects.contains(&id.0) {
                            all_annotations = false;
                            break;
                        }
                    }
                }

                if has_refs && all_annotations {
                    array_objects.insert(obj_id.0);
                }
            }
        }

        array_objects
    }

    /// Find first and last pages (ManualsLib watermarks)
    fn find_watermark_pages(&self, doc: &Document) -> Vec<u32> {
        let mut pages_to_remove = Vec::new();

        // Get the root catalog
        if let Ok(catalog_id) = doc.trailer.get(b"Root").and_then(|o| o.as_reference()) {
            if let Ok(catalog) = doc.get_dictionary(catalog_id) {
                if let Ok(pages_id) = catalog.get(b"Pages").and_then(|o| o.as_reference()) {
                    if let Ok(pages_dict) = doc.get_dictionary(pages_id) {
                        if let Ok(kids) = pages_dict.get(b"Kids").and_then(|o| o.as_array()) {
                            if kids.len() >= 2 {
                                // First and last kids are watermarks
                                if let Some(Object::Reference(first)) = kids.first() {
                                    pages_to_remove.push(first.0);
                                }
                                if let Some(Object::Reference(last)) = kids.last() {
                                    if last.0 != pages_to_remove.first().copied().unwrap_or(0) {
                                        pages_to_remove.push(last.0);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        pages_to_remove
    }

    /// Remove pages and update Pages tree
    fn remove_pages(&self, doc: &mut Document, pages_to_remove: &[u32]) -> anyhow::Result<()> {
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
                    if keep { kids_count += 1; }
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

    /// Clean /Annots references in pages
    fn clean_annots_references(&self, doc: &mut Document, objects_to_remove: &HashSet<u32>) -> anyhow::Result<()> {
        for (_, obj) in doc.objects.iter_mut() {
            if let Object::Dictionary(dict) = obj {
                // Check if this is a page with /Annots
                if let Ok(type_name) = dict.get(b"Type").and_then(|o| o.as_name()) {
                    if type_name == b"Page" {
                        if let Ok(annots) = dict.get_mut(b"Annots") {
                            if let Object::Array(arr) = annots {
                                arr.retain(|item| {
                                    if let Object::Reference(id) = item {
                                        !objects_to_remove.contains(&id.0)
                                    } else {
                                        true
                                    }
                                });
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Clean metadata
    fn clean_metadata(&self, doc: &mut Document) -> anyhow::Result<()> {
        // Get Info dictionary
        if let Ok(info_id) = doc.trailer.get(b"Info").and_then(|o| o.as_reference()) {
            if let Ok(info_dict) = doc.get_dictionary_mut(info_id) {
                // Remove or clean fields containing manualslib
                let keys_to_check: &[&[u8]] = &[b"Title", b"Author", b"Subject", b"Keywords"];

                for key in keys_to_check {
                    if let Ok(value) = info_dict.get_mut(*key) {
                        if let Object::String(s, _) = value {
                            if std::str::from_utf8(s).unwrap_or("").to_lowercase().contains("manualslib") {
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
    fn clean_watermark_text(&self, doc: &mut Document) -> anyhow::Result<()> {
        for (_, obj) in doc.objects.iter_mut() {
            if let Object::Stream(stream) = obj {
                let content = std::str::from_utf8(&stream.content).unwrap_or("");

                // Check if this content contains watermark patterns
                if content.contains("Downloaded from") || content.contains("Manualslib") {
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
}

/// Remove watermark content block from stream
fn remove_watermark_block(content: &[u8]) -> Vec<u8> {
    let content_str = std::str::from_utf8(content).unwrap_or("");
    let mut result = content_str.to_string();

    // Patterns to remove watermark text and operators
    let patterns: &[&str] = &[
        // Full watermark block pattern
        r"(?s)BT[^E]*?0\.412\s+0\.412\s+0\.412\s+rg[^E]*?\(Downloaded\s+from\s*\)Tj.*?\(www\.Manualslib\.com\)Tj.*?\(manuals\s+search\s+engine\)Tj[^E]*?ET",
        // Individual text elements
        r"\(Downloaded\s+from\s*\)Tj",
        r"\(www\.Manualslib\.com\)Tj",
        r"\(manuals\s+search\s+engine\)Tj",
        r"\(Manualslib\.com\)Tj",
    ];

    for pattern in patterns {
        if let Ok(re) = regex::Regex::new(pattern) {
            result = re.replace_all(&result, "").to_string();
        }
    }

    // Clean up empty BT/ET blocks
    result = regex::Regex::new(r"(?s)BT\s*ET").unwrap().replace_all(&result, "").to_string();

    result.into_bytes()
}

impl Default for Sanitizer {
    fn default() -> Self {
        Self::new()
    }
}
