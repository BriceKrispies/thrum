//! `motion.sheet` and `motion.onion`: a grid of times by views, and ghosts in one fixed camera
//! (docs/motion-api.md section 6.2, docs/observatory.md sections 6.1 and 6.3).

use super::motion_frame_cmds::{
    call_params, deforming, load, look_of, need_output, out_dir_of, parse_overlays, parse_pass, views_of, wants_images, Deforming, Loaded, Stage,
};
use super::motion_render::{
    beat_color, composite_over, evidence_id, fit_tile, manifest_entry, max_landmark_move, merge_evidence, render_base, render_frame, rms_rotation_deg,
    save_image, Fit, Grid, LegendItem, Look, Shot, ViewSpec, AMBER, COOL, WARM,
};
use super::motion_support::{header, tidy, TimeCtx};
use super::pose_support::DeformDraw;
use super::{def, opt, with_call_art, CommandSpec, Params, Ty};
use crate::image::{draw_text, fill, fill_rect, text_width};
use crate::session::Session;
use serde_json::{json, Value};
use std::path::PathBuf;
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_perform::{sample, Frame};
use thrum_gen_render::{Background, RenderPassKind};

const SHEET_TILE_CEILING: u32 = 256;

fn select_text(l: &Loaded) -> String {
    let s = &l.compiled.select;
    let mut text = match &s.layers {
        thrum_gen_perform::LayerSelect::All {} => "all".to_string(),
        thrum_gen_perform::LayerSelect::Only { ids } => format!("only:{}", ids.join(",")),
        thrum_gen_perform::LayerSelect::Without { ids } => format!("without:{}", ids.join(",")),
        thrum_gen_perform::LayerSelect::Levels { levels } => format!("levels:{}", levels.len()),
    };
    for (name, on) in [("dynamics", s.dynamics), ("constraints", s.constraints), ("style", s.style)] {
        if !on {
            text.push_str(&format!(";{name}=off"));
        }
    }
    text
}

fn short_revision(l: &Loaded) -> String {
    l.sel.head.as_str().chars().take(12).collect()
}

// ------------------------------------------------------------------ motion.sheet

