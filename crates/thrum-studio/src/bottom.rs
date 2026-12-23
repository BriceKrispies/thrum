//! Bottom panel: timeline, trace, tool history, hot reload, logs and performance.
use crate::state::{Tab, UiState};
use crate::widgets::{clip, intent_color, stage_color, stage_name, AMBER, DIM, GREEN, RED, STAGES};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use thrum_core::trace::TraceEvent;
use thrum_sim::DT;
use thrum_tools::Session;

pub fn show(ui: &mut Ui, s: &Session, st: &mut UiState) {
    egui::Panel::bottom("bottom").default_size(270.0).size_range(130.0..=620.0).resizable(true).show(ui, |ui| {
        ui.horizontal(|ui| {
            for (tab, name) in Tab::ALL {
                ui.selectable_value(&mut st.tab, tab, name);
            }
        });
        ui.separator();
        match st.tab {
            Tab::Timeline => timeline(ui, s, st),
            Tab::Trace => trace_tab(ui, s, st),
            Tab::Tools => tools_tab(ui, s),
            Tab::HotReload => reload_tab(ui, s),
            Tab::Logs => logs_tab(ui, st),
            Tab::Performance => perf_tab(ui, s, st),
        }
    });
}

fn is_step(e: &TraceEvent) -> bool {
    e.kind == "motor.step" || e.kind == "motor.plant"
}

fn timeline(ui: &mut Ui, s: &Session, st: &mut UiState) {
    ui.horizontal(|ui| {
        ui.label("window");
        ui.add(egui::Slider::new(&mut st.timeline.window_secs, 2.0..=120.0).logarithmic(true).suffix(" s"));
        ui.checkbox(&mut st.timeline.show_steps, "motor steps");
        if st.timeline.offset_ticks > 0.5 && ui.button("jump to live").clicked() {
            st.timeline.offset_ticks = 0.0;
        }
        ui.colored_label(DIM, "scroll: zoom   drag: pan   click a marker: inspect");
    });
    let avail = ui.available_size();
    let detail_w = (avail.x * 0.34).clamp(220.0, 420.0);
    let h = avail.y.max(140.0);
    ui.horizontal_top(|ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new((avail.x - detail_w - 14.0).max(160.0), h), Sense::click_and_drag());
        draw_timeline(ui, rect, resp, s, st);
        ui.separator();
        ui.allocate_ui(Vec2::new(detail_w, h), |ui| event_detail(ui, st.timeline.selected.as_ref()));
    });
}

