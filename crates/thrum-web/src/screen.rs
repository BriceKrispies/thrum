//! A canvas and the renderer that draws on it.
use crate::js;
use thrum_core::world::Terrain;
use thrum_render::{wgpu, CreatureTextures, Gpu, Look, Renderer, Scene, Target, TextureData};
use wasm_bindgen::prelude::*;

pub struct Screen {
    gpu: Gpu,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    view_format: wgpu::TextureFormat,
    pub renderer: Renderer,
    target: Target,
    /// How finely to draw, as a share of the canvas; what is drawn is stretched to fill it.
    detail: f32,
    /// The short side of the picture in pixels, for a look that wants few.
    short: Option<u32>,
}

impl Screen {
    pub async fn create(canvas: web_sys::HtmlCanvasElement) -> Result<Screen, JsValue> {
        console_error_panic_hook::set_once();
        let (w, h) = (canvas.width().max(1), canvas.height().max(1));
        let instance = Gpu::web_instance();
        let surface = instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas)).map_err(js)?;
        let gpu = Gpu::for_web(instance, &surface).await.map_err(js)?;
        let mut config = surface.get_default_config(&gpu.adapter, w, h).ok_or_else(|| js("the canvas is not supported by this GPU"))?;
        // Canvases are not sRGB themselves; the renderer writes linear values through an sRGB view.
        let view_format = config.format.add_srgb_suffix();
        if view_format != config.format {
            config.view_formats = vec![view_format];
        }
        surface.configure(&gpu.device, &config);
        let mut renderer = Renderer::new(&gpu.device, &gpu.queue).map_err(js)?;
        renderer.set_terrain(&Terrain::Flat);
        let target = renderer.create_target(w, h);
        Ok(Screen { gpu, surface, config, view_format, renderer, target, detail: 1.0, short: None })
    }

    /// Get a look ready, so that changing to it does not stutter.
    pub fn prepare(&mut self, look: Look) {
        self.renderer.prepare(look, self.view_format);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let most = self.gpu.device.limits().max_texture_dimension_2d;
        self.config.width = width.clamp(1, most);
        self.config.height = height.clamp(1, most);
        self.surface.configure(&self.gpu.device, &self.config);
        self.retarget();
    }

    pub fn set_detail(&mut self, detail: f32) {
        self.detail = detail.clamp(0.3, 1.0);
        self.retarget();
    }

    pub fn set_short_side(&mut self, pixels: Option<u32>) {
        self.short = pixels;
        self.retarget();
    }

    fn retarget(&mut self) {
        let (w, h) = (self.config.width as f32, self.config.height as f32);
        let k = self.short.map_or(self.detail, |s| (s as f32 / w.min(h)).min(1.0));
        let (w, h) = ((w * k).round() as u32, (h * k).round() as u32);
        if (w, h) != (self.target.width, self.target.height) {
            self.target = self.renderer.create_target(w, h);
        }
    }

    pub fn aspect(&self) -> f32 {
        self.config.width as f32 / self.config.height as f32
    }

    /// JPEGs of a surface's colour, normal map (may be empty) and packed roughness and metal, the
    /// colour multiplied by a tint.
    pub fn set_texture(&mut self, key: &str, color: &[u8], normal: &[u8], orm: &[u8], tint: &[f32]) -> Result<(), JsValue> {
        let read = |bytes: &[u8]| -> Result<TextureData, JsValue> {
            if bytes.is_empty() {
                return Ok(TextureData::default());
            }
            let i = image::load_from_memory(bytes).map_err(js)?.to_rgba8();
            Ok(TextureData { width: i.width(), height: i.height(), rgba: i.into_raw() })
        };
        let mut base_color = read(color)?;
        if let [r, g, b] = *tint {
            for p in base_color.rgba.chunks_exact_mut(4) {
                for (c, t) in p.iter_mut().zip([r, g, b]) {
                    *c = (f32::from(*c) * t).min(255.0) as u8;
                }
            }
        }
        let t = CreatureTextures { base_color, metallic_roughness: read(orm)?, normal: read(normal)?, ..Default::default() };
        self.renderer.set_textures(key, Some(&t));
        Ok(())
    }

    /// Draw a scene and put it on the canvas.
    pub fn show(&mut self, scene: &Scene) {
        use wgpu::CurrentSurfaceTexture as C;
        let tex = match self.surface.get_current_texture() {
            C::Success(t) | C::Suboptimal(t) => t,
            C::Timeout | C::Occluded => return,
            _ => return self.surface.configure(&self.gpu.device, &self.config),
        };
        let view = tex.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(self.view_format), ..Default::default() });
        let commands = self.renderer.render(&self.target, &view, self.view_format, scene);
        self.gpu.queue.submit([commands]);
        self.gpu.queue.present(tex);
    }
}