fn motion_sheet(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        need_output(p)?;
        let draw = wants_images(p);
        if draw {
            s.renderer()?;
        }
        let l = load(s, p, draw)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let perf = &l.sel.perf;
        let (from, to) = ctx.interval(p)?;
        let times_spec = match (p.json("times"), p.f64("step")) {
            (Some(v), None) => v.clone(),
            (None, Some(step)) => json!({ "kind": "step", "seconds": step }),
            (Some(_), Some(_)) => return Err(OntogenError::new("command.invalid_param", "`times` and `step` exclude each other").subjects(["times", "step"])),
            (None, None) => json!("uniform:12"),
        };
        let times = ctx.time_set(&times_spec, from, to)?;
        let views = views_of(p, perf, "side,three-quarter,top", "side,three-quarter,top")?;
        let passes: Vec<(String, RenderPassKind)> = p
            .list("pass")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec!["beauty".to_string()])
            .into_iter()
            .map(|n| parse_pass(&n).map(|k| (n, k)))
            .collect::<Result<_>>()?;
        let over = parse_overlays(&p.list("overlays").unwrap_or_default())?;
        let fit = Fit::parse(p.str("fit").unwrap_or("performance"))?;
        let down = p.str("layout") == Some("times_down");
        let groups: Vec<(&ViewSpec, &(String, RenderPassKind))> = views.iter().flat_map(|v| passes.iter().map(move |ps| (v, ps))).collect();
        let (n, g) = (times.len(), groups.len());
        let wrap = p.ranged("columns", 1, 64)?.map_or(12.min(n), |c| (c as usize).min(n)).max(1);
        let (columns, rows, wraps) = if down { (g, n, 1) } else { (wrap, g * n.div_ceil(wrap), n.div_ceil(wrap)) };
        let infos: Vec<Value> = times.iter().map(|t| ctx.info(*t)).collect();
        let title = vec![
            format!(
                "{} {} | select {} | pass {} | camera {} fit {}",
                perf.name,
                short_revision(&l),
                select_text(&l),
                passes.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(","),
                views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(","),
                fit.name()
            ),
            perf.intent.brief.chars().take(160).collect::<String>(),
        ];
        let mut legend: Vec<LegendItem> =
            perf.timing.beats.iter().enumerate().map(|(i, b)| LegendItem::Swatch(beat_color(i), format!("beat {}", b.id))).collect();
        legend.push(LegendItem::Marker("pose key".to_string()));
        if !perf.scene.targets.is_empty() {
            legend.push(LegendItem::Swatch([AMBER[0], AMBER[1], AMBER[2]], "target".to_string()));
        }
        let group_name = |gi: usize| -> String {
            let (v, ps) = groups[gi];
            if passes.len() > 1 {
                format!("{}\n{}", v.name, ps.0)
            } else {
                v.name.clone()
            }
        };
        let make_grid = |tile: u32| -> Grid {
            let mut row_heads = Vec::new();
            let mut col_heads = Vec::new();
            if down {
                col_heads = (0..g).map(|gi| group_name(gi).replace('\n', " ")).collect();
            } else {
                for gi in 0..g {
                    for w in 0..wraps {
                        row_heads.push(if w == 0 { group_name(gi) } else { String::new() });
                    }
                }
            }
            Grid {
                tile,
                columns: columns as u32,
                rows: rows as u32,
                row_heads,
                col_heads,
                title: title.clone(),
                legend: if p.bool_or("legend", true) { legend.clone() } else { Vec::new() },
            }
        };
        let max_px = p.ranged("max_px", 256, 8192)?.unwrap_or(2048) as u32;
        let tile = match p.ranged("size", 64, 2048)? {
            Some(size) => {
                let (w, h) = make_grid(size as u32).size();
                if w.max(h) > max_px {
                    let best = fit_tile(size as u32, max_px, &make_grid);
                    return Err(OntogenError::new(
                        "render.sheet_too_large",
                        format!("{} tiles of {size} px in {columns} columns make a {w}x{h} sheet, over {max_px} px on the long side", n * g),
                    )
                    .subject("size")
                    .hint(match best {
                        Some(t) => format!("use `size` {t} or less, more `columns`, fewer times or views, or raise `max_px`"),
                        None => "use fewer times or views, more `columns`, or raise `max_px`".to_string(),
                    }));
                }
                size as u32
            }
            None => fit_tile(SHEET_TILE_CEILING, max_px, &make_grid).ok_or_else(|| {
                OntogenError::new("render.sheet_too_large", format!("{} tiles do not fit {max_px} px even at 64 px", n * g))
                    .subject("max_px")
                    .hint("use fewer times or views, more `columns`, or raise `max_px`")
            })?,
        };
        let grid = make_grid(tile);
        let mut result = header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), true);
        result.insert("times".into(), json!(infos));
        result.insert("views".into(), json!(views.iter().map(|v| &v.name).collect::<Vec<_>>()));
        result.insert("passes".into(), json!(passes.iter().map(|x| &x.0).collect::<Vec<_>>()));
        result.insert("tile".into(), json!(tile));
        result.insert("columns".into(), json!(columns));
        result.insert("rows".into(), json!(rows));
        result.insert("camera".into(), json!({ "fit": fit.name(), "heading": p.str("heading").unwrap_or("creature") }));
        result.insert("title".into(), json!(title));
        result.insert("legend".into(), json!(grid.legend.iter().map(LegendItem::text).collect::<Vec<_>>()));
        let mut manifest = Vec::new();
        if draw {
            let deform = deforming(s, p, &l)?;
            let stage = Stage::new(s, p, &l, &ctx, fit, (from, to), &times, true)?;
            let frames: Vec<Frame> = times.iter().map(|t| sample(&l.compiled.compiled, *t)).collect();
            let labels = p.bool_or("labels", true);
            let mut cells: Vec<Option<TextureImage>> = vec![None; rows * columns];
            for (gi, (view, (pass_name, pass))) in groups.iter().enumerate() {
                let look = look_of(p, *pass, &over)?;
                let _ = pass_name;
                for (ti, t) in times.iter().enumerate() {
                    let img = stage.tile(s, p, deform.as_ref(), *t, &frames[ti], view, &look, &over, tile, labels)?;
                    let (row, col) = if down { (ti, gi) } else { (gi * wraps + ti / wrap, ti % wrap) };
                    cells[row * columns + col] = Some(img);
                }
            }
            let sheet = grid.compose(&cells);
            let path = match p.str("out") {
                Some(o) => PathBuf::from(o),
                None => out_dir_of(p).unwrap_or_default().join("motion-sheet.png"),
            };
            let hash = save_image(&sheet, &path)?;
            let pass_label = passes.iter().map(|x| x.0.clone()).collect::<Vec<_>>().join(",");
            let id = evidence_id(
                "motion.sheet",
                &json!({ "times": times, "views": views.iter().map(|v| &v.name).collect::<Vec<_>>(), "tile": tile, "fit": fit.name(), "layout": p.str("layout"), "overlays": over.names }),
                &l.compiled.key,
                &pass_label,
            );
            manifest.push(manifest_entry(
                &id,
                &path.display().to_string(),
                &hash,
                json!({ "views": views.iter().map(|v| &v.name).collect::<Vec<_>>(), "fit": fit.name(), "heading": p.str("heading").unwrap_or("creature") }),
                &times,
                &pass_label,
                &over.names,
                json!({ "tile_px": tile, "width": sheet.width, "height": sheet.height, "tiles": n * g }),
            ));
            result.insert("out".into(), json!(path.display().to_string()));
            result.insert("png_hash".into(), json!(hash));
            result.insert("width".into(), json!(sheet.width));
            result.insert("height".into(), json!(sheet.height));
            if let Some(d) = out_dir_of(p) {
                merge_evidence(&d, &manifest)?;
            }
        }
        result.insert("images".into(), json!(manifest));
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ motion.onion

