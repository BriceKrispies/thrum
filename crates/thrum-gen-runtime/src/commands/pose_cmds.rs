//! `articulation.*` and `pose.*`: the creature's control model, and single postures with no time
//! (docs/motion-api.md, sections 3 and 4). The articulation and `pose.solve` need no GPU;
//! `pose.render` and `pose.sheet` draw.

use super::deform_cmds;
use super::handlers::{creature_param, summary};
use super::pose_support::{
    analysis_options, camera_json, frame_bounds, limit_mode, load, manifest_image, nearest, numbers, parse_goals, pose_input_params, prepare, prepare_doc,
    render_posed, report_landmarks, resolve_pose, solution_json, solve, solve_params, tidy, DeformDraw, PoseSpec, Prepared, IDENTITY,
};
use super::render_cmds::{preset_for, render_options, render_params, save_png, views_of, PASSES};
use super::{art_param, def, opt, req, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::image::{contact_sheet, draw_text, fill_rect, sheet_size, Tile};
use crate::session::{write_atomic, Session};
use crate::synth::SynthOptions;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_rig::{diff_articulation, match_channels, match_controls, Articulation, Component, Control, ControlKind, UNBOUNDED};

/// Most controls `articulation.show --detail controls` lists unless `limit` says otherwise.
const DEFAULT_CONTROL_LIMIT: u64 = 40;
/// Most poses `pose.sheet --set extremes` generates (besides the neutral reference).
const MAX_EXTREMES: usize = 64;
/// Largest tile of an automatically sized sheet, in pixels.
const DEFAULT_TILE: u32 = 256;
const MIN_TILE: u32 = 64;

fn tick_param() -> ParamSpec {
    opt("tick", Ty::U64, "Developmental tick to read: earlier than now rewinds, later advances (in memory only).")
}

// ------------------------------------------------------------------ articulation.*

/// A number of a component range; an unbounded end is `null`.
fn bound(v: f32) -> Value {
    if v.abs() >= UNBOUNDED * 0.5 {
        Value::Null
    } else {
        json!(v)
    }
}

fn component_json(k: &Component) -> Value {
    json!({ "name": k.name, "unit": k.unit, "neutral": k.neutral, "min": bound(k.min), "max": bound(k.max), "mirror_sign": k.mirror_sign })
}

fn control_json(c: &Control) -> Value {
    json!({ "id": c.id, "kind": c.kind.name(), "node": c.node, "side": c.side, "mirror": c.mirror,
        "components": c.components.iter().map(component_json).collect::<Vec<_>>() })
}

/// The controls a `select` list names (`None` when absent) and the selectors that matched nothing.
fn selected_controls(art: &Articulation, select: Option<Vec<String>>) -> (Option<BTreeSet<String>>, Vec<String>) {
    let Some(select) = select else {
        return (None, Vec::new());
    };
    let (mut ids, mut unmatched) = (BTreeSet::new(), Vec::new());
    for sel in select {
        let hit = match_controls(art, &sel);
        if hit.is_empty() {
            unmatched.push(sel);
        }
        ids.extend(hit);
    }
    (Some(ids), unmatched)
}

fn articulation_show(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let prep = prepare(s, p.need("creature")?, p.u64("tick"), analysis_options())?;
        show_json(&prep, p).map(tidy)
    })
}

