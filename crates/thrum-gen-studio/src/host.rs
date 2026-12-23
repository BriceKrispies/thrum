//! The winit event loop: owns the window, drives one frame per redraw and handles exit.

use crate::args::Options;
use crate::editor_state;
use crate::gfx::{Gfx, Paint, VIEWPORT_FORMAT};
use crate::png;
use crate::state::{AppState, Level};
use crate::supervisor::RESTART_STATUS;
use crate::ui::{self, UiIo};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use thrum_gen_runtime::session::write_atomic;
use thrum_gen_runtime::Session;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

/// The editor state is also written every this many frames.
const SAVE_INTERVAL_FRAMES: u64 = 300;

pub struct Host {
    opts: Options,
    app: AppState,
    state_file: PathBuf,
    window_size: [u32; 2],
    gfx: Option<Gfx>,
    last_frame: Instant,
    fps: f32,
    viewport_px: (u32, u32),
    scene_key: String,
    frames: u32,
    exit_code: i32,
}

impl Host {
    fn new(opts: Options) -> Host {
        let state_file = PathBuf::from(&opts.state);
        let mut app = AppState::new(Session::new("studio"));
        let restored = match editor_state::read(&state_file) {
            Ok(state) => state,
            Err(e) => {
                app.record_error("state.load", &e);
                None
            }
        };
        let saved_size = restored.as_ref().map_or([1500, 900], |s| s.window);
        let window_size = [opts.width.unwrap_or(saved_size[0]).max(320), opts.height.unwrap_or(saved_size[1]).max(240)];
        app.startup(&opts, restored);
        Host {
            opts,
            app,
            state_file,
            window_size,
            gfx: None,
            last_frame: Instant::now(),
            fps: 60.0,
            viewport_px: (0, 0),
            scene_key: String::new(),
            frames: 0,
            exit_code: 0,
        }
    }

    fn save_state(&mut self) {
        let size = self.gfx.as_ref().map_or(self.window_size, |g| {
            let (w, h) = g.size();
            [w, h]
        });
        self.app.save_state(size, &self.state_file);
        if let Some(entry) = self.app.log.back().filter(|e| e.level == Level::Error && e.command == "state.save") {
            eprintln!("thrum-gen-studio: could not save the editor state: {}", entry.message);
        }
    }

    fn finish_screenshot(&mut self, capture: crate::gfx::Capture) -> i32 {
        let Some(target) = self.opts.screenshot.clone() else { return 0 };
        let written = png::encode_rgba(capture.width, capture.height, &capture.rgba).and_then(|bytes| write_atomic(Path::new(&target), &bytes));
        match written {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("thrum-gen-studio: cannot write the screenshot `{target}`: {} ({})", e.message, e.code);
                1
            }
        }
    }

    fn redraw(&mut self, el: &ActiveEventLoop) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        let inner = gfx.window.inner_size();
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.0, 0.1);
        self.last_frame = now;
        if dt > 0.0 {
            self.fps += (1.0 / dt - self.fps) * 0.1;
        }
        self.app.tick(dt);

        // The 3D view: rendered offscreen at the size the viewport had in the previous frame.
        let (vw, vh) = self.viewport_px;
        if vw >= 16 && vh >= 16 {
            gfx.ensure_viewport(vw, vh);
            if let Some((view, (w, h))) = gfx.viewport_target() {
                let key = self.app.scene_key(w, h);
                if key != self.scene_key {
                    if let Some(scene) = self.app.build_viewport_scene(w, h) {
                        let result = self.app.session.renderer_mut().map(|r| r.render_to_view(&scene, &view, VIEWPORT_FORMAT));
                        match result {
                            Some(Err(e)) => self.app.record_error("render", &e),
                            _ => self.scene_key = key,
                        }
                    }
                }
            }
        }

        // The UI.
        let input = gfx.egui_state.take_egui_input(&gfx.window);
        let mut io = UiIo { viewport_texture: gfx.viewport_id(), viewport_px: self.viewport_px, adapter: gfx.adapter.name.clone(), fps: self.fps };
        let app = &mut self.app;
        let output = gfx.egui_ctx.run_ui(input, |ui| ui::draw(ui, app, &mut io));
        gfx.egui_state.handle_platform_output(&gfx.window, output.platform_output);
        let primitives = gfx.egui_ctx.tessellate(output.shapes, output.pixels_per_point);
        self.viewport_px = io.viewport_px;

        // Present, and capture the whole window when a screenshot run reaches its frame.
        self.frames += 1;
        let capture = self.opts.screenshot.is_some() && self.frames >= self.opts.exit_after.max(1);
        let paint = Paint { primitives, textures_delta: output.textures_delta, pixels_per_point: output.pixels_per_point };
        let presented = gfx.present(paint, capture);
        match presented {
            Ok(Some(image)) => {
                self.exit_code = self.finish_screenshot(image);
                el.exit();
                return;
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("thrum-gen-studio: {} ({})", e.message, e.code);
                if capture {
                    self.exit_code = 1;
                    el.exit();
                    return;
                }
                self.app.record_error("present", &e);
            }
        }

        if self.app.restart_requested {
            self.exit_code = RESTART_STATUS;
            el.exit();
            return;
        }
        if self.app.frame % SAVE_INTERVAL_FRAMES == 0 {
            self.save_state();
        }
    }
}

impl ApplicationHandler for Host {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let attributes =
            Window::default_attributes().with_title("Ontogen Studio").with_inner_size(winit::dpi::PhysicalSize::new(self.window_size[0], self.window_size[1]));
        let window = match el.create_window(attributes) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("thrum-gen-studio: cannot create the window: {e}");
                self.exit_code = 1;
                el.exit();
                return;
            }
        };
        match Gfx::create(window.clone()) {
            Ok((gfx, renderer)) => {
                self.app.session.set_renderer(renderer);
                if let Some(dir) = self.app.session.shader_dir.clone() {
                    let reloaded = self.app.session.renderer_mut().map(|r| r.reload_shaders(&dir));
                    if let Some(Err(e)) = reloaded {
                        self.app.record_error("live.shaders", &e);
                    }
                }
                self.gfx = Some(gfx);
                self.last_frame = Instant::now();
                window.request_redraw();
            }
            Err(e) => {
                eprintln!("thrum-gen-studio: {} ({})", e.message, e.code);
                if let Some(hint) = &e.hint {
                    eprintln!("{hint}");
                }
                self.exit_code = 1;
                el.exit();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(gfx) = self.gfx.as_mut() else {
            if matches!(event, WindowEvent::CloseRequested) {
                el.exit();
            }
            return;
        };
        // egui sees every event first; the viewport reads its input through egui responses, so a drag
        // that starts on a panel never orbits the camera.
        let _ = gfx.egui_state.on_window_event(&gfx.window, &event);
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => gfx.resize(size.width, size.height),
            WindowEvent::RedrawRequested => self.redraw(el),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.save_state();
    }
}

/// Run the studio window until it closes; returns the process exit status.
pub fn run(opts: Options) -> i32 {
    let event_loop = match EventLoop::new() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("thrum-gen-studio: cannot create the event loop: {e}");
            return 1;
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut host = Host::new(opts);
    if let Err(e) = event_loop.run_app(&mut host) {
        eprintln!("thrum-gen-studio: the event loop failed: {e}");
        return 1;
    }
    host.exit_code
}
