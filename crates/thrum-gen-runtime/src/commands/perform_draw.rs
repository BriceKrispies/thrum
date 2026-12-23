//! The images of a performer run: a contact sheet of the creature at the moments that matter, a
//! top-down map of the root's path with the targets and footfalls, trails of chosen landmarks, and
//! an animated or numbered frame sequence. The sheet and the sequence need a GPU; the map and the
//! trails are drawn on the CPU from the record.

use super::motion_compose::{border, evidence_id, manifest_entry, merge_evidence, save_image, tile_label, Grid, LegendItem, AMBER, COOL, WARM};
use super::motion_compose::{encode_apng, project_to};
use super::motion_plot::{canvas, DIM, FG};
use super::motion_render::{beat_color, camera_for, frame_world_bounds, heading_deg, render_posed, scene_geometry, Bounds, Look, SceneGeom, Shot, ViewSpec};
use super::perform_run::{Recorder, Sample};
use super::pose_support::Prepared;
use crate::image::{draw_line, draw_ring, draw_text, fill_disc, fill_rect};
use crate::session::{write_atomic, Session};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_intent::PerformerEvent;
use thrum_gen_motion::Scene;
use thrum_gen_render::{union_bounds, LightingPreset, Overlays, RenderPassKind};
use thrum_gen_rig::{landmark_positions, ControlState};

/// What the images of a run are drawn with.
pub(crate) struct DrawOpts {
    pub size: u32,
    pub columns: u32,
    pub view: ViewSpec,
    pub lighting: LightingPreset,
    pub clay: bool,
    pub fur: bool,
    pub sheet_times: Option<Vec<f32>>,
    pub sheet_count: usize,
    pub landmarks: Vec<String>,
    pub sheet: bool,
    pub map: bool,
    pub trails: bool,
    /// An animated PNG: path and frames per second.
    pub apng: Option<(String, u32)>,
    /// A directory for numbered PNG frames.
    pub sequence: Option<String>,
    pub title: Vec<String>,
}

/// Most frames of an animation or sequence.
const MAX_ANIMATION: usize = 600;

fn rgba(c: [u8; 3]) -> [u8; 4] {
    [c[0], c[1], c[2], 255]
}

fn lerp(a: [u8; 3], b: [u8; 3], u: f32) -> [u8; 3] {
    std::array::from_fn(|k| (f32::from(a[k]) + (f32::from(b[k]) - f32::from(a[k])) * u.clamp(0.0, 1.0)).round() as u8)
}

// ------------------------------------------------------------------ key times

