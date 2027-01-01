//! Keep edited values out of the generated Rust in local debug builds.
//!
//! Slint embeds a value at every use. Give each occurrence its own position in
//! a small archive linked into the executable. If only values change, sccache
//! can reuse the UI library. The linker still sees the new values.
//!
//! Release, preview and CI builds always use the original expressions.

use i_slint_compiler::expression_types::EasingCurve;
use i_slint_compiler::generator::rust::literals::LiteralTable;
use std::io::Write;
use std::path::Path;
use std::process::Command;

const LIBRARY: &str = "nori_ui_literals";

fn curve(value: &EasingCurve) -> (u8, [u32; 4]) {
    use EasingCurve::*;
    let kind = match *value {
        Linear => 0,
        CubicBezier(a, b, c, d) => return (1, [a, b, c, d].map(f32::to_bits)),
        Spring(a) => return (2, [a.to_bits(), 0, 0, 0]),
        EaseInElastic => 3,
        EaseOutElastic => 4,
        EaseInOutElastic => 5,
        EaseInBounce => 6,
        EaseOutBounce => 7,
        EaseInOutBounce => 8,
    };
    (kind, [0; 4])
}

fn source(table: &LiteralTable) -> String {
    // Preserve the exact input to Slint's casts, including the sign of zero.
    let numbers: Vec<_> = table.numbers.iter().map(|n| n.to_bits()).collect();
    let curves: Vec<_> = table.curves.iter().map(curve).collect();
    format!(
        r#"#![no_std]
#[unsafe(no_mangle)] pub static NORI_UI_V2_NUMBERS: &[u64] = &{numbers:?};
#[unsafe(no_mangle)] pub static NORI_UI_V2_TEXT: &[&str] = &{:?};
#[unsafe(no_mangle)] pub static NORI_UI_V2_CHOICES: &[usize] = &{:?};
#[unsafe(no_mangle)] pub static NORI_UI_V2_CURVES: &[(u8, [u32; 4])] = &{curves:?};
"#,
        table.texts, table.choices
    )
}

pub fn build(table: &LiteralTable, out: &Path, generated: &Path) -> Result<(), String> {
    let source_path = out.join("literals.rs");
    std::fs::write(&source_path, source(table)).map_err(|error| error.to_string())?;
    let compiler = std::env::var_os("RUSTC").ok_or("missing rustc")?;
    let target = std::env::var_os("TARGET").ok_or("missing target")?;
    let result = Command::new(compiler)
        .args([
            "--edition=2021",
            "--crate-type=rlib",
            "--crate-name",
            LIBRARY,
            "-Cembed-bitcode=no",
            "--target",
        ])
        .arg(target)
        .arg(&source_path)
        .arg("-o")
        .arg(out.join(format!("lib{LIBRARY}.a")))
        .output()
        .map_err(|error| error.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned());
    }

    // Let the final binary link the new archive even when the UI rlib is cached.
    std::fs::OpenOptions::new()
        .append(true)
        .open(generated)
        .and_then(|mut file| file.write_all(READERS.as_bytes()))
        .map_err(|error| error.to_string())?;
    println!("cargo:rustc-link-search=native={}", out.display());
    Ok(())
}

