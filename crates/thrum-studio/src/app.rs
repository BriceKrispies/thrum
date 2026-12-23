//! The winit application: start-up, the per-frame loop and screenshot mode.
use crate::gfx::{Gfx, VIEWPORT_FORMAT};
use crate::state::{Tab, Tag, UiState};
use crate::{bottom, left, reference, right, top, viewport, widgets, Args};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use thrum_core::def::param_specs;
use thrum_core::Vec3;
use thrum_render::wgpu;
use thrum_render::RenderMode;
use thrum_sim::DT;
use thrum_tools::server::{self, Server};
use thrum_tools::session::Perf;
use thrum_tools::view::{sync_gpu, SceneData};
use thrum_tools::Session;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

pub struct Core {
    pub gfx: Gfx,
    pub session: Session,
    pub st: UiState,
}

pub struct App {
    args: Args,
    size: (u32, u32),
    core: Option<Core>,
    server: Option<Server>,
    /// Simulation time owed, in seconds.
    acc: f32,
    last: Instant,
    rendered: u32,
    pub exit_code: i32,
}

impl App {
    pub fn new(args: Args, size: (u32, u32)) -> App {
        App { args, size, core: None, server: None, acc: 0.0, last: Instant::now(), rendered: 0, exit_code: 0 }
    }

    fn init(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let gfx = Gfx::new(el, self.size)?;
        match serde_json::to_string(&gfx.gpu.report) {
            Ok(s) => println!("THRUM_ADAPTER {s}"),
            Err(e) => tracing::warn!("cannot serialise the adapter report: {e}"),
        }
        let mut session = Session::new(&gfx.gpu, self.args.root.clone(), self.args.out.clone()).map_err(|e| format!("cannot create the session: {e}"))?;
        let mut st = UiState::new();

        if !self.args.no_server {
            match server::start(self.args.port) {
                Ok(s) => {
                    session.events = Some(s.events.clone());
                    st.ok(format!("JSON-RPC listening on 127.0.0.1:{}", s.port));
                    self.server = Some(s);
                }
                Err(e) => st.err(format!("JSON-RPC server not started: {e}")),
            }
        }

        let mut paths: Vec<String> = self.args.load.iter().map(|p| p.display().to_string()).collect();
        if paths.is_empty() && self.args.root.join("creatures/tansy.json").exists() {
            paths.push("creatures/tansy.json".to_string());
        }
        for p in paths {
            let r = session.call("creature.create", json!({"path": p}));
            st.handle_result("creature.create", Tag::Load, r);
        }
        if let Some(path) = &self.args.restore {
            let r = session.call("sim.snapshot_load", json!({"path": path.display().to_string()}));
            st.handle_result("sim.snapshot_load", Tag::None, r);
        }
        if let Some(path) = &self.args.script {
            run_script(&mut session, &mut st, path);
        }
        session.running = !self.args.paused;
        self.last = Instant::now();
        self.core = Some(Core { gfx, session, st });
        Ok(())
    }