fn show_json(prep: &Prepared, p: &Params) -> Result<Value> {
    let art: &Articulation = &prep.articulation;
    let detail = p.str("detail").unwrap_or("summary");
    let (selected, unmatched) = selected_controls(art, p.list("select"));
    let named = selected.is_some();
    let listed = |c: &&Control| match &selected {
        Some(ids) => ids.contains(&c.id),
        None => detail == "full" || c.kind != ControlKind::Joint,
    };
    let mut o = Map::new();
    o.insert("creature".into(), summary(&prep.doc));
    o.insert("signature".into(), json!(art.signature));
    o.insert("proportion_key".into(), json!(art.proportion_key));
    o.insert("reference_length_m".into(), json!(art.reference_length));
    o.insert("mass_kg".into(), json!(art.mass_kg));
    o.insert("body".into(), json!(art.body));
    o.insert("detail".into(), json!(detail));
    if named {
        o.insert("unmatched".into(), json!(unmatched));
    }
    match detail {
        "controls" => {
            let limit = p.u64("limit").unwrap_or(DEFAULT_CONTROL_LIMIT) as usize;
            let all: Vec<&Control> = art.controls.iter().filter(listed).collect();
            o.insert("controls".into(), json!(all.iter().take(limit).map(|c| control_json(c)).collect::<Vec<_>>()));
            o.insert("total".into(), json!(all.len()));
            if all.len() > limit {
                o.insert("truncated".into(), json!({ "controls": all.len() - limit }));
            }
        }
        "full" => {
            let mut full = serde_json::to_value(art)?;
            if named {
                let keep: Vec<Value> = art.controls.iter().filter(listed).map(|c| serde_json::to_value(c).unwrap_or(Value::Null)).collect();
                full["controls"] = json!(keep);
            }
            o.insert("articulation".into(), full);
        }
        _ => {
            let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();
            let mut ids: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for c in art.controls.iter().filter(|c| match &selected {
                Some(ids) => ids.contains(&c.id),
                None => true,
            }) {
                *by_kind.entry(c.kind.name()).or_default() += 1;
                if c.kind != ControlKind::Joint {
                    ids.entry(c.kind.name()).or_default().push(&c.id);
                }
            }
            o.insert(
                "counts".into(),
                json!({ "controls": by_kind, "chains": art.chains.len(), "supports": art.supports.len(), "girdles": art.girdles.len(), "landmarks": art.landmarks.len() }),
            );
            o.insert("controls".into(), json!(ids));
            o.insert(
                "chains".into(),
                json!(art.chains.iter().map(|c| json!({ "control": c.control, "bones": c.joints.len(), "length_m": c.length })).collect::<Vec<_>>()),
            );
            o.insert(
                "supports".into(),
                json!(art
                    .supports
                    .iter()
                    .map(|s| json!({ "effector": s.effector, "girdle": s.girdle, "reach_m": [s.reach_min, s.reach_max] }))
                    .collect::<Vec<_>>()),
            );
            o.insert(
                "girdles".into(),
                json!(art.girdles.iter().map(|g| json!({ "index": g.index, "station": g.station, "supports": g.supports })).collect::<Vec<_>>()),
            );
            o.insert("groups".into(), json!(art.groups.iter().map(|(k, v)| (k.clone(), v.len())).collect::<BTreeMap<_, _>>()));
            o.insert("modes".into(), serde_json::to_value(&art.modes)?);
            o.insert("landmarks".into(), json!({ "names": art.landmarks.keys().filter(|k| !k.starts_with("bone:")).collect::<Vec<_>>(), "bones": art.landmarks.keys().filter(|k| k.starts_with("bone:")).count() }));
            o.insert("drivers".into(), json!(art.drivers.len()));
        }
    }
    if let Some(out) = p.str("out") {
        write_atomic(Path::new(out), &serde_json::to_vec_pretty(art)?)?;
        o.insert("out".into(), json!(out));
    }
    Ok(Value::Object(o))
}

