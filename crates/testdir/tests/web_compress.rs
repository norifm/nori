//! web/compress.sh, which gives each file of the web build its brotli and gzip twins, fails when either
//! compressor does: a build without its `.br` files must not pass.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// A format line separates encoded bytes from the original. Like a checksum failure, a bad
/// header makes the decoder fail even after it has sent the whole payload to cmp.
fn fake(bin: &Path, tool: &str, ext: &str, works: bool) {
    let body = if works {
        format!(r#"for f; do :; done; {{ echo {ext}; cat "$f"; }} > "$f.{ext}""#)
    } else {
        "exit 1".into()
    };
    let path = bin.join(tool);
    let script = format!(r#"#!/bin/sh
if [ "$1" = -dc ]; then
    exec < "$2"
    read -r header
    cat
    [ "$header" = "{ext}" ]
else
    {body}
fi
"#);
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn compress(dist: &Path, bin: &Path, previous: Option<&Path>) -> bool {
    let script = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../web/compress.sh");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    Command::new("bash").arg(script).arg(dist).args(previous).env("PATH", path).status().unwrap().success()
}

#[test]
fn compression_fails_when_either_compressor_does() {
    for (brotli, gzip) in [(true, true), (false, true), (true, false)] {
        let dist = nori_testdir::TempDir::new("compress-dist");
        let bin = nori_testdir::TempDir::new("compress-bin");
        fs::write(dist.join("app.js"), "let a = 1;").unwrap();
        fake(&bin, "brotli", "br", brotli);
        fake(&bin, "gzip", "gz", gzip);
        let success = compress(&dist, &bin, None);
        assert_eq!(success, brotli && gzip, "brotli works: {brotli}, gzip works: {gzip}");
        if success {
            assert_eq!(fs::read(dist.join("app.js.br")).unwrap(), b"br\nlet a = 1;");
            assert_eq!(fs::read(dist.join("app.js.gz")).unwrap(), b"gz\nlet a = 1;");
        }
    }
}

#[test]
fn reuse_depends_on_the_decoded_bytes() {
    let dist = nori_testdir::TempDir::new("web-assets");
    let bin = nori_testdir::TempDir::new("web-tools");
    for (name, bytes) in [("core.wasm", "old"), ("core.wasm.br", "br\nold"), ("core.wasm.gz", "gz\nold")] {
        let file = dist.join(name);
        fs::write(&file, bytes).unwrap();
        fs::File::open(file).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
    }
    fake(&bin, "brotli", "br", false);
    fake(&bin, "gzip", "gz", false);
    assert!(compress(&dist, &bin, None), "the compressors preserved the source timestamp");

    fake(&bin, "brotli", "br", true);
    for damaged in ["br\nbad", "bad\nold"] {
        fs::write(dist.join("core.wasm.br"), damaged).unwrap();
        assert!(compress(&dist, &bin, None), "only the damaged copy needs replacing");
        assert_eq!(fs::read(dist.join("core.wasm.br")).unwrap(), b"br\nold");
    }
}

#[test]
fn reuse_only_matching_encodings_from_a_previous_build() {
    let dist = nori_testdir::TempDir::new("web-dist");
    let previous = nori_testdir::TempDir::new("web-previous");
    let bin = nori_testdir::TempDir::new("web-tools");
    fs::create_dir(dist.join("pkg")).unwrap();
    fs::create_dir(previous.join("pkg")).unwrap();
    fs::write(dist.join("pkg/player.wasm"), "new").unwrap();
    fs::write(previous.join("pkg/player.wasm.br"), "br\nnew").unwrap();
    fs::write(previous.join("pkg/player.wasm.gz"), "gz\nold").unwrap();
    fake(&bin, "brotli", "br", false);
    fake(&bin, "gzip", "gz", true);
    assert!(compress(&dist, &bin, Some(&previous)));
    assert_eq!(fs::read(dist.join("pkg/player.wasm.br")).unwrap(), b"br\nnew");
    assert_eq!(fs::read(dist.join("pkg/player.wasm.gz")).unwrap(), b"gz\nnew");
}
