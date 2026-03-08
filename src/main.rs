use clap::Parser;
use std::path::PathBuf;

mod sanitizer;

use sanitizer::Sanitizer;

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    #[arg(required = true)]
    input_files: Vec<PathBuf>,

    #[arg(short, long)]
    output_dir: Option<PathBuf>,

    #[arg(short, long, default_value_t = false)]
    verbose: bool,
}

fn generate_output_path(input: &PathBuf, output_dir: Option<&PathBuf>) -> PathBuf {
    let stem = input.file_stem().unwrap().to_string_lossy();
    let ext = input.extension().unwrap_or_default();
    let new_name = format!("{}-mlsanitized.{}", stem, ext.to_string_lossy());
    match output_dir {
        Some(dir) => dir.join(new_name),
        None => input.with_file_name(new_name),
    }
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    for input_file in &args.input_files {
        if !input_file.exists() {
            eprintln!("Error: File not found: {:?}", input_file);
            continue;
        }

        let output_file = generate_output_path(input_file, args.output_dir.as_ref());

        if args.verbose {
            eprintln!("Processing: {:?}", input_file);
        }

        let mut sanitizer = Sanitizer::new();
        if let Err(e) = sanitizer.sanitize(input_file, &output_file) {
            eprintln!("Failed to process {:?}: {}", input_file, e);
            continue;
        }

        if args.verbose {
            eprintln!("Sanitized: {:?}", output_file);
        }
    }

    if args.verbose {
        eprintln!("Done. Processed {} file(s).", args.input_files.len());
    }

    Ok(())
}
