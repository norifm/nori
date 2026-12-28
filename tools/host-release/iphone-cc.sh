#!/usr/bin/env bash
# clang for the iPhone, for the C in Rust crates.
set -euo pipefail
exec clang -target arm64-apple-ios18.0 -isysroot "$NORI_IPHONE_SDK" "$@"
