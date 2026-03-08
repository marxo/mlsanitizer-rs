# MLSanitizer-rs 🦀

Rust reimplementation of [ed7n/mlsanitizer](https://github.com/ed7n/mlsanitizer) - a tool to sanitize PDFs downloaded from ManualsLib by removing watermarks, tracking metadata, and embedded references.

## 🚀 Quick Start

```bash
# Build
cargo build --release

# Run
./mlsanitizer manual.pdf

# Verbose mode + multiple files
./mlsanitizer -v file1.pdf file2.pdf

# Custom output directory
./mlsanitizer -o ./cleaned/ manual.pdf
