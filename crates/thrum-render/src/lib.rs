//! GPU rendering on wgpu with the Vulkan backend: skinned creatures, shadows, MSAA HDR
//! shading, tonemapping, diagnostic modes, overlay lines and headless capture.
pub mod gpu;
mod mip;
pub mod renderer;
pub mod scene;

pub use gpu::{AdapterReport, Gpu, RenderError};
pub use renderer::{Renderer, Target};
pub use scene::*;
pub use wgpu;
