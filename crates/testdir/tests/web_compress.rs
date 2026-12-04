//! web/compress.sh, which gives each file of the web build its brotli and gzip twins, fails when either
//! compressor does: a build without its `.br` files must not pass.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// A stand-in for `tool` on the PATH under `bin`: writes `<file>.<ext>` for its last argument, or fails.
fn fake(bin: &Path, tool: &str, ext: &str, works: bool) {
    let body = if works { format!("for f; do :; done; cp \"$f\" \"$f.{ext}\"") } else { "exit 1".into() };
    let path = bin.join(tool);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn compression_fails_when_either_compressor_does() {
    let script = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../web/compress.sh");
    for (brotli, gzip) in [(true, true), (false, true), (true, false)] {
        let dist = nori_testdir::TempDir::new("compress-dist");
        let bin = nori_testdir::TempDir::new("compress-bin");
        fs::write(dist.join("app.js"), "let a = 1;").unwrap();
        fake(&bin, "brotli", "br", brotli);
        fake(&bin, "gzip", "gz", gzip);
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        let status = Command::new("bash").arg(&script).arg(dist.path()).env("PATH", path).status().unwrap();
        assert_eq!(status.success(), brotli && gzip, "brotli works: {brotli}, gzip works: {gzip}");
        if status.success() {
            assert!(dist.join("app.js.br").is_file() && dist.join("app.js.gz").is_file());
        }
    }
}
