//! Shader sources: the built-in defaults, loading from a directory, and CPU-side validation.

use std::path::Path;
use thrum_gen_core::{OntogenError, Result};

pub const MESH_FILE: &str = "mesh.wgsl";
pub const BACKGROUND_FILE: &str = "background.wgsl";
pub const OVERLAY_FILE: &str = "overlay.wgsl";

/// The shaders embedded in the crate, by file name. `reload_shaders` reads the same names.
pub const BUILTIN_SHADERS: [(&str, &str); 3] = [
    (MESH_FILE, include_str!("../shaders/mesh.wgsl")),
    (BACKGROUND_FILE, include_str!("../shaders/background.wgsl")),
    (OVERLAY_FILE, include_str!("../shaders/overlay.wgsl")),
];

/// WGSL text of every shader file.
#[derive(Clone, Debug)]
pub struct ShaderSources {
    pub mesh: String,
    pub background: String,
    pub overlay: String,
}

impl ShaderSources {
    pub fn builtin() -> ShaderSources {
        ShaderSources { mesh: BUILTIN_SHADERS[0].1.to_string(), background: BUILTIN_SHADERS[1].1.to_string(), overlay: BUILTIN_SHADERS[2].1.to_string() }
    }

    /// Reads every shader file name from `dir`.
    pub fn from_dir(dir: &Path) -> Result<ShaderSources> {
        let read = |name: &str| -> Result<String> {
            let path = dir.join(name);
            std::fs::read_to_string(&path).map_err(|e| {
                OntogenError::new("shader.read_failed", format!("cannot read {}: {e}", path.display()))
                    .subject(name)
                    .hint("reload_shaders expects every built-in shader file name in the directory")
            })
        };
        Ok(ShaderSources { mesh: read(MESH_FILE)?, background: read(BACKGROUND_FILE)?, overlay: read(OVERLAY_FILE)? })
    }

    /// `(file name, source)` pairs in a fixed order.
    pub fn files(&self) -> [(&'static str, &str); 3] {
        [(MESH_FILE, &self.mesh), (BACKGROUND_FILE, &self.background), (OVERLAY_FILE, &self.overlay)]
    }
}

/// The error returned when a shader file does not compile.
pub fn compile_failed(file: &str, detail: impl std::fmt::Display) -> OntogenError {
    OntogenError::new("shader.compile_failed", format!("{file} failed to compile: {detail}"))
        .subject(file)
        .hint("fix the WGSL error; the previous shaders stay active")
}

/// Parses and validates WGSL on the CPU with naga (no GPU involved), with the error text including
/// source locations.
pub fn validate_wgsl(file: &str, source: &str) -> Result<()> {
    use wgpu::naga::front::wgsl;
    use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};

    let module = wgsl::parse_str(source).map_err(|e| compile_failed(file, e.emit_to_string(source)))?;
    Validator::new(ValidationFlags::all(), Capabilities::all()).validate(&module).map_err(|e| compile_failed(file, e.emit_to_string(source)))?;
    Ok(())
}