    fn frame(&mut self, el: &ActiveEventLoop) {
        let t0 = Instant::now();
        let shot_mode = self.args.screenshot.is_some();
        let shot_now = shot_mode && self.rendered >= self.args.frames;
        let Some(Core { gfx, session, st }) = self.core.as_mut() else { return };
        let inner = gfx.window.inner_size();
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        // Requests from remote agents and hot reload run between simulation ticks.
        if let Some(sv) = &self.server {
            server::pump(session, sv, 32);
        }
        session.poll_reload();

        // Fixed-timestep simulation. Screenshot mode uses a synthetic 1/60 s clock.
        let now = Instant::now();
        let dt = if shot_mode { DT } else { now.duration_since(self.last).as_secs_f32().min(0.25) };
        self.last = now;
        if session.running {
            self.acc += dt;
            let mut n = 0;
            while self.acc >= DT && n < 6 {
                session.step();
                self.acc -= DT;
                n += 1;
            }
            if n == 6 {
                self.acc = 0.0;
            }
        } else {
            self.acc = 0.0;
        }

        st.frame += 1;
        refresh(session, st);

        // The swapchain image is acquired before the UI runs: if there is none the whole
        // frame is skipped, so no egui texture update is ever lost.
        let mut surface_tex = None;
        if !shot_mode {
            use wgpu::CurrentSurfaceTexture as C;
            match gfx.surface.get_current_texture() {
                C::Success(t) => surface_tex = Some(t),
                C::Suboptimal(t) => {
                    gfx.reconfigure();
                    surface_tex = Some(t);
                }
                C::Timeout | C::Occluded | C::Validation => return,
                C::Outdated => {
                    gfx.reconfigure();
                    return;
                }
                C::Lost => {
                    if let Err(e) = gfx.recreate_surface() {
                        eprintln!("thrum-studio: {e}");
                        self.exit_code = 1;
                        el.exit();
                    }
                    return;
                }
            }
        }

        // 3D viewport into its own texture.
        if st.vp_px[0] > 0 && st.vp_px[1] > 0 {
            gfx.ensure_viewport(&session.renderer, st.vp_px);
        }
        st.vp_tex = gfx.viewport.as_ref().map(|v| v.egui_id);
        if let Some(vp) = &gfx.viewport {
            let t = Instant::now();
            sync_gpu(&mut session.renderer, &session.world, &mut session.uploaded);
            let data = SceneData::capture(&session.world, &session.overlays, None, true);
            let ground = session.mode != RenderMode::Silhouette;
            let scene = data.scene(session.camera, &session.lighting, session.mode, session.world.time(), ground);
            let cmd = session.renderer.render(&vp.target, &vp.view, VIEWPORT_FORMAT, &scene);
            gfx.gpu.queue.submit([cmd]);
            Perf::push(&mut session.perf.render_ms, t.elapsed().as_secs_f32() * 1e3);
        }

        // egui.
        let raw = gfx.winit_state.take_egui_input(&gfx.window);
        let out = {
            let s: &Session = session;
            gfx.ctx.run_ui(raw, |ui| draw(ui, s, st))
        };
        let egui::FullOutput { platform_output, textures_delta, shapes, pixels_per_point, .. } = out;
        // The delta is applied by reference below; epaint requires it to be cleared before it is dropped.
        let textures_delta = DeltaGuard(textures_delta);
        let textures_delta = &textures_delta.0;
        gfx.winit_state.handle_platform_output(&gfx.window, platform_output);
        let jobs = gfx.ctx.tessellate(shapes, pixels_per_point);

        // Everything the UI asked for goes through the session, between frames.
        let pending = std::mem::take(&mut st.pending);
        for p in pending {
            let r = session.call(&p.method, p.params);
            st.handle_result(&p.method, p.tag, r);
        }
        viewport::apply_camera(session, &mut st.cam);
        if st.tab == Tab::Logs && st.logs_at.map(|t| t.elapsed() > Duration::from_millis(250)).unwrap_or(true) {
            if let Some(v) = quiet_call(session, "diag.logs", json!({"limit": 200})) {
                st.logs = v;
            }
            st.logs_at = Some(Instant::now());
        }

        if shot_now {
            let path = self.args.screenshot.clone().unwrap_or_default();
            match gfx.capture(pixels_per_point, textures_delta, &jobs).and_then(|img| save_png(&img, &path)) {
                Ok(()) => println!("THRUM_SCREENSHOT {}", path.display()),
                Err(e) => {
                    eprintln!("thrum-studio: screenshot failed: {e}");
                    self.exit_code = 1;
                }
            }
            el.exit();
            return;
        }
        if shot_mode {
            // Same painting path, into an offscreen texture; nothing is presented.
            if let Err(e) = gfx.capture_discard(pixels_per_point, textures_delta, &jobs) {
                eprintln!("thrum-studio: {e}");
                self.exit_code = 1;
                el.exit();
                return;
            }
        } else if let Some(tex) = surface_tex {
            let view = tex.texture.create_view(&wgpu::TextureViewDescriptor::default());
            gfx.paint_egui(&view, [tex.texture.width(), tex.texture.height()], pixels_per_point, textures_delta, &jobs);
            gfx.gpu.queue.present(tex);
        }

        self.rendered += 1;
        let ms = t0.elapsed().as_secs_f32() * 1e3;
        Perf::push(&mut session.perf.frame_ms, ms);
        st.fps = if st.fps == 0.0 { 1000.0 / ms.max(0.1) } else { st.fps * 0.95 + 0.05 * (1000.0 / ms.max(0.1)) };
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.core.is_some() {
            return;
        }
        if let Err(e) = self.init(el) {
            eprintln!("thrum-studio: {e}");
            self.exit_code = 1;
            el.exit();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let Some(core) = self.core.as_mut() {
            let _ = core.gfx.winit_state.on_window_event(&core.gfx.window, &event);
        }
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(s) => {
                if let Some(core) = self.core.as_mut() {
                    core.gfx.resize(s.width, s.height);
                }
            }
            WindowEvent::RedrawRequested => self.frame(el),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
        if let Some(core) = &self.core {
            core.gfx.window.request_redraw();
        }
    }
}

fn save_png(img: &image::RgbaImage, path: &std::path::Path) -> Result<(), String> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    img.save(path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Group a `creature.params` listing of a generated creature into the panel's sections: the genome
/// (shape traits) and the material parameters. Other `gen.` entries are not shown.
fn generator_groups(listing: Option<&Value>) -> Vec<(String, String, Vec<crate::state::ParamRow>)> {
    let mut groups: Vec<(String, String, Vec<crate::state::ParamRow>)> =
        vec![("genome".into(), "shape".into(), Vec::new()), ("material".into(), "material".into(), Vec::new())];
    for p in listing.and_then(|v| v.as_array()).into_iter().flatten() {
        let Some(path) = p["path"].as_str() else { continue };
        let Some(rest) = path.strip_prefix("gen.") else { continue };
        let group = if rest.starts_with("genome.") {
            0
        } else if rest.starts_with("material.") {
            1
        } else {
            continue;
        };
        let name = rest.split_once('.').map(|(_, n)| n).unwrap_or(rest).to_string();
        groups[group].2.push(crate::state::ParamRow {
            path: path.to_string(),
            name,
            min: p["min"].as_f64().unwrap_or(0.0) as f32,
            max: p["max"].as_f64().unwrap_or(1.0) as f32,
            value: p["value"].as_f64().unwrap_or(0.0) as f32,
            doc: p["doc"].as_str().unwrap_or("").to_string(),
        });
    }
    groups
}

/// Run a tool without recording it in the tool history (for the studio's own polling).
fn quiet_call(s: &mut Session, method: &str, params: Value) -> Option<Value> {
    quiet_result(s, method, params).ok()
}

/// As `quiet_call`, but keeps the failure for the panel that asked.
pub(crate) fn quiet_result(s: &mut Session, method: &str, params: Value) -> thrum_tools::ToolResult {
    match thrum_tools::registry().iter().find(|x| x.id == method) {
        Some(spec) => (spec.run)(s, params),
        None => Err(thrum_tools::ToolError::invalid(format!("no tool `{method}`"))),
    }
}

fn run_script(session: &mut Session, st: &mut UiState, path: &std::path::Path) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return st.err(format!("cannot read script {}: {e}", path.display())),
    };
    let calls: Vec<Value> = match serde_json::from_str(&text) {
        Ok(c) => c,
        Err(e) => return st.err(format!("script {} is not a JSON array: {e}", path.display())),
    };
    let total = calls.len();
    let mut failed = 0;
    for c in calls {
        let Some(method) = c.get("method").and_then(|m| m.as_str()) else {
            failed += 1;
            tracing::warn!("script entry without `method`: {c}");
            continue;
        };
        let params = c.get("params").cloned().unwrap_or(Value::Null);
        if let Err(e) = session.call(method, params) {
            failed += 1;
            tracing::warn!("script call `{method}` failed: {e}");
        }
    }
    if failed > 0 {
        st.err(format!("script: {failed} of {total} calls failed (see the tool history)"));
    } else {
        st.ok(format!("script: {total} calls done"));
    }
}

