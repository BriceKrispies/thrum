//! The `<name>.thrum.json` sidecar: everything about a creature that glTF cannot carry.
use crate::export::ExportInput;
use crate::GltfError;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thrum_core::def::CreatureDef;
use thrum_core::skeleton::Skeleton;
use thrum_core::FORMAT_VERSION;

/// The coordinate and unit conventions shared by Thrum and the GLB.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conventions {
    pub up: String,
    pub forward: String,
    pub handedness: String,
    pub units: String,
    pub bone_axis: String,
}

impl Default for Conventions {
    fn default() -> Self {
        Self { up: "+Y".into(), forward: "+Z".into(), handedness: "right".into(), units: "metres".into(), bone_axis: "+Y".into() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipInfo {
    pub name: String,
    pub frames: usize,
    pub duration: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sidecar {
    pub format_version: u32,
    pub asset_id: String,
    /// File name of the GLB next to the sidecar.
    pub glb_file: String,
    pub conventions: Conventions,
    /// Full procedural definition: morphology, personality, behaviour, motor.
    pub def: Option<CreatureDef>,
    /// Full rig metadata (roles, limits, chains, eyes, attachments, proxies).
    pub skeleton: Skeleton,
    pub part_names: Vec<String>,
    pub clips: Vec<ClipInfo>,
    /// Human-readable list of things the GLB does not carry.
    pub not_in_glb: Vec<String>,
    /// `"thrum"` or `"blender"`.
    pub source: String,
}

/// Pretty-printed JSON, conventionally `<name>.thrum.json`.
pub fn write_sidecar(path: &Path, s: &Sidecar) -> Result<(), GltfError> {
    let mut text = serde_json::to_string_pretty(s)?;
    text.push('\n');
    std::fs::write(path, text).map_err(|source| GltfError::Io { path: path.to_path_buf(), source })
}

/// Read a sidecar, rejecting a `format_version` newer than this build supports.
pub fn read_sidecar(path: &Path) -> Result<Sidecar, GltfError> {
    let text = std::fs::read_to_string(path).map_err(|source| GltfError::Io { path: path.to_path_buf(), source })?;
    let value: serde_json::Value = serde_json::from_str(&text)?;
    if let Some(found) = value.get("format_version").and_then(serde_json::Value::as_u64) {
        if found > u64::from(FORMAT_VERSION) {
            return Err(GltfError::Version { found, supported: FORMAT_VERSION });
        }
    }
    Ok(serde_json::from_value(value)?)
}

/// Build the sidecar that accompanies the GLB exported from `input`.
pub fn sidecar_for(input: &ExportInput, glb_file: &str, def: Option<&CreatureDef>) -> Sidecar {
    let mut skeleton = input.skeleton.clone();
    skeleton.refresh_rest_world();
    let not_in_glb = [
        "procedural eye shading: iris, pupil and eyelids are shader-driven; the GLB carries baked vertex colours only",
        "painted decal strokes",
        "behaviour policy",
        "personality",
        "motor program",
        "perception limits",
        "joint limits",
        "collision proxies",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    Sidecar {
        format_version: FORMAT_VERSION,
        asset_id: input.asset_id.to_string(),
        glb_file: glb_file.to_string(),
        conventions: Conventions::default(),
        def: def.cloned(),
        skeleton,
        part_names: input.mesh.parts.clone(),
        clips: input
            .clips
            .iter()
            .map(|c| ClipInfo { name: c.name.clone(), frames: c.poses.len(), duration: c.poses.len().saturating_sub(1) as f32 * c.dt })
            .collect(),
        not_in_glb,
        source: "thrum".into(),
    }
}
