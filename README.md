# MLSanitizer-rs

Rust reimplementation of [ed7n/mlsanitizer](https://github.com/ed7n/mlsanitizer) - a tool to sanitize PDFs downloaded from ManualsLib by removing watermarks, tracking metadata, and embedded references.

## AI Disclosure

This codebase was co-authored by **Qwen Code**, an AI coding assistant powered by **Qwen3.5**, a large language model developed by Alibaba Group, and Hy3 by Tencent.

## Quick Start

```bash
# Build
cargo build --release

# Run
./mlsanitizer manual.pdf

# Verbose mode + multiple files
./mlsanitizer -v file1.pdf file2.pdf

# Custom output directory
./mlsanitizer -o ./cleaned/ manual.pdf
