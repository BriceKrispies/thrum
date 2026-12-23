//! The editor-state file: everything needed to come back to the same view after a restart.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_runtime::session::write_atomic;
use thrum_gen_runtime::ViewState;

pub const STATE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundChoice {
    #[default]
    Studio,
    Solid,
    Transparent,
}

/// Values of the text boxes, sliders and dropdowns that are not part of the `ViewState`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiFields {
    pub species: String,
    pub seed: u64,
    pub live_species: String,
    pub live_events: String,
    pub shaders: String,
    pub branch_label: String,
    /// `low`, `medium` or `high`.
    pub quality: String,
    pub background: BackgroundChoice,
    pub background_color: [f32; 3],
    pub speed_override: bool,
    pub speed: f32,
    pub turn: f32,
    pub look_at: bool,
    pub look_target: [f32; 3],
    pub expression: String,
    /// Emotion layered on the animation: one of the eight emotion names, or empty for none.
    pub emotion: String,
    pub emotion_intensity: f32,
    pub glb_path: String,
    pub dir_path: String,
    pub zip_path: String,
    pub screenshot_path: String,
    pub screenshot_size: u32,
    pub gallery_count: usize,
    pub gallery_ticks: u64,
    /// Which tab of the bottom panel is shown: `gallery`, `diagnostics` or `reload`.
    pub bottom_tab: String,
}

impl Default for UiFields {
    fn default() -> Self {
        UiFields {
            species: "quadruped".into(),
            seed: 1,
            live_species: String::new(),
            live_events: String::new(),
            shaders: String::new(),
            branch_label: "alt".into(),
            quality: "medium".into(),
            background: BackgroundChoice::Studio,
            background_color: [0.18, 0.2, 0.24],
            speed_override: false,
            speed: 1.0,
            turn: 0.0,
            look_at: false,
            look_target: [0.0, 0.5, 1.5],
            expression: "alert".into(),
            emotion: String::new(),
            emotion_intensity: 1.0,
            glb_path: "artifacts/studio/creature.glb".into(),
            dir_path: "artifacts/studio/package".into(),
            zip_path: "artifacts/studio/package.zip".into(),
            screenshot_path: "artifacts/studio/screenshot.png".into(),
            screenshot_size: 1024,
            gallery_count: 12,
            gallery_ticks: 0,
            bottom_tab: "gallery".into(),
        }
    }
}

/// A creature bound to files that are watched for changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveBinding {
    pub name: String,
    pub species: String,
    pub events: Option<String>,
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorState {
    pub version: u32,
    /// Camera, timeline selection, animation, overlays, and the selected creature. A `mem:` creature
    /// is saved as a file and this field refers to that file.
    pub view: ViewState,
    pub live: Option<LiveBinding>,
    pub shaders_dir: Option<String>,
    pub window: [u32; 2],
    /// Collapsible sections by id; `true` is open.
    pub panels: BTreeMap<String, bool>,
    pub fields: UiFields,
}

impl Default for EditorState {
    fn default() -> Self {
        EditorState {
            version: STATE_VERSION,
            view: ViewState::default(),
            live: None,
            shaders_dir: None,
            window: [1500, 900],
            panels: BTreeMap::new(),
            fields: UiFields::default(),
        }
    }
}

/// Read the state file. A missing file is `Ok(None)`; an unreadable or invalid one is an error.
pub fn read(path: &Path) -> Result<Option<EditorState>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(OntogenError::new("state.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string())),
    };
    serde_json::from_str(&text).map(Some).map_err(|e| {
        OntogenError::new("state.parse", format!("`{}` is not a valid editor-state file: {e}", path.display()))
            .subject(path.display().to_string())
            .hint("delete the file to start from the defaults")
    })
}

/// Write the state file atomically (temporary sibling, then rename).
pub fn write(path: &Path, state: &EditorState) -> Result<()> {
    let text = serde_json::to_string_pretty(state).map_err(|e| OntogenError::new("state.serialize", format!("cannot serialise the editor state: {e}")))?;
    write_atomic(path, text.as_bytes())
}
