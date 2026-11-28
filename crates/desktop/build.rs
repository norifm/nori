fn main() {
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => glass_shaders(),
        Ok("windows") => windows_icon(),
        _ => {}
    }
}

/// Embeds `docs/brand/nori.ico` as the Windows executable's `RT_GROUP_ICON` resource so Explorer,
/// shortcuts, and pinned taskbar entries show nori's icon.
fn windows_icon() {
    let ico_path = std::path::Path::new("../../docs/brand/nori.ico");
    println!("cargo:rerun-if-changed={}", ico_path.display());
    let ico = std::fs::read(ico_path).expect("read docs/brand/nori.ico");
    let res_bytes = ico_to_res(&ico);
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let res = out.join("nori.res");
    std::fs::write(&res, &res_bytes).expect("write nori.res");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let obj = out.join("nori_icon.o");
        let windres = ["x86_64-w64-mingw32-windres", "windres"]
            .into_iter()
            .find(|tool| std::process::Command::new(tool).arg("--version").output().is_ok())
            .expect("windres needed to link Windows icon on GNU targets");
        let status = std::process::Command::new(windres).args(["-i", res.to_str().unwrap(), "-o", obj.to_str().unwrap()]).status().expect("run windres");
        assert!(status.success(), "windres failed");
        println!("cargo:rustc-link-arg-bin=nori-desktop={}", obj.display());
    } else {
        println!("cargo:rustc-link-arg-bin=nori-desktop={}", res.display());
    }
}

/// Converts a standard `.ico` file into a 32-bit Win32 `.res` resource file containing `RT_ICON` entries
/// and one `RT_GROUP_ICON` (id 1).
fn ico_to_res(ico: &[u8]) -> Vec<u8> {
    let u16_le = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let u32_le = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]);
    assert!(ico.len() >= 6 && u16_le(0) == 0 && u16_le(2) == 1, "not an ICO file");
    let count = u16_le(4) as usize;
    let mut out = Vec::new();
    // 32-byte empty resource header that marks a 32-bit .res file.
    push_res(&mut out, 0, 0, &[], 0, 0);
    let mut group = Vec::with_capacity(6 + count * 14);
    group.extend_from_slice(&ico[..6]);
    for i in 0..count {
        let dir = 6 + i * 16;
        let size = u32_le(dir + 8) as usize;
        let offset = u32_le(dir + 12) as usize;
        let id = (i + 1) as u16;
        // RT_ICON = 3.
        push_res(&mut out, 3, id, &ico[offset..offset + size], 0x1030, 0x0409);
        group.extend_from_slice(&ico[dir..dir + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    // RT_GROUP_ICON = 14, id 1 (the application's primary icon).
    push_res(&mut out, 14, 1, &group, 0x1030, 0x0409);
    out
}

fn push_res(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8], flags: u16, lang: u16) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&lang.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn glass_shaders() {
    use naga::back::glsl::{Options, PipelineOptions, Version, Writer, WriterFlags};
    println!("cargo:rerun-if-changed=src/glass.wgsl");
    let source = std::fs::read_to_string("src/glass.wgsl").unwrap();
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    let directory = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (version, suffix) in [(Version::Desktop(430), ""), (Version::Embedded { version: 300, is_webgl: false }, "_es")] {
        let options = Options { version, writer_flags: WriterFlags::empty(), ..Default::default() };
        for entry in &module.entry_points {
            let pipeline = PipelineOptions { shader_stage: entry.stage, entry_point: entry.name.clone(), multiview: None };
            let mut output = String::new();
            let reflection = Writer::new(&mut output, &module, &info, &options, &pipeline, Default::default()).unwrap().write().unwrap();
            std::fs::write(directory.join(format!("{}{suffix}.glsl", entry.name)), output).unwrap();
            if entry.stage == naga::ShaderStage::Vertex {
                let options = Options { writer_flags: WriterFlags::ADJUST_COORDINATE_SPACE, ..options.clone() };
                let mut output = String::new();
                Writer::new(&mut output, &module, &info, &options, &pipeline, Default::default()).unwrap().write().unwrap();
                std::fs::write(directory.join(format!("vs_texture{suffix}.glsl")), output).unwrap();
            }
            let mut bindings = String::new();
            let mut textures: Vec<_> = reflection.texture_mapping.into_iter().collect();
            textures.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, mapping) in textures {
                let binding = module.global_variables[mapping.texture].binding.as_ref().unwrap().binding;
                bindings.push_str(&format!("({name:?}, {}),", if binding == 1 { 0 } else { 1 }));
            }
            std::fs::write(directory.join(format!("{}{suffix}.bindings", entry.name)), format!("&[{bindings}]")).unwrap();
        }
    }
}