/// The part ids a `parts` list selects: part ids, anatomy node ids as their prefix, or `@group`s.
fn part_filter(l: &Loaded, names: &[String]) -> Result<Vec<String>> {
    let ids = &l.prep.art.geometry.mesh.part_ids;
    let art = &l.prep.articulation;
    let mut wanted: Vec<String> = Vec::new();
    for n in names {
        if let Some(group) = n.strip_prefix('@') {
            let members = art.group(group);
            if members.is_empty() {
                return Err(OntogenError::new("observe.unknown_part", format!("unknown group `{n}`"))
                    .subject(n.as_str())
                    .hint(format!("groups: {}", art.groups.keys().cloned().collect::<Vec<_>>().join(", "))));
            }
            for m in members {
                wanted.push(m.clone());
                if let Some(c) = art.control(m) {
                    wanted.extend(c.bones.iter().cloned());
                }
            }
        } else {
            wanted.push(n.clone());
        }
    }
    let matches = |id: &str, w: &str| {
        id == w || id.starts_with(&format!("{w}/")) || id.contains(&format!("/{w}/")) || id.ends_with(&format!("/{w}")) || id.starts_with(&format!("{w}."))
    };
    let found: Vec<String> = ids.iter().filter(|id| wanted.iter().any(|w| matches(id, w))).cloned().collect();
    if found.is_empty() {
        return Err(OntogenError::new("observe.unknown_part", format!("`{}` selects no part of this creature", names.join(", ")))
            .subjects(names.to_vec())
            .hint(format!(
                "parts: {}; groups: {}",
                ids.iter().take(24).cloned().collect::<Vec<_>>().join(", "),
                art.groups.keys().cloned().collect::<Vec<_>>().join(", ")
            )));
    }
    Ok(found)
}