/// Keep selection valid and refresh the cached data the panels read.
fn refresh(session: &mut Session, st: &mut UiState) {
    if st.selected.as_ref().map(|id| session.world.creature(id).is_none()).unwrap_or(true) {
        st.selected = session.world.creatures.first().map(|c| c.id.clone());
    }
    let Some(id) = st.selected.clone() else { return };
    let tick = session.world.tick;
    let mut follow_to = None;
    // A generated creature's parameters come from the `creature.params` tool, read only when the
    // definition revision changed; part-based creatures read their parts directly below.
    let gen_stale =
        session.world.creature(&id).map(|c| c.def.generator.is_some() && st.params.key != (id.clone(), c.revisions.head().id.clone())).unwrap_or(false);
    let gen_listing = if gen_stale { quiet_call(session, "creature.params", json!({"creature": id.clone()})) } else { None };
    {
        let Some(c) = session.world.creature(&id) else { return };
        if st.explain_creature != id || st.frame.saturating_sub(st.explain_frame) >= 6 {
            st.explain = c.mind.explain();
            st.explain_frame = st.frame;
            st.explain_creature = id.clone();
        }
        if st.plots.creature != id {
            st.plots.clear();
            st.plots.creature = id.clone();
            st.plots.last_tick = tick;
        } else if tick != st.plots.last_tick {
            let m = c.mind.state();
            st.plots.push(c.frame.diag.speed, c.frame.diag.body_height, m.fear, m.arousal);
            st.plots.last_tick = tick;
        }
        let head = c.revisions.head().id.clone();
        let key = (id.clone(), head.clone());
        if st.params.key != key {
            st.params.key = key;
            st.params.generated = c.def.generator.is_some();
            st.params.parts = if st.params.generated {
                generator_groups(gen_listing.as_ref())
            } else {
                c.def
                    .morphology
                    .parts
                    .iter()
                    .map(|part| {
                        let rows = param_specs(part.kind)
                            .iter()
                            .map(|sp| crate::state::ParamRow {
                                path: format!("{}.{}", part.id, sp.name),
                                name: sp.name.to_string(),
                                min: sp.min,
                                max: sp.max,
                                value: part.get(sp.name),
                                doc: sp.doc.to_string(),
                            })
                            .collect();
                        (part.id.clone(), format!("{:?}", part.kind), rows)
                    })
                    .collect()
            };
        }
        let rkey = (id.clone(), head, 0usize);
        if st.revs.key != rkey {
            st.revs.rows = c
                .revisions
                .history()
                .into_iter()
                .map(|r| crate::state::RevRow { id: r.id, seq: r.seq, message: r.message, changed: r.changed, is_head: r.is_head })
                .collect();
            st.revs.key = rkey;
        }
        if st.follow {
            follow_to = Some(c.frame.root.t + Vec3::Y * 0.12);
        }
    }
    crate::gen_panels::refresh(session, st);
    if let Some(to) = follow_to {
        session.camera.target = session.camera.target.lerp(to, 0.3);
    }
}