fn articulation_diff(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let a_ref = p.need("a")?;
        let b_ref = p.str("b").unwrap_or(a_ref);
        let a = prepare(s, a_ref, p.u64("tick_a"), analysis_options())?;
        let b = prepare(s, b_ref, p.u64("tick_b"), analysis_options())?;
        let (xa, xb) = (&a.articulation, &b.articulation);
        let diff = diff_articulation(xa, xb);
        let class = if diff.signature_changed {
            "changed"
        } else if diff.proportion_changed {
            "adapted"
        } else {
            "exact"
        };
        let mut o = match serde_json::to_value(&diff)? {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        o.insert("identical".into(), json!(xa.as_ref() == xb.as_ref()));
        o.insert("class".into(), json!(class));
        o.insert("binding_hint".into(), json!(if class == "changed" { "degraded" } else { class }));
        o.insert("signature".into(), json!({ "a": xa.signature, "b": xb.signature }));
        o.insert("proportion_key".into(), json!({ "a": xa.proportion_key, "b": xb.proportion_key }));
        o.insert("reference_length_m".into(), json!({ "a": xa.reference_length, "b": xb.reference_length }));
        o.insert("creatures".into(), json!({ "a": summary(&a.doc), "b": summary(&b.doc) }));
        Ok(tidy(Value::Object(o)))
    })
}

// ------------------------------------------------------------------ pose.solve

