//! Agent-facing tools: one registry of stable, schema-described operations shared by
//! the JSON-RPC server, the CLI and the studio.
pub mod server;
pub mod session;
pub mod tools_asset;
pub mod tools_creature;
pub mod tools_diag;
pub mod tools_directive;
pub mod tools_gen;
pub mod tools_gen_export;
pub mod tools_onion;
pub mod tools_physics;
pub mod tools_reference;
pub mod tools_render;
pub mod tools_sim;
pub mod view;

pub use session::{Session, ToolError, ToolResult, ToolSpec};
pub use tools_diag::{catalogue, init_logging};
pub use view::{Overlays, SceneData};

use std::sync::OnceLock;

/// Every tool, in catalogue order.
pub fn registry() -> &'static [ToolSpec] {
    static REG: OnceLock<Vec<ToolSpec>> = OnceLock::new();
    REG.get_or_init(|| {
        let mut v = Vec::new();
        v.extend(tools_creature::specs());
        v.extend(tools_directive::specs());
        v.extend(tools_sim::specs());
        v.extend(tools_render::specs());
        v.extend(tools_onion::specs());
        v.extend(tools_reference::specs());
        v.extend(tools_asset::specs());
        v.extend(tools_diag::specs());
        v.extend(tools_gen::specs());
        v.extend(tools_gen_export::specs());
        v.extend(tools_physics::specs());
        v
    })
}
