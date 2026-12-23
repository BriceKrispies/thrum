//! The egui user interface: toolbar, side panels, bottom panel and the viewport.

mod bottom;
mod left;
mod right;
mod viewport;
pub mod widgets;

use crate::state::AppState;
use egui::{Color32, RichText, Ui};
use thrum_gen_runtime::reload::ReloadStatus;

/// What the UI exchanges with the window layer each frame.
#[derive(Default)]
pub struct UiIo {
    /// The offscreen 3D render, registered with egui; absent until the first frame has sized it.
    pub viewport_texture: Option<egui::TextureId>,
    /// Size in physical pixels the viewport occupied this frame; the next 3D render uses it.
    pub viewport_px: (u32, u32),
    pub adapter: String,
    pub fps: f32,
}

pub fn draw(ui: &mut Ui, app: &mut AppState, io: &mut UiIo) {
    if ui.input(|i| i.key_pressed(egui::Key::F5)) {
        app.restart_requested = true;
    }
    egui::Panel::top("toolbar").show(ui, |ui| toolbar(ui, app, io));
    egui::Panel::bottom("bottom").resizable(true).default_size(240.0).show(ui, |ui| bottom::draw(ui, app));
    egui::Panel::left("left").resizable(true).default_size(380.0).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("left_scroll").show(ui, |ui| left::draw(ui, app));
    });
    egui::Panel::right("right").resizable(true).default_size(400.0).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("right_scroll").show(ui, |ui| right::draw(ui, app));
    });
    egui::CentralPanel::no_frame().show(ui, |ui| viewport::draw(ui, app, io));
}

fn toolbar(ui: &mut Ui, app: &mut AppState, io: &UiIo) {
    ui.horizontal(|ui| {
        if ui.button("Restart (F5)").on_hover_text("Save the editor state and exit with status 75; a supervisor starts the studio again").clicked() {
            app.restart_requested = true;
        }
        ui.separator();
        match &app.shown {
            Some(s) => ui.label(format!("{}  tick {}  {}", s.latest.creature_id, s.latest.development.tick, s.latest.development.stage)),
            None => ui.label("no creature"),
        };
        ui.separator();
        ui.label(RichText::new(format!("{}  {:.0} fps", io.adapter, io.fps)).weak());
        let errors = app.log.back().filter(|e| e.level == crate::state::Level::Error);
        if let Some(e) = errors {
            ui.separator();
            ui.label(RichText::new(format!("last failure: {} {}", e.command, e.code)).color(Color32::from_rgb(235, 90, 90)));
        }
    });
    if let Some(ev) = app.session.live.log.last() {
        if ev.status == ReloadStatus::Rejected {
            let message = ev.error.as_ref().map_or(String::new(), |e| format!("{}: {}", e.code, e.message));
            ui.label(
                RichText::new(format!("Reload #{} of {} was rejected ({message}). The last good state is still active.", ev.generation, ev.path))
                    .color(Color32::from_rgb(255, 200, 120))
                    .strong(),
            );
        }
    }
}
