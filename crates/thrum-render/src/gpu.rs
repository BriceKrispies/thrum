//! Device acquisition. Thrum requests the Vulkan backend explicitly and refuses to run
//! on anything else: there is no silent fallback to D3D12.
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("no Vulkan adapter is available: {0}")]
    NoAdapter(String),
    #[error("adapter `{name}` uses backend {backend}, but Vulkan is required")]
    WrongBackend { name: String, backend: String },
    #[error("device request failed: {0}")]
    Device(String),
    #[error("shader error in {file}: {message}")]
    Shader { file: String, message: String },
    #[error("{0}")]
    Other(String),
}

/// What was actually acquired, for logs, diagnostics and bundles.
#[derive(Clone, Debug, Serialize)]
pub struct AdapterReport {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub max_texture_dimension_2d: u32,
    pub max_uniform_buffer_binding_size: u64,
    pub max_sample_count_ok: bool,
    pub features: Vec<String>,
}

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub report: AdapterReport,
}

impl Gpu {
    /// A Vulkan-only instance.
    pub fn instance() -> wgpu::Instance {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        // The Khronos validation layer is opt-in: it is slow and currently reports
        // spurious layout-decoration errors for naga-generated SPIR-V.
        desc.flags = if std::env::var_os("THRUM_VK_VALIDATION").is_some() { wgpu::InstanceFlags::debugging() } else { wgpu::InstanceFlags::empty() };
        wgpu::Instance::new(desc)
    }

    /// Acquire a Vulkan device, optionally compatible with a window surface.
    pub fn with_instance(instance: wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<Gpu, RenderError> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .map_err(|e| RenderError::NoAdapter(e.to_string()))?;
        let info = adapter.get_info();
        if info.backend != wgpu::Backend::Vulkan {
            return Err(RenderError::WrongBackend { name: info.name.clone(), backend: format!("{:?}", info.backend) });
        }
        pollster::block_on(Self::open(instance, adapter))
    }

    /// The browser's WebGPU. This is the one exception to the Vulkan rule: a page has no other
    /// native API, and the browser picks what runs underneath.
    #[cfg(target_arch = "wasm32")]
    pub fn web_instance() -> wgpu::Instance {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::BROWSER_WEBGPU;
        wgpu::Instance::new(desc)
    }

    /// Acquire the browser's WebGPU device for a canvas.
    #[cfg(target_arch = "wasm32")]
    pub async fn for_web(instance: wgpu::Instance, surface: &wgpu::Surface<'_>) -> Result<Gpu, RenderError> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(surface),
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError::Other(format!("no WebGPU adapter: {e}")))?;
        Self::open(instance, adapter).await
    }

    async fn open(instance: wgpu::Instance, adapter: wgpu::Adapter) -> Result<Gpu, RenderError> {
        let info = adapter.get_info();
        let limits = adapter.limits();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("thrum"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError::Device(e.to_string()))?;
        let msaa = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float).flags.sample_count_supported(4);
        let report = AdapterReport {
            name: info.name.clone(),
            backend: format!("{:?}", info.backend),
            device_type: format!("{:?}", info.device_type),
            driver: info.driver.clone(),
            driver_info: info.driver_info.clone(),
            vendor_id: info.vendor,
            device_id: info.device,
            max_texture_dimension_2d: limits.max_texture_dimension_2d,
            max_uniform_buffer_binding_size: limits.max_uniform_buffer_binding_size as u64,
            max_sample_count_ok: msaa,
            features: format!("{:?}", adapter.features()).split(" | ").map(|s| s.trim().to_string()).collect(),
        };
        tracing::info!(adapter = %report.name, backend = %report.backend, driver = %report.driver_info, kind = %report.device_type, "acquired GPU device");
        Ok(Gpu { instance, adapter, device, queue, report })
    }

    /// Headless Vulkan device.
    pub fn headless() -> Result<Gpu, RenderError> {
        Self::with_instance(Self::instance(), None)
    }
}
