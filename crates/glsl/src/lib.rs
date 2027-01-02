//! The compositor uses the same WGSL source directly on WebGPU.

pub struct Shader {
    desktop: &'static str,
    embedded: &'static str,
    pub bindings: &'static [(&'static str, i32)],
}

impl Shader {
    pub fn source(&self, embedded: bool) -> &'static str {
        if embedded {
            self.embedded
        } else {
            self.desktop
        }
    }
}

macro_rules! shader {
    ($name:literal, $bindings:expr) => {
        Shader {
            desktop: include_str!(concat!(env!("NORI_GENERATED_SOURCE_DIR"), "/", $name, ".glsl")),
            embedded: include_str!(concat!(env!("NORI_GENERATED_SOURCE_DIR"), "/", $name, "_es.glsl")),
            bindings: $bindings,
        }
    };
    ($name:literal) => {
        shader!($name, include!(concat!(env!("NORI_GENERATED_SOURCE_DIR"), "/", $name, ".bindings")))
    };
}

pub const VERTEX: Shader = shader!("vs", &[]);
pub const TEXTURE: Shader = shader!("vs_texture", &[]);
pub const COPY: Shader = shader!("fs_copy");
pub const OPAQUE: Shader = shader!("fs_opaque");
pub const DOWN: Shader = shader!("fs_down");
pub const TINT: Shader = shader!("fs_tint");
pub const PILL: Shader = shader!("fs_pill");
pub const PLATE: Shader = shader!("fs_plate");
pub const FADE: Shader = shader!("fs_fade");
pub const FOCUS: Shader = shader!("fs_focus");