fn onion_times(p: &Params, ctx: &TimeCtx) -> Result<(f32, Vec<f32>, Vec<f32>)> {
    let given = [p.has("times"), p.has("at"), p.has("between")].iter().filter(|b| **b).count();
    if given != 1 {
        return Err(OntogenError::new("command.invalid_param", "give exactly one of `times`, `at` and `between`").subjects(["times", "at", "between"]));
    }
    let mut dropped = Vec::new();
    let mut keep = |t: f32, out: &mut Vec<f32>| {
        if t >= -1e-4 && t <= ctx.duration() + 1e-4 {
            out.push(t.clamp(0.0, ctx.duration()));
        } else {
            dropped.push(t);
        }
    };
    let mut times = Vec::new();
    let centre;
    if let Some(list) = p.list("times") {
        let ts: Vec<f32> = list.iter().map(|x| ctx.parse(x).and_then(|e| ctx.seconds(&e))).collect::<Result<_>>()?;
        centre = ts.last().copied().unwrap_or(0.0);
        for t in ts {
            keep(t, &mut times);
        }
    } else if let Some(at) = p.str("at") {
        centre = ctx.at(at)?;
        let (before, after) = (p.u64("before").unwrap_or(2) as i64, p.u64("after").unwrap_or(2) as i64);
        let step = p.f64("interval").unwrap_or(0.1) as f32;
        if step <= 0.0 || step.is_nan() {
            return Err(OntogenError::new("command.invalid_param", "`interval` must be positive").subject("interval"));
        }
        for k in -before..=after {
            keep(centre + step * k as f32, &mut times);
        }
    } else {
        let pair = p.list("between").unwrap_or_default();
        if pair.len() != 2 {
            return Err(OntogenError::new("command.invalid_param", "`between` needs two time points")
                .subject("between")
                .hint("[\"key:blk/squat\", \"key:blk/takeoff\"]"));
        }
        let (a, b) = (ctx.at(&pair[0])?, ctx.at(&pair[1])?);
        let count = p.u64("count").unwrap_or(5).max(2) as usize;
        centre = b;
        for i in 0..count {
            keep(a + (b - a) * i as f32 / (count - 1) as f32, &mut times);
        }
    }
    times.sort_by(f32::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
    if times.is_empty() {
        return Err(OntogenError::new("observe.time_range", "no ghost time lies inside the performance")
            .subject("times")
            .hint(format!("the performance lasts {} s", ctx.duration())));
    }
    // The centre is the listed time nearest the one asked for.
    let centre = times.iter().copied().min_by(|a, b| (a - centre).abs().total_cmp(&(b - centre).abs())).unwrap_or(centre);
    Ok((centre, times, dropped))
}

#[allow(clippy::too_many_arguments)]
fn ghost_image(
    s: &mut Session,
    p: &Params,
    stage: &Stage,
    deform: Option<&Deforming>,
    frame: &Frame,
    view: &ViewSpec,
    look: &Look,
    size: u32,
) -> Result<(TextureImage, Shot)> {
    let shot = stage.shot(view, frame, size);
    let state = super::motion_render::control_state(&stage.l.compiled.compiled, frame);
    let guard = match deform {
        Some(d) => Some(super::deform_cmds::lock(&d.deformer)?),
        None => None,
    };
    let draw = guard.as_ref().zip(deform).map(|(g, d)| DeformDraw::runtime(g, &d.hash, &state));
    let img = render_frame(s, &stage.l.prep, &stage.l.compiled.compiled, stage.scene.as_ref(), frame, &state, look, &shot, draw.as_ref())?;
    let _ = p;
    Ok((img, shot))
}

fn motion_onion(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        need_output(p)?;
        let draw = wants_images(p);
        if draw {
            s.renderer()?;
        }
        let l = load(s, p, draw)?;
        let ctx = TimeCtx::new(&l.sel.perf, Some(&l.compiled.compiled))?;
        let perf = &l.sel.perf;
        let (centre, times, dropped) = onion_times(p, &ctx)?;
        let views = views_of(p, perf, "shot", "three-quarter")?;
        if let Some(v) = views.iter().find(|v| v.kind.is_follow()) {
            return Err(OntogenError::new("observe.camera_follow", format!("`{}` follows the root, which an onion skin cannot show", v.name))
                .subject(v.name.as_str())
                .hint("use a fixed view: front, side, rear, three-quarter, rear-three-quarter, top, shot"));
        }
        let pass_name = p.str("pass").unwrap_or("beauty");
        let pass = match pass_name {
            "beauty" | "silhouette" | "skeleton" => parse_pass(pass_name)?,
            other => {
                return Err(OntogenError::new("command.invalid_param", format!("pass `{other}` is not drawn as an onion skin"))
                    .subject("pass")
                    .hint("passes: beauty, silhouette, skeleton"))
            }
        };
        let parts = p.list("parts").unwrap_or_default();
        let filter = if parts.is_empty() { Vec::new() } else { part_filter(&l, &parts)? };
        let over = parse_overlays(&p.list("overlays").unwrap_or_default())?;
        let fit = Fit::parse(p.str("fit").unwrap_or("interval"))?;
        let interval = (times[0], *times.last().unwrap_or(&times[0]));
        let frames: Vec<Frame> = times.iter().map(|t| sample(&l.compiled.compiled, *t)).collect();
        let ci = times.iter().position(|t| *t == centre).unwrap_or(0);
        let before: Vec<usize> = (0..ci).collect();
        let after: Vec<usize> = (ci + 1..times.len()).collect();
        let alpha_of = |side: &[usize], idx: usize, nearest_first: bool| {
            let n = side.len() as f32;
            let k = if nearest_first { side.iter().rev().position(|i| *i == idx) } else { side.iter().position(|i| *i == idx) }.unwrap_or(0) as f32 + 1.0;
            0.55 * (n - k + 1.0) / n
        };
        let rows: Vec<Value> = (0..times.len())
            .map(|i| {
                if i == ci {
                    json!({ "t": times[i], "rel": 0.0, "tint": null, "alpha": 1.0 })
                } else if i < ci {
                    json!({ "t": times[i], "rel": times[i] - centre, "tint": "cool", "alpha": alpha_of(&before, i, true) })
                } else {
                    json!({ "t": times[i], "rel": times[i] - centre, "tint": "warm", "alpha": alpha_of(&after, i, false) })
                }
            })
            .collect();
        let mut pose_distance = Vec::new();
        for w in 0..times.len().saturating_sub(1) {
            let (a, b) = (&frames[w], &frames[w + 1]);
            let (max_control, max_l) = max_landmark_move(&l.prep, &a.pose, &b.pose);
            pose_distance
                .push(json!({ "t": times[w], "to": times[w + 1], "rms_deg": rms_rotation_deg(&a.pose, &b.pose), "max_control": max_control, "max_L": max_l }));
        }
        let mut result = header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), true);
        result.insert("at".into(), json!(centre));
        result.insert("times".into(), json!(rows));
        result.insert("dropped".into(), json!(dropped));
        result.insert("parts".into(), json!(parts));
        result.insert("pass".into(), json!(pass_name));
        result.insert("measure".into(), json!({ "pose_distance": pose_distance }));
        let legend = format!("cool = earlier, warm = later, solid = t={centre:.3}s");
        result.insert("legend".into(), json!(legend));
        let mut manifest = Vec::new();
        if draw {
            let deform = deforming(s, p, &l)?;
            let stage = Stage::new(s, p, &l, &ctx, fit, interval, &times, true)?;
            let size = p.ranged("size", 64, 2048)?.unwrap_or(768) as u32;
            let dir = out_dir_of(p);
            if views.len() > 1 && !p.has("out_dir") {
                return Err(OntogenError::new("command.missing_param", "several views need `out_dir`")
                    .subject("out_dir")
                    .hint("pass `out_dir`, or one view with `out`"));
            }
            let mut ghost_look = look_of(p, pass, &over)?;
            ghost_look.background = Background::Transparent;
            ghost_look.overlays.ground = false;
            let mut base_look = look_of(p, pass, &over)?;
            base_look.overlays.contacts = false;
            let mut files = Vec::new();
            for view in &views {
                let shot = stage.shot(view, &frames[ci], size);
                let mut canvas = if pass == RenderPassKind::Silhouette {
                    let mut c = TextureImage::new(size, size);
                    fill(&mut c, [255, 255, 255, 255]);
                    c
                } else {
                    render_base(s, &l.prep, stage.scene.as_ref(), &base_look, &shot)?
                };
                let mut order: Vec<usize> = (0..times.len()).filter(|i| *i != ci).collect();
                order.sort_by(|a, b| (times[*b] - centre).abs().total_cmp(&(times[*a] - centre).abs()));
                for i in order {
                    let mut look = ghost_look.clone();
                    look.part_filter = filter.clone();
                    let (img, _) = ghost_image(s, p, &stage, deform.as_ref(), &frames[i], view, &look, size)?;
                    let side = if i < ci { &before } else { &after };
                    let alpha = alpha_of(side, i, i < ci);
                    let tint = if i < ci { COOL } else { WARM };
                    let mix = if pass == RenderPassKind::Silhouette { 1.0 } else { 0.45 };
                    composite_over(&mut canvas, &img, alpha, Some((tint, mix)));
                }
                let (img, _) = ghost_image(s, p, &stage, deform.as_ref(), &frames[ci], view, &ghost_look, size)?;
                composite_over(&mut canvas, &img, 1.0, None);
                if p.bool_or("labels", true) {
                    // Only the solid frame is labelled (by the legend and head strips); the ghosts' times
                    // are listed in a strip, cool to warm, so labels never stack on each other.
                    let ghosts: Vec<String> = (0..times.len()).filter(|i| *i != ci).map(|i| format!("{:+.2}", times[i] - centre)).collect();
                    let line = format!("ghost dt (s): {}", ghosts.join(" "));
                    let lw = i64::from(text_width(&line, 1));
                    fill_rect(&mut canvas, 0, i64::from(size) - 23, lw + 8, i64::from(size) - 12, [18, 20, 24, 215]);
                    draw_text(&mut canvas, 4, i64::from(size) - 21, &line, 1, [200, 205, 235, 255]);
                    let w = i64::from(text_width(&legend, 1));
                    fill_rect(&mut canvas, 0, i64::from(size) - 12, w + 8, i64::from(size), [18, 20, 24, 215]);
                    draw_text(&mut canvas, 4, i64::from(size) - 10, &legend, 1, [235, 235, 235, 255]);
                    let head = format!("{} {} {}", perf.name, pass_name, view.name);
                    let hw = i64::from(text_width(&head, 1));
                    fill_rect(&mut canvas, 0, 0, hw + 8, 12, [18, 20, 24, 215]);
                    draw_text(&mut canvas, 4, 2, &head, 1, [235, 235, 235, 255]);
                }
                let path = match (p.str("out"), views.len()) {
                    (Some(o), 1) => PathBuf::from(o),
                    _ => dir.clone().unwrap_or_default().join(if views.len() == 1 {
                        "motion-onion.png".to_string()
                    } else {
                        format!("motion-onion-{}.png", view.name)
                    }),
                };
                let hash = save_image(&canvas, &path)?;
                let id = evidence_id(
                    "motion.onion",
                    &json!({ "times": times, "centre": centre, "view": view.name, "size": size, "fit": fit.name(), "parts": parts }),
                    &l.compiled.key,
                    pass_name,
                );
                let rms_max = pose_distance.iter().filter_map(|d| d["rms_deg"].as_f64()).fold(0.0, f64::max);
                manifest.push(manifest_entry(
                    &id,
                    &path.display().to_string(),
                    &hash,
                    json!({ "view": view.name, "fit": fit.name(), "heading": p.str("heading").unwrap_or("creature") }),
                    &times,
                    pass_name,
                    &over.names,
                    json!({ "rms_deg_max": rms_max, "ghosts": times.len() - 1 }),
                ));
                files.push(json!({ "path": path.display().to_string(), "kind": "png", "hash": hash }));
            }
            result.insert("files".into(), json!(files));
            if let Some(d) = &dir {
                merge_evidence(d, &manifest)?;
            }
        }
        result.insert("images".into(), json!(manifest));
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut sheet = call_params("0");
    sheet.retain(|p| p.name != "size");
    sheet.extend([
        opt("size", Ty::U64, "Tile edge in pixels, 64..2048. Default: the largest multiple of 8 up to 256 for which the sheet fits `max_px`; a size that does not fit is `render.sheet_too_large`."),
        opt("times", Ty::Json, "A time set: `uniform:12` (default), `every:0.1`, `every:3@24`, `step:0.2`, `keys`, `keys:key,anticipation`, `beats:start`, a list `0,key:blk/takeoff,beat:land`, or an object tagged by `kind` (at most 64 times)."),
        opt("step", Ty::F64, "Seconds between times; shorthand for `times: step:<s>`."),
        opt("from", Ty::Str, "Start of the interval; default 0."),
        opt("to", Ty::Str, "End of the interval; default the end."),
        opt("beat", Ty::Str, "A beat id: shorthand for `from = beat:<id>`, `to = beat:<id>:end`."),
        opt("views", Ty::List, "Views: front, side, rear, three-quarter, rear-three-quarter, top; `shot` (the performance's camera); `follow:<view>` (travels with the creature and turns with its heading) or `follow_world:<view>` (travels, keeps the world orientation); or a camera object, given as an object or a JSON string: either the shot camera's fields `{\"yaw_deg\": 35, \"pitch_deg\": 10, \"distance_heights\": 3.2}` (turned by the creature's heading and backed off until the framed bounds fit) or a renderer camera such as `{\"orbit\": {...}}`. Default `side,three-quarter,top`."),
        def("fit", Ty::Enum(&["performance", "interval", "instant"]), "performance", "Which bounds every tile is fitted to: one fixed camera over the whole performance (a travelling creature crosses the tiles), over the interval, or re-fitted per tile."),
        opt("pass", Ty::List, "Render passes, one row group per pass: beauty (default), silhouette, skeleton, ..."),
        opt("columns", Ty::U64, "Tiles per row; default all times, wrapped at 12."),
        def("layout", Ty::Enum(&["times_across", "times_down"]), "times_across", "Times across (a row per view) or down (a column per view)."),
    ]);
    let mut onion = call_params("768");
    onion.extend([
        opt("times", Ty::List, "Explicit time points."),
        opt("at", Ty::Str, "Centre time; with `before`, `after` and `interval`."),
        def("before", Ty::U64, "2", "Ghosts before `at`."),
        def("after", Ty::U64, "2", "Ghosts after `at`."),
        def("interval", Ty::F64, "0.1", "Seconds between ghosts."),
        opt("between", Ty::List, "Two time points, e.g. `key:blk/squat,key:blk/takeoff`; with `count`; the second is the solid frame."),
        def("count", Ty::U64, "5", "Times between, both ends included."),
        opt("parts", Ty::List, "Part ids, anatomy node ids or `@group`s: only the visible part of those parts is ghosted; the current frame is whole."),
        def("pass", Ty::Enum(&["beauty", "silhouette", "skeleton"]), "beauty", "Pass of every ghost."),
        opt("views", Ty::List, "Views: fixed ones only. Default `shot` when the intent has a camera, else `three-quarter`."),
        def("fit", Ty::Enum(&["performance", "interval", "instant"]), "interval", "Which bounds the camera is fitted to; `interval` fits the ghost times."),
    ]);
    vec![
        CommandSpec::new(
            "motion.sheet",
            "The still-image form of scrubbing: a grid of times by views (and passes), each tile the creature at its time with its time, beat and pose-key labels inside the tile; one fixed camera over the performance unless asked otherwise.",
            sheet,
            "`{...header}`, `times` [{t, frame, beat, beat_at, key}] (exactly the labels drawn), `views`, `passes`, `tile`, `columns`, `rows`, `camera`, `title`, `legend`, `images`, `out`, `png_hash`, `width`, `height`.",
            motion_sheet,
        )
        .gpu(),
        CommandSpec::new(
            "motion.onion",
            "Ghosts of the creature at several times in one fixed camera: earlier cool, later warm, the solid frame on top; optionally only some parts.",
            onion,
            "`{...header}`, `at`, `times` [{t, rel, tint, alpha}], `dropped`, `parts`, `pass`, `measure` {pose_distance}, `legend`, `images`, `files`.",
            motion_onion,
        )
        .gpu()
        .needs_one_of(&[&["times", "at", "between"]]),
    ]
}