fn draw_timeline(ui: &Ui, rect: Rect, resp: egui::Response, s: &Session, st: &mut UiState) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, Color32::from_gray(22));
    let gutter = 76.0;
    let strip_h = 18.0;
    let axis_h = 16.0;
    let plot = Rect::from_min_max(rect.min + Vec2::new(gutter, 0.0), rect.max);
    let rows_top = plot.top() + strip_h + 3.0;
    let row_h = ((rect.height() - strip_h - axis_h - 6.0) / STAGES.len() as f32).max(6.0);

    // Zoom with scroll, pan by dragging, reset with a double click.
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            st.timeline.window_secs = (st.timeline.window_secs * (-scroll * 0.002).exp()).clamp(2.0, 120.0);
        }
    }
    let tick_now = s.world.tick as f32;
    let win_ticks = st.timeline.window_secs / DT;
    if resp.dragged() {
        st.timeline.offset_ticks = (st.timeline.offset_ticks + resp.drag_delta().x / plot.width().max(1.0) * win_ticks).clamp(0.0, tick_now.max(0.0));
    }
    if resp.double_clicked() {
        st.timeline.offset_ticks = 0.0;
    }
    let t1 = tick_now - st.timeline.offset_ticks;
    let t0 = t1 - win_ticks;
    let x_of = |t: f32| plot.left() + (t - t0) / win_ticks * plot.width();

    // Stage rows and labels.
    for (i, stage) in STAGES.iter().enumerate() {
        let y = rows_top + i as f32 * row_h;
        if i % 2 == 0 {
            painter.rect_filled(Rect::from_min_max(Pos2::new(rect.left(), y), Pos2::new(rect.right(), y + row_h)), 0.0, Color32::from_white_alpha(5));
        }
        painter.text(
            Pos2::new(rect.left() + 6.0, y + row_h * 0.5),
            Align2::LEFT_CENTER,
            stage_name(*stage),
            FontId::proportional(11.0),
            stage_color(*stage).gamma_multiply(0.9),
        );
    }
    painter.text(Pos2::new(rect.left() + 6.0, plot.top() + strip_h * 0.5 + 1.0), Align2::LEFT_CENTER, "intent", FontId::proportional(11.0), DIM);

    // Time axis.
    let axis_y = rect.bottom() - axis_h;
    let secs_per_px = st.timeline.window_secs / plot.width().max(1.0);
    let step = [0.5f32, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0].into_iter().find(|st| st / secs_per_px >= 56.0).unwrap_or(60.0);
    let first = (t0 * DT / step).ceil() as i64;
    let last = (t1 * DT / step).floor() as i64;
    for k in first..=last {
        let t = k as f32 * step / DT;
        let x = x_of(t);
        painter.line_segment([Pos2::new(x, rows_top), Pos2::new(x, axis_y)], Stroke::new(1.0, Color32::from_white_alpha(14)));
        painter.text(Pos2::new(x + 3.0, axis_y + 2.0), Align2::LEFT_TOP, format!("{:.1} s", k as f32 * step), FontId::monospace(10.0), DIM);
    }
    painter.line_segment([Pos2::new(plot.left(), axis_y), Pos2::new(rect.right(), axis_y)], Stroke::new(1.0, Color32::from_gray(70)));
    if st.timeline.offset_ticks < 1.0 {
        let x = x_of(tick_now);
        painter.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, axis_y)], Stroke::new(1.0, Color32::from_rgb(90, 165, 235)));
    }

    // Active intent over time.
    let strip = Rect::from_min_size(Pos2::new(plot.left(), plot.top() + 1.0), Vec2::new(plot.width(), strip_h));
    let sel = st.selected.clone();
    if let Some(ci) = sel.as_ref().and_then(|id| s.world.creatures.iter().position(|c| &c.id == id)) {
        if let Some(hist) = s.world.history.get(ci) {
            let first = hist.partition_point(|x| (x.tick as f32) < t0).saturating_sub(1);
            let mut span: Option<(&str, f32)> = None;
            let close = |name: &str, from: f32, to: f32| {
                let r = Rect::from_min_max(Pos2::new(x_of(from).max(plot.left()), strip.top()), Pos2::new(x_of(to).min(plot.right()), strip.bottom()));
                if r.width() < 0.5 {
                    return;
                }
                painter.rect_filled(r, 2.0, intent_color(name));
                if r.width() > 44.0 {
                    painter.with_clip_rect(r).text(
                        r.left_center() + Vec2::new(4.0, 0.0),
                        Align2::LEFT_CENTER,
                        name,
                        FontId::proportional(11.0),
                        Color32::from_black_alpha(220),
                    );
                }
            };
            let mut end = t0;
            for sm in &hist[first..] {
                let t = sm.tick as f32;
                if t > t1 {
                    break;
                }
                end = t + 1.0;
                match span {
                    Some((name, from)) if name == sm.intent => span = Some((name, from)),
                    Some((name, from)) => {
                        close(name, from, t);
                        span = Some((sm.intent.as_str(), t));
                    }
                    None => span = Some((sm.intent.as_str(), t)),
                }
            }
            if let Some((name, from)) = span {
                close(name, from, end.min(t1));
            }
        }
    }

    // Events.
    let trace = &s.world.trace;
    let start = trace.partition_point(|e| (e.tick as f32) < t0);
    let pointer = resp.hover_pos();
    let mut hovered: Option<(usize, f32)> = None;
    for (i, e) in trace.iter().enumerate().skip(start) {
        if e.tick as f32 > t1 {
            break;
        }
        if (!st.timeline.show_steps && is_step(e)) || (!e.creature.is_empty() && sel.as_deref().map(|id| id != e.creature).unwrap_or(false)) {
            continue;
        }
        let row = STAGES.iter().position(|x| *x == e.stage).unwrap_or(STAGES.len() - 1);
        let x = x_of(e.tick as f32);
        let y = rows_top + (row as f32 + 0.5) * row_h;
        painter.rect_filled(Rect::from_center_size(Pos2::new(x, y), Vec2::new(3.0, (row_h * 0.72).max(4.0))), 1.0, stage_color(e.stage));
        if let Some(p) = pointer {
            if (p.y - y).abs() <= row_h * 0.5 {
                let d = (p.x - x).abs();
                if d <= 5.0 && hovered.map(|h| d < h.1).unwrap_or(true) {
                    hovered = Some((i, d));
                }
            }
        }
    }
    if let Some(e) = &st.timeline.selected {
        let x = x_of(e.tick as f32);
        if x >= plot.left() && x <= plot.right() {
            painter.line_segment([Pos2::new(x, rows_top), Pos2::new(x, axis_y)], Stroke::new(1.0, Color32::from_rgb(255, 255, 255)));
        }
    }
    let clicked = resp.clicked();
    if let Some((i, _)) = hovered {
        let e = &trace[i];
        let row = STAGES.iter().position(|x| *x == e.stage).unwrap_or(0);
        let x = x_of(e.tick as f32);
        let y = rows_top + (row as f32 + 0.5) * row_h;
        painter.rect_stroke(Rect::from_center_size(Pos2::new(x, y), Vec2::new(7.0, row_h * 0.9)), 1.0, Stroke::new(1.0, Color32::WHITE), StrokeKind::Outside);
        if clicked {
            st.timeline.selected = Some(e.clone());
        }
        let mut text = format!("tick {}  ({:.2} s)\n{}\n{}", e.tick, e.tick as f32 * DT, e.kind, e.summary);
        if !e.cause.is_empty() {
            text.push_str(&format!("\ncaused by: {}", e.cause));
        }
        resp.on_hover_text(text);
    }
}

