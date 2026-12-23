//! The central viewport: shows the offscreen 3D render and turns pointer input into camera moves.

use super::UiIo;
use crate::camera::PAN_PER_POINT;
use crate::state::AppState;
use egui::{Align2, Color32, FontId, PointerButton, Rect, Sense, Ui};

/// Wheel points per zoom step.
const POINTS_PER_ZOOM_STEP: f32 = 40.0;

pub fn draw(ui: &mut Ui, app: &mut AppState, io: &mut UiIo) {
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let ppp = ui.ctx().pixels_per_point();
    io.viewport_px = ((rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32);
    match io.viewport_texture {
        Some(id) => {
            ui.painter().image(id, rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            ui.painter().rect_filled(rect, 0.0, Color32::from_gray(24));
        }
    }

    // Pointer input reaches the viewport only when the pointer is over it: panels have their own
    // responses, so a drag that starts on a panel never gets here.
    let ctrl = ui.input(|i| i.modifiers.ctrl);
    if response.dragged_by(PointerButton::Primary) {
        let d = response.drag_delta();
        if ctrl && app.fields.look_at {
            let (right, up) = app.camera.basis();
            let k = PAN_PER_POINT * app.camera.distance;
            let shift = |i: usize| right[i] * d.x * k - up[i] * d.y * k;
            let t = app.fields.look_target;
            app.fields.look_target = [t[0] + shift(0), t[1] + shift(1), t[2] + shift(2)];
        } else {
            app.camera.orbit(d.x, d.y);
        }
    }
    if response.dragged_by(PointerButton::Secondary) || response.dragged_by(PointerButton::Middle) {
        let d = response.drag_delta();
        app.camera.pan(d.x, d.y);
    }
    if response.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            app.camera.zoom(scroll / POINTS_PER_ZOOM_STEP);
        }
    }
    if response.double_clicked() {
        app.frame_camera();
    }

    let mut label = String::new();
    if let Some(s) = &app.shown {
        label = format!("{}  tick {}  {} {:.2}s", s.shown.creature_id, s.shown.development.tick, app.session.view.animation, app.session.view.animation_time);
        if s.shown_tick.is_some() {
            label.push_str("  (scrubbed)");
        }
        if let Some((other, _)) = &app.compare_doc {
            label.push_str(&format!("   vs {other}"));
        }
    }
    ui.painter().text(rect.left_top() + egui::vec2(10.0, 8.0), Align2::LEFT_TOP, label, FontId::monospace(12.0), Color32::from_gray(210));
}
