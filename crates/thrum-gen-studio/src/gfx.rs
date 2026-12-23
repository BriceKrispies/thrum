//! Window-side graphics plumbing: the Vulkan surface, the device shared with the Ontogen renderer,
//! the egui renderer, the offscreen viewport texture and whole-window capture.

use std::sync::Arc;
use thrum_gen_core::OntogenError;
use thrum_gen_render::{padded_bytes_per_row, strip_row_padding, AdapterReport, Renderer};
use winit::window::Window;

/// Format of the offscreen viewport texture. egui samples registered native textures as gamma
/// encoded data, and the renderer encodes by hand when its target is not an sRGB format.
pub const VIEWPORT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const MIN_VIEWPORT: u32 = 16;

/// egui's output for one frame, ready to draw.
pub struct Paint {
    pub primitives: Vec<egui::ClippedPrimitive>,
    pub textures_delta: egui::TexturesDelta,
    pub pixels_per_point: f32,
}

/// A captured frame: tightly packed RGBA8 rows.
pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct ViewportTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
    id: egui::TextureId,
}

pub struct Gfx {
    pub window: Arc<Window>,
    pub egui_ctx: egui::Context,
    pub egui_state: egui_winit::State,
    pub adapter: AdapterReport,
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    egui_renderer: egui_wgpu::Renderer,
    viewport: Option<ViewportTarget>,
}

fn gpu_error(code: &str, message: impl Into<String>) -> OntogenError {
    OntogenError::new(code, message)
}

impl Gfx {
    /// Create the surface, open one device on a Vulkan adapter that can present to it, and build a
    /// renderer that shares that device.
    pub fn create(window: Arc<Window>) -> Result<(Gfx, Renderer), OntogenError> {
        let instance = thrum_gen_render::create_instance();
        let surface =
            instance.create_surface(window.clone()).map_err(|e| gpu_error("gpu.surface", format!("cannot create a Vulkan surface for the window: {e}")))?;
        let (adapter, report) = thrum_gen_render::select_adapter(&instance, Some(&surface))?;
        let (device, queue) = thrum_gen_render::open_device(&adapter)?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| gpu_error("gpu.surface", "the surface reports no usable format"))?;
        let alpha_mode = caps.alpha_modes.first().copied().ok_or_else(|| gpu_error("gpu.surface", "the surface reports no alpha mode"))?;
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let renderer = Renderer::with_device(device.clone(), queue.clone(), report.clone())?;
        let egui_renderer = egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
        let egui_ctx = egui::Context::default();
        egui_ctx.set_visuals(egui::Visuals::dark());
        let egui_state = egui_winit::State::new(egui_ctx.clone(), egui::ViewportId::ROOT, &*window, Some(window.scale_factor() as f32), None, None);
        Ok((
            Gfx { window, egui_ctx, egui_state, adapter: report, _instance: instance, surface, config, device, queue, egui_renderer, viewport: None },
            renderer,
        ))
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// Make sure the offscreen viewport texture has the wanted size (clamped to something sane).
    pub fn ensure_viewport(&mut self, width: u32, height: u32) {
        let max = self.device.limits().max_texture_dimension_2d.min(8192);
        let size = (width.clamp(MIN_VIEWPORT, max), height.clamp(MIN_VIEWPORT, max));
        if self.viewport.as_ref().is_some_and(|v| v.size == size) {
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("studio viewport"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: VIEWPORT_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let id = match self.viewport.take() {
            Some(old) => {
                self.egui_renderer.update_egui_texture_from_wgpu_texture(&self.device, &view, wgpu::FilterMode::Linear, old.id);
                old.id
            }
            None => self.egui_renderer.register_native_texture(&self.device, &view, wgpu::FilterMode::Linear),
        };
        self.viewport = Some(ViewportTarget { _texture: texture, view, size, id });
    }

    /// The viewport's render target view and size, once `ensure_viewport` has created it.
    pub fn viewport_target(&self) -> Option<(wgpu::TextureView, (u32, u32))> {
        self.viewport.as_ref().map(|v| (v.view.clone(), v.size))
    }

    pub fn viewport_id(&self) -> Option<egui::TextureId> {
        self.viewport.as_ref().map(|v| v.id)
    }

    fn draw_ui(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, paint: &Paint, screen: &egui_wgpu::ScreenDescriptor) {
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("studio ui"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.02, g: 0.02, b: 0.025, a: 1.0 }), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut pass = pass.forget_lifetime();
        self.egui_renderer.render(&mut pass, &paint.primitives, screen);
    }

    /// Draw the UI into the window and present it. With `capture`, the same frame is also drawn into
    /// an offscreen texture of the window size and read back.
    pub fn present(&mut self, paint: Paint, capture: bool) -> Result<Option<Capture>, OntogenError> {
        let (width, height) = (self.config.width, self.config.height);
        for (id, deltas) in &paint.textures_delta.set {
            for delta in deltas.iter() {
                self.egui_renderer.update_texture(&self.device, &self.queue, *id, delta);
            }
        }
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [width, height], pixels_per_point: paint.pixels_per_point };
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("studio frame") });
        let extra = self.egui_renderer.update_buffers(&self.device, &self.queue, &mut encoder, &paint.primitives, &screen);

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => Some(t),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                None
            }
            _ => None,
        };
        if let Some(frame) = &frame {
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.draw_ui(&mut encoder, &view, &paint, &screen);
        }

        let mut readback = None;
        if capture {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("studio capture"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.draw_ui(&mut encoder, &view, &paint, &screen);
            let padded = padded_bytes_per_row(width);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("studio capture readback"),
                size: u64::from(padded) * u64::from(height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(height) },
                },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            readback = Some((buffer, padded));
        }

        for id in &paint.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }
        self.queue.submit(extra.into_iter().chain(std::iter::once(encoder.finish())));
        if let Some(frame) = frame {
            self.window.pre_present_notify();
            self.queue.present(frame);
        }
        match readback {
            Some((buffer, padded)) => self.read_capture(&buffer, width, height, padded).map(Some),
            None => Ok(None),
        }
    }

    fn read_capture(&self, buffer: &wgpu::Buffer, width: u32, height: u32, padded: u32) -> Result<Capture, OntogenError> {
        let fail = |what: &str, detail: String| gpu_error("capture.readback_failed", format!("{what}: {detail}"));
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| fail("waiting for the GPU", e.to_string()))?;
        match rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(fail("mapping the readback buffer", e.to_string())),
            Err(e) => return Err(fail("the mapping callback never ran", e.to_string())),
        }
        let pixels = match slice.get_mapped_range() {
            Ok(view) => strip_row_padding(&view, width, height, padded),
            Err(e) => Err(fail("reading the mapped range", e.to_string())),
        };
        buffer.unmap();
        let mut rgba = pixels?;
        if matches!(self.config.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb) {
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(Capture { width, height, rgba })
    }
}