fn event_detail(ui: &mut Ui, ev: Option<&TraceEvent>) {
    let Some(e) = ev else {
        ui.colored_label(DIM, "Click an event marker to inspect it.");
        ui.add_space(6.0);
        for stage in STAGES {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                ui.painter().rect_filled(r, 2.0, stage_color(stage));
                ui.colored_label(DIM, stage_name(stage));
            });
        }
        return;
    };
    ui.label(RichText::new(&e.kind).strong().color(stage_color(e.stage)));
    ui.colored_label(
        DIM,
        format!(
            "tick {}  ·  {:.2} s  ·  {}  ·  {}",
            e.tick,
            e.tick as f32 * DT,
            stage_name(e.stage),
            if e.creature.is_empty() { "world" } else { &e.creature }
        ),
    );
    ui.label(&e.summary);
    if !e.cause.is_empty() {
        ui.colored_label(AMBER, format!("caused by {}", e.cause));
    }
    egui::ScrollArea::both().id_salt("event_json").auto_shrink([false, false]).show(ui, |ui| {
        if e.data.is_null() {
            ui.colored_label(DIM, "no data");
        } else {
            ui.label(RichText::new(serde_json::to_string_pretty(&e.data).unwrap_or_default()).monospace().size(11.0));
        }
    });
}

