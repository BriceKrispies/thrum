//! Small drawing helpers shared by the panels.
use egui::{Align2, Color32, FontId, Pos2, Sense, Shape, Stroke, Ui};
use std::collections::VecDeque;
use thrum_core::trace::Stage;

pub const RED: Color32 = Color32::from_rgb(235, 90, 80);
pub const AMBER: Color32 = Color32::from_rgb(235, 175, 60);
pub const GREEN: Color32 = Color32::from_rgb(110, 205, 120);
pub const DIM: Color32 = Color32::from_rgb(140, 145, 155);
pub const ACCENT: Color32 = Color32::from_rgb(90, 165, 235);

pub fn hsv(h: f32, s: f32, v: f32) -> Color32 {
    let h = (h.rem_euclid(1.0)) * 6.0;
    let i = h.floor();
    let f = h - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as i32 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// A stable colour for an intent id.
pub fn intent_color(id: &str) -> Color32 {
    let mut h: u32 = 2166136261;
    for b in id.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    hsv((h % 997) as f32 / 997.0, 0.55, 0.78)
}

pub const STAGES: [Stage; 8] = [Stage::Stimulus, Stage::Perception, Stage::State, Stage::Intent, Stage::Motor, Stage::Movement, Stage::Feedback, Stage::System];

pub fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Stimulus => "stimulus",
        Stage::Perception => "perception",
        Stage::State => "state",
        Stage::Intent => "intent",
        Stage::Motor => "motor",
        Stage::Movement => "movement",
        Stage::Feedback => "feedback",
        Stage::System => "system",
    }
}

pub fn stage_color(s: Stage) -> Color32 {
    match s {
        Stage::Stimulus => Color32::from_rgb(240, 150, 60),
        Stage::Perception => Color32::from_rgb(90, 190, 235),
        Stage::State => Color32::from_rgb(190, 130, 235),
        Stage::Intent => Color32::from_rgb(120, 220, 130),
        Stage::Motor => Color32::from_rgb(235, 100, 120),
        Stage::Movement => Color32::from_rgb(235, 215, 90),
        Stage::Feedback => Color32::from_rgb(130, 160, 240),
        Stage::System => Color32::from_rgb(160, 160, 170),
    }
}

/// A labelled horizontal bar for a value in `lo..=hi`.
pub fn bar(ui: &mut Ui, label: &str, value: f32, lo: f32, hi: f32, color: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized([74.0, 16.0], egui::Label::new(label));
        let w = (ui.available_width() - 46.0).max(40.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 12.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 2.0, Color32::from_gray(36));
        let t = if hi > lo { ((value - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
        let mut fill = rect;
        fill.set_width(rect.width() * t);
        p.rect_filled(fill, 2.0, color);
        ui.label(format!("{value:.2}"));
    });
}

/// A rolling line plot drawn with the painter.
pub fn plot(ui: &mut Ui, title: &str, data: &VecDeque<f32>, color: Color32, fixed: Option<(f32, f32)>) {
    let size = egui::vec2(ui.available_width().max(60.0), 54.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, Color32::from_gray(24));
    let (mut lo, mut hi) = fixed.unwrap_or_else(|| {
        let lo = data.iter().copied().fold(f32::MAX, f32::min);
        let hi = data.iter().copied().fold(f32::MIN, f32::max);
        if data.is_empty() {
            (0.0, 1.0)
        } else {
            (lo, hi)
        }
    });
    if hi - lo < 1e-4 {
        lo -= 0.5e-2;
        hi += 0.5e-2;
    }
    if data.len() > 1 {
        let n = (data.len() - 1) as f32;
        let pts: Vec<Pos2> = data
            .iter()
            .enumerate()
            .map(|(i, v)| {
                Pos2::new(rect.left() + rect.width() * i as f32 / n, rect.bottom() - 3.0 - (rect.height() - 6.0) * ((v - lo) / (hi - lo)).clamp(0.0, 1.0))
            })
            .collect();
        p.add(Shape::line(pts, Stroke::new(1.5, color)));
    }
    let last = data.back().copied().unwrap_or(0.0);
    p.text(rect.left_top() + egui::vec2(5.0, 3.0), Align2::LEFT_TOP, format!("{title}  {last:.3}"), FontId::proportional(11.0), Color32::from_gray(200));
}

/// A two-column key/value row for use inside a `Grid`.
pub fn kv(ui: &mut Ui, key: &str, value: impl Into<String>) {
    ui.label(egui::RichText::new(key).color(DIM));
    ui.label(value.into());
    ui.end_row();
}

/// Trim a string to `n` characters with an ellipsis.
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}
