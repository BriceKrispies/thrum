//! Vulkan instance, adapter selection and device creation. No other graphics API is ever used.

use crate::types::AdapterReport;
use thrum_gen_core::{OntogenError, Result};

/// Environment variable naming the adapter to use (case-insensitive substring of its name).
pub const ADAPTER_ENV: &str = "ONTOGEN_ADAPTER";
/// Set to enable the Vulkan validation layer and debug utils when present.
pub const VALIDATION_ENV: &str = "ONTOGEN_GPU_VALIDATION";

/// Features requested on the device. The renderer needs none beyond the baseline.
const REQUIRED_FEATURES: wgpu::Features = wgpu::Features::empty();

/// A Vulkan-only instance. The studio creates its window surface from this same instance.
pub fn create_instance() -> wgpu::Instance {
    let flags =
        if std::env::var_os(VALIDATION_ENV).is_some() { wgpu::InstanceFlags::VALIDATION | wgpu::InstanceFlags::DEBUG } else { wgpu::InstanceFlags::empty() };
    wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::VULKAN, flags, ..wgpu::InstanceDescriptor::new_without_display_handle() })
}

fn is_software(name: &str, device_type: wgpu::DeviceType) -> bool {
    let name = name.to_lowercase();
    device_type == wgpu::DeviceType::Cpu || ["llvmpipe", "lavapipe", "swiftshader", "software"].iter().any(|s| name.contains(s))
}

/// Lower is preferred: discrete, integrated, virtual, other, then software implementations.
fn rank(name: &str, device_type: wgpu::DeviceType) -> u8 {
    if is_software(name, device_type) {
        return 4;
    }
    match device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        _ => 3,
    }
}

fn feature_names(features: wgpu::Features) -> Vec<String> {
    features.iter_names().map(|(name, _)| name.to_string()).collect()
}

/// Describes `adapter`, with the features this crate enables on its device.
pub fn report_for(adapter: &wgpu::Adapter, info: &wgpu::AdapterInfo) -> AdapterReport {
    let limits = adapter.limits();
    let msaa_x4 = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba8UnormSrgb).flags.sample_count_supported(4)
        && adapter.get_texture_format_features(wgpu::TextureFormat::Depth32Float).flags.sample_count_supported(4);
    AdapterReport {
        backend: format!("{:?}", info.backend),
        name: info.name.clone(),
        vendor: info.vendor,
        device: info.device,
        device_type: format!("{:?}", info.device_type),
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
        features: feature_names(REQUIRED_FEATURES),
        available_features: feature_names(adapter.features()),
        limits: serde_json::json!({
            "max_texture_dimension_2d": limits.max_texture_dimension_2d,
            "max_bind_groups": limits.max_bind_groups,
            "max_buffer_size": limits.max_buffer_size,
            "max_storage_buffer_binding_size": limits.max_storage_buffer_binding_size,
            "max_uniform_buffer_binding_size": limits.max_uniform_buffer_binding_size,
            "max_storage_buffers_per_shader_stage": limits.max_storage_buffers_per_shader_stage,
            "max_vertex_buffers": limits.max_vertex_buffers,
            "min_uniform_buffer_offset_alignment": limits.min_uniform_buffer_offset_alignment,
            "msaa_x4_color_and_depth": msaa_x4,
        }),
        software: is_software(&info.name, info.device_type),
    }
}

fn no_adapter(seen: &[String], wanted: Option<&str>) -> OntogenError {
    let message = match wanted {
        Some(w) => format!("no Vulkan adapter name contains `{w}` (set by {ADAPTER_ENV})"),
        None => "no Vulkan adapter is available".to_string(),
    };
    OntogenError::new("gpu.no_vulkan_adapter", message).subjects(seen.iter().cloned()).hint(
        "install a Vulkan driver or a software implementation such as lavapipe (Mesa) or SwiftShader, and \
             if it is not found point VK_ICD_FILENAMES at its ICD manifest; the renderer never falls back to \
             another graphics API",
    )
}

/// Picks the adapter: a discrete GPU, else an integrated one, else a software Vulkan
/// implementation. `ONTOGEN_ADAPTER` selects by name instead. With `compatible_surface`, only
/// adapters that can present to it are considered.
pub fn select_adapter(instance: &wgpu::Instance, compatible_surface: Option<&wgpu::Surface<'_>>) -> Result<(wgpu::Adapter, AdapterReport)> {
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let wanted = std::env::var(ADAPTER_ENV).ok().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());

    let mut candidates: Vec<(u8, wgpu::Adapter, wgpu::AdapterInfo)> = adapters
        .into_iter()
        .filter_map(|adapter| {
            let info = adapter.get_info();
            if info.backend != wgpu::Backend::Vulkan {
                return None;
            }
            if let Some(surface) = compatible_surface {
                if !adapter.is_surface_supported(surface) {
                    return None;
                }
            }
            Some((rank(&info.name, info.device_type), adapter, info))
        })
        .collect();
    let seen: Vec<String> = candidates.iter().map(|(_, _, info)| info.name.clone()).collect();
    candidates.sort_by_key(|(rank, _, _)| *rank);
    if let Some(w) = &wanted {
        candidates.retain(|(_, _, info)| info.name.to_lowercase().contains(w));
    }
    match candidates.into_iter().next() {
        Some((_, adapter, info)) => {
            let report = report_for(&adapter, &info);
            Ok((adapter, report))
        }
        None => Err(no_adapter(&seen, wanted.as_deref())),
    }
}

/// Opens a device and queue on `adapter` with the features and limits the renderer needs.
pub fn open_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue)> {
    let info = adapter.get_info();
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("thrum-gen-render"),
        required_features: REQUIRED_FEATURES,
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    }))
    .map_err(|e| {
        OntogenError::new("gpu.device_request_failed", format!("{} refused the device request: {e}", info.name))
            .subject(info.name.clone())
            .hint("the adapter may lack the default limits; try another one with ONTOGEN_ADAPTER")
    })
}