fn trace_tab(ui: &mut Ui, s: &Session, st: &mut UiState) {
    ui.horizontal(|ui| {
        ui.label("filter");
        ui.add(egui::TextEdit::singleline(&mut st.trace_filter).desired_width(220.0).hint_text("stage, kind, creature or text"));
        ui.checkbox(&mut st.timeline.show_steps, "motor steps");
        ui.colored_label(DIM, format!("{} events kept, {} dropped", s.world.trace.len(), s.world.trace_dropped));
    });
    let filter = st.trace_filter.to_lowercase();
    let avail = ui.available_size();
    let detail_w = (avail.x * 0.3).clamp(200.0, 380.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui(Vec2::new(avail.x - detail_w - 14.0, avail.y), |ui| {
            egui::ScrollArea::both().id_salt("trace_table").auto_shrink([false, false]).show(ui, |ui| {
                egui::Grid::new("trace_grid").striped(true).num_columns(5).spacing([10.0, 2.0]).show(ui, |ui| {
                    for h in ["tick", "stage", "kind", "summary", "cause"] {
                        ui.label(RichText::new(h).color(DIM));
                    }
                    ui.end_row();
                    let rows = s.world.trace.iter().rev().filter(|e| {
                        (st.timeline.show_steps || !is_step(e))
                            && (filter.is_empty()
                                || stage_name(e.stage).contains(&filter)
                                || e.kind.to_lowercase().contains(&filter)
                                || e.creature.to_lowercase().contains(&filter)
                                || e.summary.to_lowercase().contains(&filter))
                    });
                    for e in rows.take(250) {
                        let is_sel = st.timeline.selected.as_ref().map(|x| x == e).unwrap_or(false);
                        if ui.selectable_label(is_sel, e.tick.to_string()).clicked() {
                            st.timeline.selected = Some(e.clone());
                        }
                        ui.colored_label(stage_color(e.stage), stage_name(e.stage));
                        ui.label(&e.kind);
                        ui.label(clip(&e.summary, 90)).on_hover_text(&e.summary);
                        ui.colored_label(DIM, &e.cause);
                        ui.end_row();
                    }
                });
            });
        });
        ui.separator();
        ui.allocate_ui(Vec2::new(detail_w, avail.y), |ui| event_detail(ui, st.timeline.selected.as_ref()));
    });
}

fn tools_tab(ui: &mut Ui, s: &Session) {
    egui::ScrollArea::both().id_salt("tool_table").auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new("tool_grid").striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
            for h in ["seq", "tick", "tool", "", "ms", "params", "result"] {
                ui.label(RichText::new(h).color(DIM));
            }
            ui.end_row();
            for c in s.tool_log.iter().rev().take(200) {
                ui.label(c.seq.to_string());
                ui.label(c.tick.to_string());
                ui.label(RichText::new(&c.tool).strong());
                if c.ok {
                    ui.colored_label(GREEN, "ok");
                } else {
                    ui.colored_label(RED, "fail");
                }
                ui.label(format!("{:.1}", c.ms));
                ui.label(clip(&c.params, 60)).on_hover_text(&c.params);
                ui.colored_label(if c.ok { Color32::from_gray(190) } else { RED }, clip(&c.summary, 80)).on_hover_text(&c.summary);
                ui.end_row();
            }
        });
    });
}