/// The whole UI for one frame.
fn draw(ui: &mut egui::Ui, s: &Session, st: &mut UiState) {
    shortcuts(ui.ctx(), s, st);
    top::show(ui, s, st);
    egui::Panel::bottom("status").exact_size(22.0).show(ui, |ui| {
        ui.horizontal_centered(|ui| match &st.status {
            Some((text, true)) => {
                ui.colored_label(widgets::RED, widgets::clip(text, 220));
            }
            Some((text, false)) => {
                ui.colored_label(widgets::DIM, widgets::clip(text, 220));
            }
            None => {
                ui.colored_label(widgets::DIM, "ready");
            }
        });
    });
    bottom::show(ui, s, st);
    left::show(ui, s, st);
    right::show(ui, s, st);
    viewport::show(ui, s, st);
    reference::window(ui.ctx(), s, st);
}

/// Keyboard shortcuts, active whenever no text field has the keyboard.
fn shortcuts(ctx: &egui::Context, s: &Session, st: &mut UiState) {
    if ctx.egui_wants_keyboard_input() {
        return;
    }
    use egui::Key;
    let (space, period, f, esc, views) = ctx.input(|i| {
        (
            i.key_pressed(Key::Space),
            i.key_pressed(Key::Period),
            i.key_pressed(Key::F),
            i.key_pressed(Key::Escape),
            [i.key_pressed(Key::Num1), i.key_pressed(Key::Num2), i.key_pressed(Key::Num3), i.key_pressed(Key::Num4), i.key_pressed(Key::Num5)],
        )
    });
    if space {
        st.act(if s.running { "sim.stop" } else { "sim.start" }, json!({}));
    }
    if period {
        st.act("sim.step", json!({"ticks": 1}));
    }
    if esc {
        st.armed = None;
    }
    let creature = st.selected.clone();
    if f {
        st.act("camera.set", json!({"view": "three_quarter", "creature": creature}));
    }
    for (i, pressed) in views.into_iter().enumerate() {
        if pressed {
            st.act("camera.set", json!({"view": thrum_core::camera::VIEW_NAMES[i], "creature": creature}));
        }
    }
}

/// Clears an applied egui texture delta when it goes out of scope.
struct DeltaGuard(egui::TexturesDelta);

impl Drop for DeltaGuard {
    fn drop(&mut self) {
        self.0.clear();
    }
}