fn pose_solve(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let prep = prepare(s, p.need("creature")?, p.u64("tick"), analysis_options())?;
        let sol = solve_params(&prep, p)?;
        let landmarks = report_landmarks(&prep.articulation, &prep.art.geometry.rig, &sol.pose, p.list("landmarks"))?;
        let mut result = solution_json(&prep, &sol, &landmarks, p.str("detail") == Some("full"))?;
        if let Some(out) = p.str("out") {
            let full = solution_json(&prep, &sol, &landmarks, true)?;
            write_atomic(Path::new(out), &serde_json::to_vec_pretty(&full["pose"])?)?;
            result["out"] = json!(out);
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ pose.render

fn pose_render(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let images = p.bool_or("images", true);
        let out = p.str("out");
        if images && out.is_none() {
            return Err(OntogenError::new("command.missing_param", "`out` is required unless `images` is false")
                .subject("out")
                .hint("pass `out` with a PNG path, or `images: false` for the numbers only"));
        }
        let doc = load(s, p.need("creature")?, p.u64("tick"))?;
        let opts = render_options(p, &doc)?;
        let prep = prepare_doc(s, doc, SynthOptions::new(opts.quality, opts.texture_size).with_levels(opts.levels))?;
        let sol = solve_params(&prep, p)?;
        let rig = &prep.art.geometry.rig;
        let landmarks = report_landmarks(&prep.articulation, rig, &sol.pose, p.list("landmarks"))?;
        let mut result = solution_json(&prep, &sol, &landmarks, p.str("detail") == Some("full"))?;
        if let (true, Some(out)) = (images, out) {
            let all = thrum_gen_rig::landmark_positions(&prep.articulation, rig, &sol.pose);
            let bounds = frame_bounds(&prep.art, [&all]);
            let chosen = deform_cmds::choose(p)?;
            let shared = if p.has("deform") { Some(s.deformer(&prep.art, &prep.articulation, &chosen.spec)?) } else { None };
            let guard = match &shared {
                Some(d) => Some(deform_cmds::lock(d)?),
                None => None,
            };
            let draw = guard.as_ref().map(|g| {
                let mut draw = DeformDraw::runtime(g, &chosen.hash, &sol.state);
                if p.str("surface") == Some("reference") {
                    draw.surface = Some(g.deform(&sol.pose, &sol.state));
                }
                draw
            });
            let image = render_posed(s, &prep.art, &prep.articulation, &sol.pose, IDENTITY, &opts, Some(bounds), draw.as_ref())?;
            drop(guard);
            if p.has("deform") {
                result["deform"] = json!({ "spec_hash": chosen.hash, "surface": p.str("surface").unwrap_or("runtime") });
            }
            let hash = save_png(&image, Path::new(out))?;
            let pass = p.str("pass").unwrap_or("beauty");
            result["images"] = json!([manifest_image(out, &hash, camera_json(&opts.camera), pass, &opts.overlays, numbers(&prep.articulation, &all))]);
            result["out"] = json!(out);
            result["png_hash"] = json!(hash);
            result["width"] = json!(image.width);
            result["height"] = json!(image.height);
            result["pass"] = json!(pass);
            result["camera"] = camera_json(&opts.camera);
            let adapter = s.renderer()?.adapter_report().clone();
            result["adapter"] = json!({ "backend": adapter.backend, "name": adapter.name, "software": adapter.software });
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ pose.sheet

/// The named poses of a `pose.sheet` call: the `poses` given, or the extremes of `select`.
fn sheet_poses(art: &Articulation, p: &Params, lenient: bool) -> Result<Vec<(String, PoseSpec)>> {
    let mut poses: Vec<(String, PoseSpec)> = Vec::new();
    let bad = |what: String| {
        OntogenError::new("pose.parse", what)
            .subject("poses")
            .hint("{\"crouch\": {\"attitude:crouch\": 0.6}} or [\"head:yaw=40\", {\"name\": \"alert\", \"pose\": {\"@ears:lift\": 1}}]")
    };
    match p.json("poses") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) => {
            for (name, v) in m {
                poses.push((name.clone(), resolve_pose(art, v, lenient)?));
            }
        }
        Some(Value::Array(a)) => {
            for item in a {
                match item {
                    Value::String(expr) => poses.push((expr.clone(), resolve_pose(art, item, lenient)?)),
                    Value::Object(o) => {
                        let name = o.get("name").and_then(Value::as_str).ok_or_else(|| bad("a pose object needs a string `name`".into()))?;
                        let v = o.get("pose").or_else(|| o.get("channels")).unwrap_or(&Value::Null);
                        poses.push((name.to_string(), resolve_pose(art, v, lenient)?));
                    }
                    other => return Err(bad(format!("a pose is an expression or an object with `name`, got `{other}`"))),
                }
            }
        }
        Some(other) => return Err(bad(format!("`poses` is an object of name to pose, or an array, got `{other}`"))),
    }
    if p.str("set") == Some("extremes") {
        let select = p.list("select").filter(|s| !s.is_empty()).ok_or_else(|| {
            OntogenError::new("command.missing_param", "`set: extremes` needs `select`, the controls whose channels to take to their limits")
                .subject("select")
                .hint(format!(
                    "a control id or pattern or @group, or a channel pattern: {}",
                    art.groups.keys().map(|g| format!("@{g}")).collect::<Vec<_>>().join(", ")
                ))
        })?;
        let mut channels: Vec<String> = Vec::new();
        for sel in &select {
            let found: Vec<String> = if sel.contains(':') {
                match_channels(art, sel)
            } else {
                match_controls(art, sel)
                    .iter()
                    .filter_map(|id| art.control(id))
                    .flat_map(|c| c.components.iter().map(move |k| format!("{}:{}", c.id, k.name)))
                    .collect()
            };
            if found.is_empty() {
                return Err(OntogenError::new("pose.unknown_channel", format!("`{sel}` selects no control or channel"))
                    .subject(sel.clone())
                    .hint(format!("nearest controls: {}", nearest(art.controls.iter().map(|c| c.id.clone()), sel, 5).join(", "))));
            }
            for ch in found {
                let Some((c, k)) = art.channel(&ch) else { continue };
                let finite = k.min.abs() < UNBOUNDED * 0.5 && k.max.abs() < UNBOUNDED * 0.5 && k.min < k.max;
                if c.kind != ControlKind::Joint && finite && !channels.contains(&ch) {
                    channels.push(ch);
                }
            }
        }
        if channels.is_empty() {
            return Err(OntogenError::new("pose.unknown_channel", "the selection has no bounded, non-joint channel")
                .subjects(select)
                .hint("joint controls are not taken to extremes; select a chain, orient, effector, face or attitude control"));
        }
        if channels.len() * 2 > MAX_EXTREMES {
            return Err(OntogenError::new(
                "pose.too_many",
                format!("the selection has {} channels, {} poses; at most {MAX_EXTREMES} are drawn", channels.len(), channels.len() * 2),
            )
            .subjects(select)
            .hint("narrow `select` to one control or a channel pattern such as `tail:*`"));
        }
        poses.insert(0, ("neutral".to_string(), resolve_pose(art, &Value::Null, lenient)?));
        for ch in channels {
            let Some((_, k)) = art.channel(&ch) else { continue };
            for v in [k.min, k.max] {
                poses.push((format!("{ch}={v:.2}"), resolve_pose(art, &json!({ ch.clone(): v }), lenient)?));
            }
        }
    }
    if poses.is_empty() {
        return Err(OntogenError::new("command.missing_param", "no pose to draw")
            .subjects(["poses", "set"])
            .hint("give `poses`, or `set: extremes` with `select`"));
    }
    Ok(poses)
}

fn pose_sheet(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let images = p.bool_or("images", true);
        let out = p.str("out");
        if images && out.is_none() {
            return Err(OntogenError::new("command.missing_param", "`out` is required unless `images` is false")
                .subject("out")
                .hint("pass `out` with a PNG path, or `images: false` for the numbers only"));
        }
        let doc = load(s, p.need("creature")?, p.u64("tick"))?;
        let opts = render_options(p, &doc)?;
        let prep = prepare_doc(s, doc, SynthOptions::new(opts.quality, opts.texture_size).with_levels(opts.levels))?;
        let art = prep.articulation.clone();
        let rig = &prep.art.geometry.rig;
        let views = views_of(p)?;
        let goals = parse_goals(&art, p.json("goals"))?;
        let mode = limit_mode(p)?;
        let poses = sheet_poses(&art, p, p.flag("lenient"))?;
        let solved: Vec<(String, _)> = poses.into_iter().map(|(name, spec)| (name, solve(&art, rig, spec, &goals, mode))).collect();

        // The layout: one row of views per pose, as many poses side by side as keep the sheet square.
        let g = views.len();
        let count = solved.len() * g;
        let columns = match p.ranged("columns", 1, 64)? {
            Some(c) => c as u32,
            None => (g * (((count as f64).sqrt() / g as f64).round().max(1.0) as usize)).min(64) as u32,
        };
        let max_px = p.ranged("max_px", 256, 8192)?.unwrap_or(2048) as u32;
        let fits = |t: u32| sheet_size(t, t, count, columns, true).is_ok_and(|(w, h)| w.max(h) <= max_px);
        let tile = match p.ranged("size", u64::from(MIN_TILE), 2048)? {
            Some(size) if !fits(size as u32) => {
                let best = (MIN_TILE / 8..=256).rev().map(|k| k * 8).find(|t| fits(*t));
                return Err(OntogenError::new(
                    "render.sheet_too_large",
                    format!("{count} tiles of {size} px in {columns} columns exceed {max_px} px on the long side"),
                )
                .subject("size")
                .hint(match best {
                    Some(t) => format!("use `size` {t} or less, more `columns`, fewer poses or views, or raise `max_px`"),
                    None => "use fewer poses or views, more `columns`, or raise `max_px`".to_string(),
                }));
            }
            Some(size) => size as u32,
            None => (MIN_TILE / 8..=DEFAULT_TILE / 8).rev().map(|k| k * 8).find(|t| fits(*t)).ok_or_else(|| {
                OntogenError::new("render.sheet_too_large", format!("{count} tiles do not fit {max_px} px even at {MIN_TILE} px"))
                    .subject("max_px")
                    .hint("use fewer poses or views, or raise `max_px`")
            })?,
        };
        let title =
            format!("{} seed {} tick {}  {}  tile {tile}px", prep.doc.species.id, prep.doc.seed, prep.doc.development.tick, p.str("pass").unwrap_or("beauty"));
        let pose_info: Vec<Value> =
            solved.iter().map(|(name, sol)| json!({ "name": name, "channels": sol.state.values, "notes": sol.notes, "neutral": sol.neutral })).collect();
        let mut result = json!({ "creature": summary(&prep.doc), "signature": art.signature, "poses": pose_info,
            "views": views.iter().map(|v| &v.0).collect::<Vec<_>>(), "tile_size": tile, "columns": columns,
            "rows": count.div_ceil(columns as usize), "title": title });
        if let (true, Some(out)) = (images, out) {
            let all: Vec<_> = solved.iter().map(|(_, sol)| thrum_gen_rig::landmark_positions(&art, rig, &sol.pose)).collect();
            let mut bounds = frame_bounds(&prep.art, all.iter());
            if let Some(f) = p.str("focus") {
                // Frame the focus region over every pose, so zoom closes in on it and not on the body centre.
                let names = super::motion_frame_cmds::focus_landmarks(&art, f)?;
                let pts: Vec<[f32; 3]> = all.iter().flat_map(|lm| names.iter().filter_map(|n| lm.get(n).copied())).collect();
                if let Some(b) = super::motion_render::focus_box(&pts, art.reference_length) {
                    bounds = b;
                }
            }
            let chosen = deform_cmds::choose(p)?;
            let shared = if p.has("deform") { Some(s.deformer(&prep.art, &art, &chosen.spec)?) } else { None };
            let guard = match &shared {
                Some(d) => Some(deform_cmds::lock(d)?),
                None => None,
            };
            let mut tiles = Vec::new();
            for ((name, sol), _) in solved.iter().zip(&all) {
                for (view_name, view) in &views {
                    let mut o = opts.clone();
                    o.camera = preset_for(&opts.camera, *view);
                    (o.width, o.height) = (tile, tile);
                    let draw = guard.as_ref().map(|g| {
                        let mut draw = DeformDraw::runtime(g, &chosen.hash, &sol.state);
                        if p.str("surface") == Some("reference") {
                            draw.surface = Some(g.deform(&sol.pose, &sol.state));
                        }
                        draw
                    });
                    let mut image = render_posed(s, &prep.art, &art, &sol.pose, IDENTITY, &o, Some(bounds), draw.as_ref())?;
                    let width = view_name.chars().count() as i64 * 6 + 4;
                    fill_rect(&mut image, 2, 2, 2 + width, 12, [20, 22, 26, 200]);
                    draw_text(&mut image, 4, 4, view_name, 1, [235, 235, 235, 255]);
                    tiles.push(Tile { image, label: name.clone() });
                }
            }
            drop(guard);
            let sheet = contact_sheet(&tiles, columns, &title)?;
            let hash = save_png(&sheet, Path::new(out))?;
            let measured = json!({ "poses": solved.len(), "views": g, "tiles": count, "tile_size": tile, "columns": columns });
            result["images"] = json!([manifest_image(
                out,
                &hash,
                json!(views.iter().map(|v| &v.0).collect::<Vec<_>>()),
                p.str("pass").unwrap_or("beauty"),
                &opts.overlays,
                measured
            )]);
            result["out"] = json!(out);
            result["png_hash"] = json!(hash);
            result["width"] = json!(sheet.width);
            result["height"] = json!(sheet.height);
        }
        Ok(tidy(result))
    })
}