/// The moments a sheet shows: each intention start and each change of the body's capability, thinned
/// to `n`, with evenly spaced times added when there are fewer.
pub(crate) fn key_times(rec: &Recorder, n: usize) -> Vec<f32> {
    let end = rec.samples.last().map_or(0.0, |s| s.t);
    let mut times: Vec<f32> = vec![0.0];
    for e in &rec.events {
        if matches!(e.event, PerformerEvent::Started { .. } | PerformerEvent::Reached { .. }) {
            times.push((e.t + 0.4).min(end));
        }
    }
    let mut last: Option<&str> = None;
    for s in &rec.samples {
        if s.capability.as_deref() != last {
            times.push(s.t);
            last = s.capability.as_deref();
        }
    }
    times.push(end);
    times.sort_by(f32::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    while times.len() > n {
        // Drop the time closest to its neighbour.
        let drop = (1..times.len().saturating_sub(1)).min_by(|&a, &b| (times[a + 1] - times[a - 1]).total_cmp(&(times[b + 1] - times[b - 1])));
        match drop {
            Some(i) => {
                times.remove(i);
            }
            None => break,
        }
    }
    while times.len() < n && end > 0.0 {
        let gap = (1..times.len()).max_by(|&a, &b| (times[a] - times[a - 1]).total_cmp(&(times[b] - times[b - 1])));
        match gap {
            Some(i) if times[i] - times[i - 1] > 0.5 => times.insert(i, 0.5 * (times[i] + times[i - 1])),
            _ => break,
        }
    }
    times
}

/// The sample nearest to `t`.
fn nearest_sample(rec: &Recorder, t: f32) -> Option<&Sample> {
    rec.samples.iter().min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
}

// ------------------------------------------------------------------ framing

struct Framing {
    world: Bounds,
    relative: Bounds,
}

fn shift(b: Bounds, d: [f32; 3]) -> Bounds {
    ([b.0[0] + d[0], b.0[1] + d[1], b.0[2] + d[2]], [b.1[0] + d[0], b.1[1] + d[1], b.1[2] + d[2]])
}

fn grow(b: Bounds, by: f32) -> Bounds {
    ([b.0[0] - by, b.0[1] - by, b.0[2] - by], [b.1[0] + by, b.1[1] + by, b.1[2] + by])
}

fn framing(prep: &Prepared, scene: &Scene, rec: &Recorder) -> Framing {
    let l = prep.articulation.reference_length;
    let mut world: Option<Bounds> = None;
    let mut relative: Option<Bounds> = None;
    for s in &rec.samples {
        let b = frame_world_bounds(prep, &s.frame);
        let at = s.root();
        world = Some(world.map_or(b, |w| union_bounds(w, b)));
        let r = shift(b, [-at[0], -at[1], -at[2]]);
        relative = Some(relative.map_or(r, |w| union_bounds(w, r)));
    }
    let mut world = grow(world.unwrap_or(([0.0; 3], [0.0; 3])), 0.15 * l);
    let relative = grow(relative.unwrap_or(([0.0; 3], [0.0; 3])), 0.15 * l);
    let radius = |name: &str| scene.targets.iter().find(|t| t.id == name).map_or(0.2, |t| t.radius.max(0.05));
    for s in &rec.samples {
        for (name, p) in &s.live {
            let r = radius(name);
            world = union_bounds(world, ([p[0] - r, p[1] - r, p[2] - r], [p[0] + r, p[1] + r, p[2] + r]));
        }
    }
    let ground = rec.samples.iter().map(|s| scene.height(s.root()[0], s.root()[2])).fold(f32::MAX, f32::min);
    if ground.is_finite() && ground < f32::MAX {
        world.0[1] = world.0[1].min(ground);
    }
    Framing { world, relative }
}

fn shot_of(f: &Framing, prep: &Prepared, scene: &Scene, view: &ViewSpec, s: &Sample, size: u32) -> Shot {
    let height_m = prep.art.geometry.graph.bounds_max[1] - prep.art.geometry.graph.bounds_min[1];
    let (bounds, heading) = if view.kind.is_follow() {
        let at = s.root();
        let mut b = shift(f.relative, at);
        b.0[1] = b.0[1].min(scene.height(at[0], at[2]));
        (b, heading_deg(&s.frame.root))
    } else {
        (f.world, 0.0)
    };
    Shot { camera: camera_for(&view.kind, None, height_m, bounds, 1.0, heading), bounds, width: size, height: size }
}

/// Rings at the targets' live positions, with their names.
fn draw_live_targets(img: &mut TextureImage, shot: &Shot, scene: &Scene, s: &Sample) {
    let mut seen: BTreeMap<String, [f32; 3]> = scene.targets.iter().map(|t| (t.id.clone(), t.position)).collect();
    seen.extend(s.live.iter().map(|(k, v)| (k.clone(), *v)));
    for (name, p) in seen {
        let radius = scene.targets.iter().find(|t| t.id == name).map_or(0.2, |t| t.radius.max(0.02));
        let Some((cx, cy)) = project_to(img, &shot.camera, shot.bounds, p) else { continue };
        let r = project_to(img, &shot.camera, shot.bounds, [p[0] + radius, p[1], p[2]])
            .map_or(4.0, |(ex, ey)| (((ex - cx).pow(2) + (ey - cy).pow(2)) as f32).sqrt())
            .clamp(4.0, 60.0) as i64;
        draw_ring(img, cx, cy, r, AMBER);
        draw_line(img, cx - r / 2, cy, cx + r / 2, cy, AMBER);
        draw_line(img, cx, cy - r / 2, cx, cy + r / 2, AMBER);
        draw_text(img, cx + r + 3, cy - 3, &name, 1, AMBER);
    }
}

// ------------------------------------------------------------------ one tile

struct Stage {
    framing: Framing,
    scene_geom: Option<SceneGeom>,
    look: Look,
}

fn draw_sample(session: &mut Session, prep: &Prepared, scene: &Scene, stage: &Stage, view: &ViewSpec, s: &Sample, size: u32) -> Result<TextureImage> {
    let shot = shot_of(&stage.framing, prep, scene, view, s, size);
    let rig = &prep.art.geometry.rig;
    let model = landmark_positions(&prep.articulation, rig, &s.frame.pose);
    let contact_points: Vec<[f32; 3]> = s.planted.iter().filter_map(|n| model.get(n).copied()).collect();
    let mut img = render_posed(session, prep, stage.scene_geom.as_ref(), &s.frame, &ControlState::new(), &stage.look, &shot, None, contact_points)?;
    draw_live_targets(&mut img, &shot, scene, s);
    Ok(img)
}

fn prepare_stage(session: &mut Session, prep: &Prepared, scene: &Scene, rec: &Recorder, o: &DrawOpts) -> Result<Stage> {
    let framing = framing(prep, scene, rec);
    let scene_geom = scene_geometry(session, scene, framing.world, prep.articulation.reference_length)?;
    let look = Look::new(RenderPassKind::Beauty, o.lighting, o.clay, o.fur, Overlays { contacts: true, ..Overlays::default() });
    Ok(Stage { framing, scene_geom, look })
}

// ------------------------------------------------------------------ the sheet

fn capability_names(rec: &Recorder) -> Vec<String> {
    let mut names: Vec<String> = rec.samples.iter().filter_map(|s| s.capability.clone()).collect();
    names.sort();
    names.dedup();
    names
}

fn sheet_image(session: &mut Session, prep: &Prepared, scene: &Scene, stage: &Stage, rec: &Recorder, o: &DrawOpts) -> Result<(TextureImage, Vec<f32>)> {
    let times = o.sheet_times.clone().unwrap_or_else(|| key_times(rec, o.sheet_count));
    let names = capability_names(rec);
    let mut tiles = Vec::new();
    let mut used = Vec::new();
    for &t in &times {
        let Some(s) = nearest_sample(rec, t) else { continue };
        let mut img = draw_sample(session, prep, scene, stage, &o.view, s, o.size)?;
        let idx = names.iter().position(|n| Some(n) == s.capability.as_ref()).unwrap_or(0);
        let phase = s.phase.map_or(String::new(), |p| format!("{p:?}").to_lowercase());
        let lines = vec![
            format!("t={:.2}s {}", s.t, if s.moving { "moving" } else { "still" }),
            format!("{} {}", s.capability.as_deref().unwrap_or("-"), phase),
            format!("{:?}", s.posture).to_lowercase(),
        ];
        tile_label(&mut img, &lines, (o.size / 220).clamp(1, 3));
        border(&mut img, beat_color(idx), 2);
        tiles.push(Some(img));
        used.push(s.t);
    }
    let columns = o.columns.clamp(1, 8).min(tiles.len().max(1) as u32);
    let rows = (tiles.len() as u32).div_ceil(columns).max(1);
    let grid = Grid {
        tile: o.size,
        columns,
        rows,
        row_heads: Vec::new(),
        col_heads: Vec::new(),
        title: o.title.clone(),
        legend: names.iter().enumerate().map(|(i, n)| LegendItem::Swatch(beat_color(i), n.clone())).collect(),
    };
    Ok((grid.compose(&tiles), used))
}

// ------------------------------------------------------------------ plots

/// A rectangle of an image with a data range, for the map and the trails.
struct Plot {
    x0: i64,
    y0: i64,
    w: i64,
    h: i64,
    lo: (f32, f32),
    hi: (f32, f32),
}

impl Plot {
    fn px(&self, x: f32, y: f32) -> (i64, i64) {
        let span = |lo: f32, hi: f32| {
            let d = hi - lo;
            if d.abs() < 1e-6 {
                1e-6
            } else {
                d
            }
        };
        let u = (x - self.lo.0) / span(self.lo.0, self.hi.0);
        let v = (y - self.lo.1) / span(self.lo.1, self.hi.1);
        (self.x0 + (u * self.w as f32) as i64, self.y0 + (v * self.h as f32) as i64)
    }

    fn line(&self, img: &mut TextureImage, a: (f32, f32), b: (f32, f32), color: [u8; 4]) {
        let (p, q) = (self.px(a.0, a.1), self.px(b.0, b.1));
        draw_line(img, p.0, p.1, q.0, q.1, color);
    }

    fn frame(&self, img: &mut TextureImage) {
        for (a, b) in [((0, 0), (self.w, 0)), ((0, self.h), (self.w, self.h)), ((0, 0), (0, self.h)), ((self.w, 0), (self.w, self.h))] {
            draw_line(img, self.x0 + a.0, self.y0 + a.1, self.x0 + b.0, self.y0 + b.1, DIM);
        }
    }
}

fn time_color(t: f32, end: f32) -> [u8; 4] {
    rgba(lerp(COOL, WARM, t / end.max(1e-3)))
}

/// Intentions that were never sent through `intend` (the `then` links) are named by id only.
fn start_labels(rec: &Recorder) -> Vec<(f32, String)> {
    let mut kinds: BTreeMap<&str, &str> = BTreeMap::new();
    for (_, i) in &rec.intentions {
        for link in i.chain() {
            kinds.insert(&link.id, &link.kind);
        }
    }
    rec.events
        .iter()
        .filter_map(|e| match &e.event {
            PerformerEvent::Started { intention } => Some((e.t, format!("{intention} {}", kinds.get(intention.as_str()).copied().unwrap_or("")))),
            _ => None,
        })
        .collect()
}

pub(crate) fn map_image(rec: &Recorder, scene: &Scene, title: &[String]) -> TextureImage {
    let l = rec.ref_len.max(1e-3);
    let mut pts: Vec<(f32, f32)> = rec.samples.iter().map(|s| (s.root()[0], s.root()[2])).collect();
    pts.extend(rec.footfalls.iter().map(|f| (f.position[0], f.position[2])));
    let mut target_paths: BTreeMap<String, Vec<[f32; 3]>> = scene.targets.iter().map(|t| (t.id.clone(), vec![t.position])).collect();
    for s in &rec.samples {
        for (n, p) in &s.live {
            let v = target_paths.entry(n.clone()).or_default();
            if v.last() != Some(p) {
                v.push(*p);
            }
        }
    }
    pts.extend(target_paths.values().flatten().map(|p| (p[0], p[2])));
    let (mut x0, mut x1, mut z0, mut z1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for p in &pts {
        x0 = x0.min(p.0);
        x1 = x1.max(p.0);
        z0 = z0.min(p.1);
        z1 = z1.max(p.1);
    }
    if pts.is_empty() {
        (x0, x1, z0, z1) = (-1.0, 1.0, -1.0, 1.0);
    }
    let (cx, cz) = (0.5 * (x0 + x1), 0.5 * (z0 + z1));
    let half_x = (0.5 * (x1 - x0) + 1.2 * l).max(2.0 * l);
    let half_z = (0.5 * (z1 - z0) + 1.2 * l).max(2.0 * l);
    let (pw, ph_max) = (900i64, 1100i64);
    let scale = ((pw - 40) as f32 / (2.0 * half_x)).min((ph_max - 90) as f32 / (2.0 * half_z));
    let (w, h) = (((2.0 * half_x * scale) as i64 + 40) as u32, ((2.0 * half_z * scale) as i64 + 90) as u32);
    let mut img = canvas(w, h);
    let plot = Plot { x0: 20, y0: 40, w: i64::from(w) - 40, h: i64::from(h) - 90, lo: (cx - half_x, cz - half_z), hi: (cx + half_x, cz + half_z) };
    // A one metre grid.
    let mut gx = (plot.lo.0).floor();
    while gx <= plot.hi.0 {
        plot.line(&mut img, (gx, plot.lo.1), (gx, plot.hi.1), [44, 48, 56, 255]);
        gx += 1.0;
    }
    let mut gz = (plot.lo.1).floor();
    while gz <= plot.hi.1 {
        plot.line(&mut img, (plot.lo.0, gz), (plot.hi.0, gz), [44, 48, 56, 255]);
        gz += 1.0;
    }
    plot.frame(&mut img);
    let end = rec.samples.last().map_or(1.0, |s| s.t);
    for w2 in rec.samples.windows(2) {
        plot.line(&mut img, (w2[0].root()[0], w2[0].root()[2]), (w2[1].root()[0], w2[1].root()[2]), time_color(w2[1].t, end));
    }
    // Heading ticks once a second.
    let mut next = 0.0;
    for s in &rec.samples {
        if s.t >= next {
            next += 1.0;
            let a = heading_deg(&s.frame.root).to_radians();
            let (px, py) = plot.px(s.root()[0], s.root()[2]);
            let (qx, qy) = plot.px(s.root()[0] + 0.5 * l * a.sin(), s.root()[2] + 0.5 * l * a.cos());
            draw_line(&mut img, px, py, qx, qy, FG);
            fill_disc(&mut img, px, py, 2, time_color(s.t, end));
        }
    }
    // Footfalls, a colour per effector.
    let effectors: Vec<String> = {
        let mut e: Vec<String> = rec.footfalls.iter().map(|f| f.effector.clone()).collect();
        e.sort();
        e.dedup();
        e
    };
    for f in &rec.footfalls {
        let idx = effectors.iter().position(|e| *e == f.effector).unwrap_or(0);
        let (x, y) = plot.px(f.position[0], f.position[2]);
        fill_disc(&mut img, x, y, 3, rgba(beat_color(idx)));
    }
    // Targets: first position dim, last bright, the path between.
    for (name, path) in &target_paths {
        let r = scene.targets.iter().find(|t| &t.id == name).map_or(0.2, |t| t.radius.max(0.05));
        let rp = ((r * scale) as i64).max(5);
        for w2 in path.windows(2) {
            plot.line(&mut img, (w2[0][0], w2[0][2]), (w2[1][0], w2[1][2]), AMBER);
        }
        if let (Some(first), Some(last)) = (path.first(), path.last()) {
            let (fx, fy) = plot.px(first[0], first[2]);
            draw_ring(&mut img, fx, fy, rp, [120, 100, 30, 255]);
            let (lx, ly) = plot.px(last[0], last[2]);
            draw_ring(&mut img, lx, ly, rp, AMBER);
            draw_text(&mut img, lx + rp + 3, ly - 3, name, 1, AMBER);
        }
    }
    // Intention starts.
    let mut last_label: Option<(i64, i64)> = None;
    for (t, label) in start_labels(rec) {
        let Some(s) = nearest_sample(rec, t) else { continue };
        let (x, y) = plot.px(s.root()[0], s.root()[2]);
        draw_ring(&mut img, x, y, 5, FG);
        let mut ly = y - 14;
        if let Some((lx, lyy)) = last_label {
            if (lx - x).abs() < 120 && (lyy - ly).abs() < 10 {
                ly = lyy - 10;
            }
        }
        draw_text(&mut img, x + 6, ly, &format!("{label} {t:.1}s"), 1, FG);
        last_label = Some((x, ly));
    }
    for (i, line) in title.iter().enumerate() {
        draw_text(&mut img, 22, 4 + 10 * i as i64, line, 1, FG);
    }
    let mut x = 22;
    let y = i64::from(h) - 40;
    draw_text(&mut img, x, y - 12, "path colour: cool = start, warm = end; ticks = heading each second; rings = intention starts", 1, DIM);
    for (i, e) in effectors.iter().enumerate() {
        fill_rect(&mut img, x, y, x + 8, y + 8, rgba(beat_color(i)));
        draw_text(&mut img, x + 11, y, e, 1, FG);
        x += 24 + i64::from(crate::image::text_width(e, 1));
    }
    draw_text(&mut img, 22, y + 14, "x to the right, z down; heading 0 is +z", 1, DIM);
    img
}

pub(crate) fn trails_image(rec: &Recorder, scene: &Scene, landmarks: &[String]) -> TextureImage {
    let l = rec.ref_len.max(1e-3);
    let (w, h_plan, h_panel) = (900u32, 380u32, 150u32);
    let h = h_plan + 2 * h_panel + 70;
    let mut img = canvas(w, h);
    let end = rec.samples.last().map_or(1.0, |s| s.t).max(1e-3);
    let palette = |i: usize| rgba(beat_color(i + 3));
    // Plan view of the landmark trails.
    let mut pts: Vec<(f32, f32)> = rec.samples.iter().map(|s| (s.root()[0], s.root()[2])).collect();
    for s in &rec.samples {
        pts.extend(s.landmarks.values().map(|p| (p[0], p[2])));
    }
    let (mut x0, mut x1, mut z0, mut z1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for p in &pts {
        (x0, x1, z0, z1) = (x0.min(p.0), x1.max(p.0), z0.min(p.1), z1.max(p.1));
    }
    if pts.is_empty() {
        (x0, x1, z0, z1) = (-1.0, 1.0, -1.0, 1.0);
    }
    let (cx, cz) = (0.5 * (x0 + x1), 0.5 * (z0 + z1));
    let area = (w as f32 - 60.0, h_plan as f32 - 40.0);
    let half = (0.5 * (x1 - x0)).max(0.5 * (z1 - z0) * area.0 / area.1).max(1.5 * l) + 0.6 * l;
    let half_z = half * area.1 / area.0;
    let plan = Plot { x0: 40, y0: 24, w: area.0 as i64, h: area.1 as i64, lo: (cx - half, cz - half_z), hi: (cx + half, cz + half_z) };
    plan.frame(&mut img);
    for w2 in rec.samples.windows(2) {
        plan.line(&mut img, (w2[0].root()[0], w2[0].root()[2]), (w2[1].root()[0], w2[1].root()[2]), [90, 94, 104, 255]);
    }
    let mut legend_x = 40;
    for (li, name) in landmarks.iter().enumerate() {
        let c = palette(li);
        let series: Vec<(f32, [f32; 3])> = rec.samples.iter().filter_map(|s| s.landmarks.get(name).map(|p| (s.t, *p))).collect();
        for w2 in series.windows(2) {
            plan.line(&mut img, (w2[0].1[0], w2[0].1[2]), (w2[1].1[0], w2[1].1[2]), c);
        }
        let mut next = 0.0;
        for (t, p) in &series {
            if *t >= next {
                next += 1.0;
                let (x, y) = plan.px(p[0], p[2]);
                fill_disc(&mut img, x, y, 2, c);
                draw_text(&mut img, x + 3, y - 3, &format!("{}", t.round() as i64), 1, c);
            }
        }
        fill_rect(&mut img, legend_x, 6, legend_x + 8, 14, c);
        draw_text(&mut img, legend_x + 11, 6, name, 1, FG);
        legend_x += 30 + i64::from(crate::image::text_width(name, 1));
    }
    draw_text(&mut img, 40 + legend_x - 40 + 10, 6, "plan view (x right, z down), grey = root, numbers = seconds", 1, DIM);
    // Height of the landmarks above the ground, and root speed, against time.
    let events = start_labels(rec);
    let time_panel = |img: &mut TextureImage, y0: i64, hi: f32, title: &str| -> Plot {
        let p = Plot { x0: 40, y0, w: i64::from(w) - 60, h: i64::from(h_panel) - 24, lo: (0.0, hi), hi: (end, 0.0) };
        p.frame(img);
        draw_text(img, 40, y0 - 12, title, 1, FG);
        let mut s = 0.0;
        while s <= end {
            let (x, _) = p.px(s, 0.0);
            draw_line(img, x, y0 + p.h - 3, x, y0 + p.h, DIM);
            if (s as i64) % 2 == 0 {
                draw_text(img, x - 4, y0 + p.h + 3, &format!("{}", s as i64), 1, DIM);
            }
            s += 1.0;
        }
        for (t, label) in &events {
            let (x, _) = p.px(*t, 0.0);
            draw_line(img, x, y0, x, y0 + p.h, [70, 90, 70, 255]);
            draw_text(img, x + 2, y0 + 2, label, 1, [130, 190, 130, 255]);
        }
        p
    };
    let height_hi = rec.samples.iter().flat_map(|s| s.landmarks.values().map(|p| p[1] - scene.height(p[0], p[2]))).fold(0.2 * l, f32::max) * 1.1;
    let hp = time_panel(&mut img, i64::from(h_plan) + 30, height_hi, "landmark height above the ground (m)");
    for (li, name) in landmarks.iter().enumerate() {
        let series: Vec<(f32, f32)> = rec.samples.iter().filter_map(|s| s.landmarks.get(name).map(|p| (s.t, p[1] - scene.height(p[0], p[2])))).collect();
        for w2 in series.windows(2) {
            hp.line(&mut img, w2[0], w2[1], palette(li));
        }
    }
    let speeds = rec.speeds();
    let speed_hi = speeds.iter().map(|s| s.1).fold(0.5 * l, f32::max) * 1.1;
    let sp = time_panel(&mut img, i64::from(h_plan + h_panel) + 54, speed_hi, "root horizontal speed (m/s); dots = footfalls");
    for w2 in speeds.windows(2) {
        sp.line(&mut img, w2[0], w2[1], rgba(COOL));
    }
    let effectors: Vec<String> = {
        let mut e: Vec<String> = rec.footfalls.iter().map(|f| f.effector.clone()).collect();
        e.sort();
        e.dedup();
        e
    };
    for f in &rec.footfalls {
        let k = effectors.iter().position(|e| *e == f.effector).unwrap_or(0) as i64;
        let (x, _) = sp.px(f.t, 0.0);
        fill_disc(&mut img, x, sp.y0 + sp.h - 4 - 5 * k, 2, rgba(beat_color(k as usize)));
    }
    img
}

// ------------------------------------------------------------------ everything

fn animation_frames(rec: &Recorder, fps: u32) -> Vec<&Sample> {
    let step = (30.0 / fps.max(1) as f32).round().max(1.0) as usize;
    let all: Vec<&Sample> = rec.samples.iter().step_by(step).collect();
    let skip = all.len().div_ceil(MAX_ANIMATION).max(1);
    all.into_iter().step_by(skip).collect()
}

/// Draw and write what `o` asks for into `out_dir`; returns the file rows. The GPU is needed for
/// the sheet, the APNG and the sequence only.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_run(
    session: &mut Session,
    prep: &Prepared,
    scene: &Scene,
    rec: &Recorder,
    o: &DrawOpts,
    out_dir: &Path,
    command: &str,
    compile_key: &str,
) -> Result<Vec<Value>> {
    if rec.samples.is_empty() {
        return Err(OntogenError::new("perform.trace", "the run produced no frames to draw").hint("give a positive `duration`"));
    }
    let mut files = Vec::new();
    let mut manifest = Vec::new();
    let mut write = |name: &str, img: &TextureImage, times: &[f32], files: &mut Vec<Value>| -> Result<()> {
        let path = out_dir.join(name);
        let hash = save_image(img, &path)?;
        let id = evidence_id(command, &json!({ "file": name, "times": times }), compile_key, name);
        manifest.push(manifest_entry(
            &id,
            &path.display().to_string(),
            &hash,
            Value::Null,
            times,
            "beauty",
            &[],
            json!({ "width": img.width, "height": img.height }),
        ));
        files.push(json!({ "path": path.display().to_string(), "kind": "png", "id": id, "width": img.width, "height": img.height }));
        Ok(())
    };
    if o.map {
        write("map.png", &map_image(rec, scene, &o.title), &[], &mut files)?;
    }
    if o.trails {
        write("trails.png", &trails_image(rec, scene, &o.landmarks), &[], &mut files)?;
    }
    if o.sheet || o.apng.is_some() || o.sequence.is_some() {
        session.renderer()?;
        let stage = prepare_stage(session, prep, scene, rec, o)?;
        if o.sheet {
            let (img, times) = sheet_image(session, prep, scene, &stage, rec, o)?;
            write("sheet.png", &img, &times, &mut files)?;
        }
        if o.apng.is_some() || o.sequence.is_some() {
            let fps = o.apng.as_ref().map_or(15, |a| a.1);
            let mut frames = Vec::new();
            for (i, s) in animation_frames(rec, fps).into_iter().enumerate() {
                let img = draw_sample(session, prep, scene, &stage, &o.view, s, o.size)?;
                if let Some(dir) = &o.sequence {
                    let path = Path::new(dir).join(format!("frame_{i:05}.png"));
                    save_image(&img, &path)?;
                }
                if o.apng.is_some() {
                    frames.push(img);
                }
            }
            if let Some((path, fps)) = &o.apng {
                let bytes = encode_apng(&frames, *fps)?;
                write_atomic(Path::new(path), &bytes)?;
                files.push(json!({ "path": path, "kind": "apng", "frames": frames.len(), "fps": fps }));
            }
            if let Some(dir) = &o.sequence {
                files.push(json!({ "path": dir, "kind": "png-sequence", "frames": frames.len().max(animation_frames(rec, fps).len()) }));
            }
        }
    }
    merge_evidence(out_dir, &manifest)?;
    Ok(files)
}

/// The view named by `name` (`follow:three-quarter`, `side`, ...).
pub(crate) fn view_of(name: &str) -> Result<ViewSpec> {
    let mut views = super::motion_render::parse_views(&[name.to_string()])?;
    views.pop().ok_or_else(|| OntogenError::new("observe.view", "no view").subject("view"))
}
