//! The central 3D viewport: camera control, click-to-place stimuli and text labels.
use crate::state::{CamInput, UiState};
use crate::stim;
use crate::widgets::{intent_color, DIM};
use egui::{Align2, Color32, FontId, PointerButton, Pos2, Rect, Sense, Vec2};
use serde_json::json;
use thrum_core::camera::Camera;
use thrum_core::Vec3;
use thrum_tools::Session;

pub fn show(ui: &mut egui::Ui, s: &Session, st: &mut UiState) {
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let size = ui.available_size_before_wrap();
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let ppp = ui.ctx().pixels_per_point();
        st.vp_px = [(rect.width() * ppp).round().max(16.0) as u32, (rect.height() * ppp).round().max(16.0) as u32];
        st.cam.viewport_h = rect.height().max(1.0);
        let painter = ui.painter_at(rect);
        match st.vp_tex {
            Some(id) => {
                painter.image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                painter.rect_filled(rect, 0.0, Color32::from_gray(20));
            }
        }

        // Camera control.
        if resp.dragged_by(PointerButton::Primary) {
            let d = resp.drag_delta();
            st.cam.yaw -= d.x * 0.008;
            st.cam.pitch += d.y * 0.008;
        }
        if resp.dragged_by(PointerButton::Secondary) || resp.dragged_by(PointerButton::Middle) {
            st.cam.pan += resp.drag_delta();
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                st.cam.zoom *= (-scroll * 0.0015).exp();
            }
        }
        if resp.double_clicked() {
            st.act("camera.set", json!({"view": "three_quarter", "creature": st.selected}));
        }
        if let Some(armed) = st.armed {
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if resp.clicked_by(PointerButton::Primary) {
                if let Some(hit) = resp.interact_pointer_pos().and_then(|p| ground_hit(&s.camera, rect, p)) {
                    let (m, p) = stim::place(&s.world, armed, hit, st.counter);
                    st.counter += 1;
                    st.act(&m, p);
                }
            }
        }

        labels(&painter, rect, s, st);

        // Heads-up text.
        let mut hud = format!("yaw {:.0}  pitch {:.0}  dist {:.2} m", s.camera.yaw.to_degrees(), s.camera.pitch.to_degrees(), s.camera.distance);
        if !s.running {
            hud.push_str("   paused");
        }
        painter.text(rect.left_top() + Vec2::new(8.0, 6.0), Align2::LEFT_TOP, hud, FontId::monospace(11.0), DIM);
        if let Some(a) = st.armed {
            painter.text(
                rect.center_top() + Vec2::new(0.0, 8.0),
                Align2::CENTER_TOP,
                format!("click on the ground to place a {}  (Esc to cancel)", a.label()),
                FontId::proportional(13.0),
                Color32::from_rgb(240, 200, 90),
            );
        }
        painter.text(
            rect.left_bottom() + Vec2::new(8.0, -6.0),
            Align2::LEFT_BOTTOM,
            "drag: orbit   right-drag: pan   wheel: zoom   F / double-click: frame   1-5: views   Space: run   . : step",
            FontId::proportional(11.0),
            Color32::from_gray(110),
        );
    });
}

/// Creature ids with their intent, and the ids of the things they perceive.
fn labels(painter: &egui::Painter, rect: Rect, s: &Session, st: &UiState) {
    let to_screen = |p: Vec3| s.camera.project(p, rect.width(), rect.height()).map(|v| rect.min + Vec2::new(v.x, v.y));
    for c in &s.world.creatures {
        if let Ok((_, hi)) = s.creature_bounds(&c.id) {
            let top = Vec3::new(c.frame.root.t.x, hi.y + 0.05, c.frame.root.t.z);
            if let Some(p) = to_screen(top) {
                let selected = st.selected.as_deref() == Some(c.id.as_str());
                let col = intent_color(&c.intent.intent_id);
                let text = format!("{}  ·  {}", c.id, c.intent.intent_id);
                pill(painter, p, &text, if selected { Color32::WHITE } else { Color32::from_gray(205) }, col, 13.0);
            }
        }
        for pc in c.mind.state().percepts.values() {
            if let Some(p) = to_screen(pc.pos + Vec3::Y * (pc.radius + 0.03)) {
                let col = if pc.visible { Color32::from_rgb(120, 220, 230) } else { Color32::from_gray(130) };
                pill(painter, p, &pc.id, col, Color32::from_gray(70), 11.0);
            }
        }
    }
}

fn pill(painter: &egui::Painter, at: Pos2, text: &str, color: Color32, accent: Color32, size: f32) {
    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(size), color);
    let r = Rect::from_center_size(at - Vec2::new(0.0, galley.size().y * 0.5 + 4.0), galley.size() + Vec2::new(10.0, 4.0));
    painter.rect_filled(r, 4.0, Color32::from_black_alpha(150));
    painter.rect_filled(Rect::from_min_size(r.min, Vec2::new(3.0, r.height())), 2.0, accent);
    painter.galley(r.min + Vec2::new(6.0, 2.0), galley, color);
}

/// The point where the ray under `pos` meets the ground plane y = 0.
fn ground_hit(cam: &Camera, rect: Rect, pos: Pos2) -> Option<Vec3> {
    let nx = (pos.x - rect.left()) / rect.width() * 2.0 - 1.0;
    let ny = 1.0 - (pos.y - rect.top()) / rect.height() * 2.0;
    let inv = cam.view_proj(rect.width() / rect.height()).inverse();
    let a = inv.project_point3(Vec3::new(nx, ny, 0.0));
    let b = inv.project_point3(Vec3::new(nx, ny, 1.0));
    let d = b - a;
    if d.y.abs() < 1e-6 {
        return None;
    }
    let t = -a.y / d.y;
    (t > 0.0).then(|| a + d * t)
}

/// Apply mouse camera changes gathered during the UI pass.
pub fn apply_camera(s: &mut Session, c: &mut CamInput) {
    let cam = &mut s.camera;
    cam.yaw += c.yaw;
    cam.pitch = (cam.pitch + c.pitch).clamp(-1.55, 1.55);
    if c.pan != Vec2::ZERO {
        let fwd = (cam.target - cam.eye()).normalize_or(Vec3::NEG_Z);
        let right = fwd.cross(Vec3::Y).normalize_or(Vec3::X);
        let up = right.cross(fwd);
        let per_pt = match cam.ortho_half_height {
            Some(h) => 2.0 * h / c.viewport_h,
            None => 2.0 * cam.distance * (cam.fov_y * 0.5).tan() / c.viewport_h,
        };
        cam.target += (-right * c.pan.x + up * c.pan.y) * per_pt;
    }
    if (c.zoom - 1.0).abs() > 1e-6 {
        match cam.ortho_half_height {
            Some(h) => cam.ortho_half_height = Some((h * c.zoom).clamp(0.02, 20.0)),
            None => cam.distance = (cam.distance * c.zoom).clamp(0.05, 40.0),
        }
    }
    *c = CamInput { viewport_h: c.viewport_h, ..Default::default() };
}