fn reload_tab(ui: &mut Ui, s: &Session) {
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        ui.label(RichText::new("Recent reloads").strong());
        egui::ScrollArea::vertical().id_salt("reload_events").auto_shrink([false, false]).show(ui, |ui| {
            let events = s.reload_log.recent(50);
            if events.is_empty() {
                ui.colored_label(DIM, "No file has been reloaded yet.");
            }
            for e in events.iter().rev() {
                let status = format!("{:?}", e.status);
                let col = match status.as_str() {
                    "Applied" => GREEN,
                    "Rejected" => RED,
                    _ => DIM,
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("#{}", e.seq)).monospace());
                    ui.colored_label(col, status.to_lowercase());
                    ui.label(&e.kind);
                    ui.colored_label(DIM, format!("{:.0} ms", e.latency_ms));
                    ui.label(clip(&e.source, 46)).on_hover_text(&e.source);
                });
                ui.colored_label(Color32::from_gray(190), format!("    {}", e.message));
                if !e.rebuilt.is_empty() {
                    ui.colored_label(DIM, format!("    rebuilt: {}", e.rebuilt.join(", ")));
                }
                for err in &e.errors {
                    ui.colored_label(RED, format!("    {err}"));
                }
            }
        });

        let ui = &mut cols[1];
        egui::ScrollArea::vertical().id_salt("reload_side").auto_shrink([false, false]).show(ui, |ui| {
            ui.label(RichText::new("Watched").strong());
            if s.watched.is_empty() {
                ui.colored_label(DIM, "nothing watched");
            }
            for w in &s.watched {
                ui.label(format!("{}  [{}]", w.path.display(), w.kind));
            }
            ui.add_space(6.0);
            ui.label(RichText::new("Shader").strong());
            match &s.renderer.last_shader_error {
                Some(e) => {
                    ui.colored_label(RED, "last shader reload was rejected; the previous pipelines keep running");
                    ui.label(RichText::new(e).monospace().size(11.0).color(RED));
                }
                None => {
                    ui.colored_label(GREEN, "no shader error");
                }
            }
            ui.add_space(6.0);
            ui.label(RichText::new("Validation failures").strong());
            if s.validation.is_empty() {
                ui.colored_label(DIM, "none");
            }
            for v in s.validation.iter().rev().take(25) {
                ui.colored_label(AMBER, format!("#{}  tick {}  {}", v.seq, v.tick, clip(&v.source, 60)));
                for e in &v.errors {
                    ui.colored_label(RED, format!("    {}", clip(e, 140))).on_hover_text(e);
                }
            }
        });
    });
}

fn logs_tab(ui: &mut Ui, st: &UiState) {
    egui::ScrollArea::both().id_salt("logs").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        let lines = st.logs["lines"].as_array();
        if lines.map(|l| l.is_empty()).unwrap_or(true) {
            ui.colored_label(DIM, "No log lines yet.");
        }
        for l in lines.into_iter().flatten() {
            let level = l["level"].as_str().unwrap_or("").to_lowercase();
            let col = match level.as_str() {
                "error" => RED,
                "warn" => AMBER,
                "debug" | "trace" => DIM,
                _ => Color32::from_gray(200),
            };
            ui.label(
                RichText::new(format!("{:<5} {}: {}", level.to_uppercase(), l["target"].as_str().unwrap_or(""), l["message"].as_str().unwrap_or("")))
                    .monospace()
                    .size(11.0)
                    .color(col),
            );
        }
    });
}

fn perf_tab(ui: &mut Ui, s: &Session, st: &UiState) {
    let r = s.perf.report();
    egui::Grid::new("perf").striped(true).spacing([16.0, 3.0]).show(ui, |ui| {
        for h in ["", "samples", "mean ms", "median ms", "p95 ms", "max ms"] {
            ui.label(RichText::new(h).color(DIM));
        }
        ui.end_row();
        for (key, name) in [("simulation_tick", "simulation tick"), ("render", "3D render"), ("studio_frame", "studio frame")] {
            let v = &r[key];
            ui.label(RichText::new(name).strong());
            ui.label(v["samples"].as_u64().unwrap_or(0).to_string());
            for k in ["mean_ms", "median_ms", "p95_ms", "max_ms"] {
                match v[k].as_f64() {
                    Some(x) => ui.label(format!("{x:.2}")),
                    None => ui.colored_label(DIM, "-"),
                };
            }
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    ui.colored_label(DIM, format!("{:.0} fps (smoothed)   ·   {}   ·   {} tool calls logged", st.fps, s.adapter.name, s.tool_log.len()));
}