const READERS: &str = r#"
#[allow(dead_code)]
mod nori_literals {
    use slint::private_unstable_api::re_exports as sp;
    // SAFETY: build.rs emits both declarations and definitions with the same compiler,
    // target and element types. The slices carry their lengths. Indexing is checked.
    #[link(name = "nori_ui_literals", kind = "static", modifiers = "-bundle")]
    unsafe extern "C" {} // Only schedules the archive. All symbols use the Rust ABI.
    unsafe extern "Rust" {
        safe static NORI_UI_V2_NUMBERS: &'static [u64];
        safe static NORI_UI_V2_TEXT: &'static [&'static str];
        safe static NORI_UI_V2_CHOICES: &'static [usize];
        safe static NORI_UI_V2_CURVES: &'static [(u8, [u32; 4])];
    }
    pub fn nori_f64(slot: usize) -> f64 { f64::from_bits(NORI_UI_V2_NUMBERS[slot]) }
    pub fn nori_f32(slot: usize) -> f32 { nori_f64(slot) as f32 }
    pub fn nori_i32(slot: usize) -> i32 { nori_f64(slot) as i32 }
    pub fn nori_i64(slot: usize) -> i64 { nori_f64(slot) as i64 }
    pub fn nori_text(slot: usize) -> sp::SharedString { sp::SharedString::from(NORI_UI_V2_TEXT[slot]) }
    pub fn nori_choice(slot: usize) -> usize { NORI_UI_V2_CHOICES[slot] }
    pub fn nori_bool(slot: usize) -> bool { nori_choice(slot) != 0 }
    pub fn nori_curve(slot: usize) -> sp::EasingCurve {
        use sp::EasingCurve::*;
        let (kind, data) = NORI_UI_V2_CURVES[slot];
        match kind {
            0 => Linear,
            1 => CubicBezier(data.map(f32::from_bits)),
            2 => Spring(f32::from_bits(data[0])),
            3 => EaseInElastic,
            4 => EaseOutElastic,
            5 => EaseInOutElastic,
            6 => EaseInBounce,
            7 => EaseOutBounce,
            8 => EaseInOutBounce,
            _ => unreachable!(),
        }
    }
}
"#;

// A test target using the compiler would build it a second time for the app's
// target. Check the real generator on the host while CI builds the interface.
pub fn check_generator(out: &Path) {
    use i_slint_compiler::generator::rust::literals::with_literal_table;

    let input = out.join("literal-check.slint");
    let output = out.join("literal-check.rs");
    let compile = |ui: &str| {
        std::fs::write(&input, ui).unwrap();
        let config = slint_build::CompilerConfiguration::new().with_style("cupertino".into());
        slint_build::compile_with_output_path(&input, &output, config).unwrap();
        std::fs::read_to_string(&output).unwrap()
    };
    let ui = r#"
        export enum Item { first, second }
        export component Test inherits Window {
            in-out property <float> radius: 20;
            in-out property <float> gap: 20;
            in-out property <string> label: "a \"λ\" line\n";
            in-out property <bool> flag: true;
            in-out property <Item> item: Item.first;
            in-out property <color> tint: #ffffff;
            animate radius { duration: 320ms; easing: cubic-bezier(0.2, 0.9, 0.3, 1.2); }
        }"#;
    let plain = compile(ui);
    let (program, original) = with_literal_table(|| compile(ui));
    assert!(original.texts.iter().any(|s| s == "a \"λ\" line\n"));
    assert!(!plain.contains("nori_literals"));
    for (old, new) in [
        ("gap: 20", "gap: -21.25"),
        ("λ", "🦀"),
        ("true", "false"),
        ("Item.first", "Item.second"),
        ("#ffffff", "#f4f0e8"),
        ("320ms", "280ms"),
        ("cubic-bezier(0.2, 0.9, 0.3, 1.2)", "linear"),
    ] {
        let (changed, values) = with_literal_table(|| compile(&ui.replace(old, new)));
        assert!(program == changed, "{old} changed the program");
        assert!(
            source(&original) != source(&values),
            "{old} did not change the archive"
        );
    }
    let (changed, _) = with_literal_table(|| compile(&ui.replace("gap: 20", "gap: radius + 1")));
    assert!(program != changed);
    assert!(plain == compile(ui));

    let mut table = LiteralTable::default();
    table.numbers.extend([-0.0, f64::from_bits(1), f64::MAX]);
    assert!(source(&table).contains(&format!(
        "{:?}",
        [(-0.0_f64).to_bits(), 1, f64::MAX.to_bits()]
    )));
    assert_eq!(curve(&EasingCurve::Spring(-0.0)).1[0], (-0.0_f32).to_bits());
}
