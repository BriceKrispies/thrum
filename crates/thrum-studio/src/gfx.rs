//! GPU side of the studio: the window surface, the egui renderer, the offscreen 3D
//! viewport texture and window-sized screenshot capture.
use std::sync::Arc;
use thrum_render::wgpu;
use thrum_render::{Gpu, Renderer, Target};
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

/// The 3D viewport is rendered in sRGB; egui samples the same texture through a
/// non-sRGB view so its shader receives the gamma-encoded values it expects.
pub const VIEWPORT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const VIEWPORT_GAMMA: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct Viewport {
    pub target: Target,
    /// Kept alive for as long as the views exist.
    _tex: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub egui_id: egui::TextureId,
    pub size: [u32; 2],
}

pub struct Gfx {
    pub window: Arc<Window>,
    pub surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
    pub gpu: Gpu,
    pub ctx: egui::Context,
    pub winit_state: egui_winit::State,
    pub egui_renderer: egui_wgpu::Renderer,
    pub viewport: Option<Viewport>,
}

impl Gfx {
    /// Create the window, the Vulkan device and the egui integration. Any failure here
    /// is fatal and reported with the underlying message.
    pub fn new(event_loop: &ActiveEventLoop, size: (u32, u32)) -> Result<Gfx, String> {
        let attrs = Window::default_attributes().with_title("Thrum Studio").with_inner_size(winit::dpi::PhysicalSize::new(size.0, size.1));
        let window = Arc::new(event_loop.create_window(attrs).map_err(|e| format!("cannot create the window: {e}"))?);
        let instance = Gpu::instance();
        let surface = instance.create_surface(window.clone()).map_err(|e| format!("cannot create the window surface: {e}"))?;
        let gpu = Gpu::with_instance(instance, Some(&surface)).map_err(|e| e.to_string())?;
        let inner = window.inner_size();
        let (w, h) = (inner.width.max(1), inner.height.max(1));
        let caps = surface.get_capabilities(&gpu.adapter);
        let mut config = surface.get_default_config(&gpu.adapter, w, h).ok_or_else(|| "the surface is not supported by the adapter".to_string())?;
        config.format = [wgpu::TextureFormat::Bgra8UnormSrgb, wgpu::TextureFormat::Rgba8UnormSrgb]
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .or_else(|| caps.formats.iter().copied().find(|f| f.is_srgb()))
            .unwrap_or(config.format);
        config.present_mode = wgpu::PresentMode::AutoVsync;
        config.usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        surface.configure(&gpu.device, &config);

        let ctx = egui::Context::default();
        ctx.set_theme(egui::ThemePreference::Dark);
        ctx.all_styles_mut(|s| {
            s.spacing.item_spacing = egui::vec2(6.0, 3.5);
            s.spacing.button_padding = egui::vec2(6.0, 2.0);
            s.spacing.slider_width = 150.0;
            s.spacing.interact_size.y = 18.0;
        });
        let max_side = gpu.device.limits().max_texture_dimension_2d as usize;
        let winit_state =
            egui_winit::State::new(ctx.clone(), egui::ViewportId::ROOT, window.as_ref(), Some(window.scale_factor() as f32), window.theme(), Some(max_side));
        let egui_renderer = egui_wgpu::Renderer::new(&gpu.device, config.format, egui_wgpu::RendererOptions::default());
        Ok(Gfx { window, surface, config, gpu, ctx, winit_state, egui_renderer, viewport: None })
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.gpu.device, &self.config);
    }

    pub fn reconfigure(&mut self) {
        self.surface.configure(&self.gpu.device, &self.config);
    }

    /// Recreate the surface after it was lost, then configure it.
    pub fn recreate_surface(&mut self) -> Result<(), String> {
        self.surface = self.gpu.instance.create_surface(self.window.clone()).map_err(|e| format!("cannot recreate the surface: {e}"))?;
        self.surface.configure(&self.gpu.device, &self.config);
        Ok(())
    }

    /// Make the viewport render target match `px`, creating or replacing it as needed.
    pub fn ensure_viewport(&mut self, renderer: &Renderer, px: [u32; 2]) {
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        let px = [px[0].clamp(16, max), px[1].clamp(16, max)];
        if self.viewport.as_ref().map(|v| v.size) == Some(px) {
            return;
        }
        if let Some(old) = self.viewport.take() {
            self.egui_renderer.free_texture(&old.egui_id);
        }
        let device = &self.gpu.device;
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("studio viewport"),
            size: wgpu::Extent3d { width: px[0], height: px[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: VIEWPORT_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[VIEWPORT_GAMMA],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let gamma = tex.create_view(&wgpu::TextureViewDescriptor { format: Some(VIEWPORT_GAMMA), ..Default::default() });
        let egui_id = self.egui_renderer.register_native_texture(device, &gamma, wgpu::FilterMode::Linear);
        self.viewport = Some(Viewport { target: renderer.create_target(px[0], px[1]), _tex: tex, view, egui_id, size: px });
    }

    /// Paint an egui frame into `view` (of the surface format): the same code serves the
    /// swapchain and the offscreen screenshot texture.
    pub fn paint_egui(&mut self, view: &wgpu::TextureView, size_px: [u32; 2], ppp: f32, delta: &egui::TexturesDelta, jobs: &[egui::ClippedPrimitive]) {
        let device = &self.gpu.device;
        let queue = &self.gpu.queue;
        for (id, d) in &delta.set {
            for d in d.iter() {
                self.egui_renderer.update_texture(device, queue, *id, d);
            }
        }
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("egui") });
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: size_px, pixels_per_point: ppp };
        let extra = self.egui_renderer.update_buffers(device, queue, &mut enc, jobs, &screen);
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.012, g: 0.013, b: 0.016, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut pass = pass.forget_lifetime();
            self.egui_renderer.render(&mut pass, jobs, &screen);
        }
        queue.submit(extra.into_iter().chain(std::iter::once(enc.finish())));
        for id in &delta.free {
            self.egui_renderer.free_texture(id);
        }
    }

    /// Paint the complete window (3D viewport texture and every panel) into a fresh
    /// offscreen texture of the window size.
    fn paint_offscreen(&mut self, ppp: f32, delta: &egui::TexturesDelta, jobs: &[egui::ClippedPrimitive]) -> wgpu::Texture {
        let (w, h) = (self.config.width, self.config.height);
        let tex = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("studio offscreen"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        self.paint_egui(&view, [w, h], ppp, delta, jobs);
        tex
    }

    /// Paint offscreen without reading anything back (screenshot mode, frames before the capture).
    pub fn capture_discard(&mut self, ppp: f32, delta: &egui::TexturesDelta, jobs: &[egui::ClippedPrimitive]) -> Result<(), String> {
        let _ = self.paint_offscreen(ppp, delta, jobs);
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("device poll failed: {e}"))?;
        Ok(())
    }

    /// Render the complete window into an offscreen texture of the window size and read
    /// it back as RGBA8.
    pub fn capture(&mut self, ppp: f32, delta: &egui::TexturesDelta, jobs: &[egui::ClippedPrimitive]) -> Result<image::RgbaImage, String> {
        let (w, h) = (self.config.width, self.config.height);
        let format = self.config.format;
        let tex = self.paint_offscreen(ppp, delta, jobs);

        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("screenshot copy") });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.gpu.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("device poll failed: {e}"))?;
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| format!("cannot map the readback buffer: {e}"))?;
        let data = buf.slice(..).get_mapped_range().map_err(|e| format!("cannot read the mapped range: {e:?}"))?;
        let bgra = matches!(format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let start = (y * row) as usize;
            let line = &data[start..start + (w * 4) as usize];
            if bgra {
                for px in line.chunks_exact(4) {
                    pixels.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            } else {
                for px in line.chunks_exact(4) {
                    pixels.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
        }
        drop(data);
        buf.unmap();
        image::RgbaImage::from_raw(w, h, pixels).ok_or_else(|| "readback size mismatch".to_string())
    }
}