// ------------------------------------------------------------------ registry

pub fn specs() -> Vec<CommandSpec> {
    let mut render_pose_params = vec![creature_param()];
    render_pose_params.extend(render_params().into_iter().filter(|p| p.name != "highlight_bone").map(|mut p| {
        match p.name {
            "width" | "height" => p.default = Some("768"),
            "fur" => p.default = Some("false"),
            _ => {}
        }
        p
    }));
    render_pose_params.extend(pose_input_params());
    render_pose_params.extend(deform_cmds::draw_params());
    render_pose_params.extend([
        opt("landmarks", Ty::List, "Landmarks to report: ids, `bone:<id>`, `@supports` or `@all`. Default: com, body, head and every support."),
        def("detail", Ty::Enum(&["summary", "standard", "full"]), "standard", "`full` adds the pose: the local transform of every bone."),
        def("images", Ty::Bool, "true", "`false` returns the numbers and writes nothing (no GPU needed)."),
        opt("out", Ty::Path, "PNG to write. Required unless `images` is false."),
    ]);

    let sheet_params = vec![
        creature_param(),
        tick_param(),
        opt("poses", Ty::Json, "Named poses: an object of name to pose (each as for `pose.solve`'s `pose`), or an array of pose expressions (`head:yaw=40&@ears:lift=1`) and `{name, pose}` objects."),
        opt("set", Ty::Enum(&["extremes"]), "A generated set: `extremes` draws a neutral pose, then each non-joint, bounded channel of `select` at its minimum and at its maximum."),
        opt("select", Ty::List, "With `set: extremes`: control ids, `*` patterns or `@group` selectors (all components), or channel patterns containing `:` (`tail:*`, `@ears:lift`)."),
        def("views", Ty::List, "three-quarter,side,front", "Views of each pose: front, side, rear, three-quarter, rear-three-quarter, top."),
        def("pass", Ty::Enum(PASSES), "beauty", "Render pass of every tile."),
        def("lighting", Ty::Enum(&["studio", "soft", "dramatic", "flat"]), "flat", "Lighting preset; flat keeps tiles comparable."),
        def("zoom", Ty::F64, "1.0", "Framing zoom of the preset views (>1 closer), about the centre of the framed bounds (the focus region's when `focus` is given)."),
        opt("focus", Ty::Str, "A landmark, control or group (`head`, `@ears`, `face`): every tile frames that region over all the poses."),
        def("clay", Ty::Bool, "false", "Plain grey clay."),
        def("fur", Ty::Bool, "false", "Render-time fur; off so silhouettes read."),
        opt("overlays", Ty::List, "Overlays: ground, grid, shadows, wireframe, skeleton, joint_axes, normals, contacts."),
        opt("size", Ty::U64, "Tile edge in pixels, 64..2048. Default: the largest multiple of 8 up to 256 for which the sheet fits `max_px`."),
        def("max_px", Ty::U64, "2048", "Largest long side of the sheet, 256..8192."),
        opt("columns", Ty::U64, "Tiles per row. Default: about square, in whole poses (a multiple of the number of views)."),
        def("quality", Ty::Enum(super::handlers::QUALITIES), "medium", "Mesh quality level."),
        def("texture_size", Ty::U64, "512", "Baked texture size (16..4096)."),
        super::render_cmds::levels_param(),
        art_param(),
    ];
    let mut sheet_params = sheet_params;
    sheet_params.extend(pose_input_params().into_iter().filter(|p| p.name != "pose"));
    sheet_params.extend(deform_cmds::draw_params());
    sheet_params.extend([
        def("images", Ty::Bool, "true", "`false` returns the per-pose numbers and notes and writes nothing (no GPU needed)."),
        opt("out", Ty::Path, "Contact sheet PNG to write. Required unless `images` is false."),
    ]);

    vec![
        CommandSpec::new(
            "articulation.show",
            "The creature's control model: counts, supports and girdles, groups, modes and landmarks (summary); the controls with their components, units, neutral values and ranges (controls); or the whole articulation (full).",
            vec![
                creature_param(),
                tick_param(),
                def("detail", Ty::Enum(&["summary", "controls", "full"]), "summary", "`summary`: structure and counts; `controls`: one row per non-joint control with its components; `full`: everything, including the raw `joint:` controls."),
                opt("select", Ty::List, "Control ids, `*` patterns or `@group` selectors that filter the controls listed. Raw `joint:` controls are listed in `controls` only when a selector names them (`joint:*`). Selectors that match nothing are in `unmatched`."),
                opt("limit", Ty::U64, "With `controls`: most controls listed (default 40); the rest are counted in `truncated`."),
                opt("out", Ty::Path, "Write the whole articulation JSON here."),
                art_param(),
            ],
            "`signature`, `proportion_key`, `reference_length_m`, `mass_kg`, `body`, `creature`, and by `detail`: `counts`, `controls` (ids by kind), `chains`, `supports`, `girdles`, `groups`, `modes`, `landmarks`, `drivers`; or `controls` rows with `total`/`truncated`; or `articulation`.",
            articulation_show,
        ),
        CommandSpec::new(
            "articulation.diff",
            "What changed between two bodies' control models: added, removed and changed controls and components, supports, girdles, both signatures and proportion keys, and the class `exact`, `adapted` or `changed`.",
            vec![
                req("a", Ty::Path, "First creature reference."),
                opt("b", Ty::Path, "Second creature reference; default `a` (compare one creature at two ticks with `tick_a` and `tick_b`)."),
                opt("tick_a", Ty::U64, "Developmental tick of `a`."),
                opt("tick_b", Ty::U64, "Developmental tick of `b`."),
                art_param(),
            ],
            "`identical`, `class` (`exact`: same signature and proportion key; `adapted`: same signature, other proportions; `changed`: other signature), `binding_hint`, `signature` {a, b}, `proportion_key` {a, b}, `reference_length_m` {a, b}, `added`, `removed`, `changed`, `components`, `supports`, `girdles_changed`, `creatures`.",
            articulation_diff,
        ),
        CommandSpec::new(
            "pose.solve",
            "Solve a pose (channels, patterns, IK goals) to a skeleton pose and report the resolved channels, notes (clamps, unreachable goals, unbound channels), landmarks, each support's height above the ground and the centre of mass.",
            {
                let mut v = vec![creature_param(), tick_param()];
                v.extend(pose_input_params());
                v.extend([
                    opt("landmarks", Ty::List, "Landmarks to report: ids, `bone:<id>`, `@supports` or `@all`. Default: com, body, head and every support."),
                    def("detail", Ty::Enum(&["summary", "standard", "full"]), "standard", "`full` adds the pose: the local transform of every bone."),
                    opt("out", Ty::Path, "Write the solved pose (locals per bone and morph weights) as JSON."),
                    art_param(),
                ]);
                v
            },
            "`channels` (as applied), `expanded` (pattern to channels), `notes` ({code: limit.clamp | reach.unreachable | constraint.conflict | pose.unbound | pose.unknown_channel, ...}), `landmarks` {id: [x, y, z]}, `contacts` ([{effector, girdle, position, height_m, planted}]), `com` ({model, ground, inside_support, margin_m}), `neutral`, `pose_hash`, `signature`, `proportion_key`, `reference_length_m`, `creature`, and `pose` with `detail: full`.",
            pose_solve,
        ),
        CommandSpec::new(
            "pose.render",
            "Draw one pose: the creature skinned by the solved pose, with any pass, camera and overlays (skeleton, contacts, ...). Returns the evidence manifest entry and the `pose.solve` data.",
            render_pose_params,
            "The `pose.solve` fields, `images` ([{id, path, png_hash, camera, pass, overlays, numbers}]), `out`, `png_hash`, `width`, `height`, `pass`, `camera`, `adapter`.",
            pose_render,
        )
        .gpu(),
        CommandSpec::new(
            "pose.sheet",
            "A contact sheet of several poses by several views, each tile labelled with its pose and view: named poses, or the extremes of the channels a selector names.",
            sheet_params,
            "`poses` ([{name, channels, notes, neutral}]), `views`, `tile_size`, `columns`, `rows`, `title`, `images` (the evidence manifest entry), `out`, `png_hash`, `width`, `height`, `creature`, `signature`.",
            pose_sheet,
        )
        .gpu()
        .needs_one_of(&[&["poses", "set"]]),
    ]
}
