//! `eval form`: the head form evaluation harness (crate::evaluation) on a creature or a
//! calibration fixture, writing `evaluation.json`, the view renders and one `sheet.png`; and
//! `eval form_compare`, which lays several evaluations side by side.

use super::handlers::{creature_param, quality, summary, QUALITIES};
use super::headform_cmds::{crease_vertices, head_surface};
use super::reference_cmds::DEFAULT_REFERENCE;
use super::render_cmds::{at_tick, save_png};
use super::{art_param, def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::evaluation::sheet::{self, Rendered};
use crate::evaluation::{self, fixture, Camera, EvalInput, EvalOptions, Evaluation, Eye, Row};
use crate::image::{blit, draw_text, fill};
use crate::reference::contour::{compare_segments, rasterize_triangles, trace_outline};
use crate::reference::{Mask, Reference, SolvedCamera};
use crate::session::{write_atomic, Session};
use crate::synth::{Artifacts, SynthOptions};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use thrum_gen_core::{MeshQuality, OntogenError, Result, TextureImage};
use thrum_gen_render::{CameraSpec, Projection};

/// The fixtures `fixture` accepts.
pub const FIXTURES: &[&str] = &["disconnected"];

/// Builds the evaluation input of a synthesized creature.
pub(crate) fn input_of(art: &Artifacts, quality: MeshQuality, label: &str) -> EvalInput {
    let (crease, _) = crease_vertices(art, quality);
    input_of_parts(&art.geometry.mesh, &art.geometry.graph, crease, quality, label)
}

/// The evaluation input of a mesh and its graph, with the head's crease vertices given.
pub(crate) fn input_of_parts(
    mesh: &thrum_gen_core::MeshData,
    graph: &thrum_gen_core::AnatomyGraph,
    crease: BTreeSet<u32>,
    quality: MeshQuality,
    label: &str,
) -> EvalInput {
    let positions: Vec<[f64; 3]> = mesh.positions.iter().map(|p| p.map(f64::from)).collect();
    let surface = head_surface(mesh);
    let part_of = |v: u32| mesh.vertex_part.get(v as usize).and_then(|&p| mesh.part_ids.get(p as usize)).map(String::as_str).unwrap_or("");
    let under = |id: &str, prefix: &str| id == prefix || id.starts_with(&format!("{prefix}/"));
    let neck_zone = mesh.zone_names.iter().position(|n| n == "neck");
    let neck: BTreeSet<u32> = match neck_zone {
        Some(z) if mesh.zones.len() == mesh.positions.len() => surface.vertices.iter().copied().filter(|&v| usize::from(mesh.zones[v as usize]) == z).collect(),
        _ => BTreeSet::new(),
    };
    let landmarks: BTreeMap<String, [f64; 3]> = graph.landmarks.iter().map(|(n, l)| (n.clone(), l.position.map(f64::from))).collect();
    let tris: Vec<[u32; 3]> = mesh.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
    let mut used = vec![false; tris.len()];
    for (i, t) in tris.iter().enumerate() {
        if t.iter().all(|v| surface.vertices.contains(v)) {
            used[i] = true;
        }
    }
    let take = |pred: &dyn Fn(&[u32; 3]) -> bool, used: &mut Vec<bool>| -> Vec<[u32; 3]> {
        let mut out = Vec::new();
        for (i, t) in tris.iter().enumerate() {
            if !used[i] && pred(t) {
                used[i] = true;
                out.push(*t);
            }
        }
        out
    };
    let mut eyes = Vec::new();
    for side in ["left", "right"] {
        let prefix = format!("head/eye.{side}");
        let tri = take(&|t: &[u32; 3]| t.iter().all(|&v| under(part_of(v), &prefix)), &mut used);
        if tri.is_empty() {
            continue;
        }
        let verts: BTreeSet<u32> = tri.iter().flatten().copied().collect();
        let n = verts.len() as f64;
        let centroid = verts.iter().fold([0.0; 3], |m, &v| evaluation_add(m, positions[v as usize], 1.0 / n));
        let centre = landmarks.get(&format!("eye.{side}.centre")).copied().unwrap_or(centroid);
        let mut d: Vec<f64> = verts.iter().map(|&v| dist(positions[v as usize], centre)).collect();
        d.sort_by(f64::total_cmp);
        let radius = d[d.len() / 2];
        eyes.push(Eye { side: side.into(), centre, radius, gaze: None, triangles: tri });
    }
    let mut ears = Vec::new();
    for side in ["left", "right"] {
        let prefix = format!("head/ear.{side}");
        let tri = take(&|t: &[u32; 3]| t.iter().all(|&v| under(part_of(v), &prefix)), &mut used);
        if !tri.is_empty() {
            ears.push((side.to_string(), tri));
        }
    }
    let other = take(&|t: &[u32; 3]| t.iter().all(|&v| under(part_of(v), "head")), &mut used);
    let body = take(&|_: &[u32; 3]| true, &mut used);
    let other_parts: Vec<String> = other.iter().flatten().map(|&v| part_of(v).to_string()).collect::<BTreeSet<_>>().into_iter().collect();
    let mut groups: BTreeMap<String, Vec<(u32, f32)>> = mesh.groups.iter().filter(|(n, _)| n.as_str() != "cage").map(|(n, g)| (n.clone(), g.clone())).collect();
    if mesh.zones.len() == mesh.positions.len() {
        for (z, name) in mesh.zone_names.iter().enumerate() {
            let ids: Vec<(u32, f32)> = (0..mesh.positions.len() as u32).filter(|&v| usize::from(mesh.zones[v as usize]) == z).map(|v| (v, 1.0)).collect();
            if !ids.is_empty() {
                groups.insert(format!("zone:{name}"), ids);
            }
        }
    }
    let mut by_part: BTreeMap<String, Vec<(u32, f32)>> = BTreeMap::new();
    for v in 0..mesh.positions.len() as u32 {
        let id = part_of(v);
        // Every level of the part's id: `part:head/ear.left` holds the whole ear's sub-parts.
        let mut prefix = String::new();
        for (i, seg) in id.split('/').enumerate() {
            if seg.is_empty() {
                break;
            }
            if i > 0 {
                prefix.push('/');
            }
            prefix.push_str(seg);
            by_part.entry(format!("part:{prefix}")).or_default().push((v, 1.0));
        }
    }
    groups.extend(by_part);
    let unit_m = thrum_gen_mesh::head_sculpt(graph, quality).ok().flatten().map(|s| f64::from(s.head_width));
    EvalInput {
        label: label.to_string(),
        positions,
        skin: surface.triangles,
        neck,
        eyes,
        ears,
        other,
        body,
        groups,
        crease,
        landmarks,
        unit_m,
        junctions: evaluation::default_junctions(),
        figure_crossings: Some(thrum_gen_mesh::surface_intersections(mesh, 100_000).len()),
        other_parts,
    }
}

fn evaluation_add(m: [f64; 3], p: [f64; 3], k: f64) -> [f64; 3] {
    [m[0] + p[0] * k, m[1] + p[1] * k, m[2] + p[2] * k]
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn out_dir(p: &Params) -> Result<PathBuf> {
    let dir = PathBuf::from(p.need("out")?);
    std::fs::create_dir_all(dir.join("views")).map_err(|e| OntogenError::new("io.create_dir", format!("cannot create `{}`: {e}", dir.display())))?;
    Ok(dir)
}

fn read_json(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
    Ok(serde_json::from_str(&text)?)
}

fn load_png(path: &Path) -> Option<TextureImage> {
    std::fs::read(path).ok().and_then(|b| thrum_gen_export::decode_png(&b).ok())
}

/// The match block against a reference seen through a solved camera.
fn match_block(input: &EvalInput, reference: &Reference, solved: &SolvedCamera, eval: &Evaluation) -> Result<(Vec<Row>, Value, TextureImage)> {
    let (w, h) = (reference.size[0], reference.size[1]);
    let cam = match solved.spec {
        CameraSpec::Explicit { position, target, up, projection: Projection::Perspective { fov_y_deg } } => Camera {
            position: position.map(f64::from),
            target: target.map(f64::from),
            up: up.map(f64::from),
            fov_y_deg: f64::from(fov_y_deg),
            ortho_height: None,
        },
        _ => {
            return Err(
                OntogenError::new("eval.camera", "the camera file's spec is not an explicit perspective camera").hint("write the camera with `reference fit`")
            )
        }
    };
    let image = reference.load_image()?;
    let figure = reference.figure_mask(&image);
    let ref_head = reference.head_mask(&figure);
    // Landmarks.
    let mut res = Vec::new();
    let mut res_face = Vec::new();
    let mut per = Vec::new();
    for r in reference.landmarks.iter().filter(|r| !r.is_body()) {
        let Some(p) = input.landmarks.get(&r.name) else { continue };
        let Some((q, _)) = cam.project(*p, w, h) else { continue };
        let e = ((q[0] - r.pixel[0]).powi(2) + (q[1] - r.pixel[1]).powi(2)).sqrt();
        if r.visible && r.weight > 0.0 {
            res.push(e);
            if !r.name.starts_with("ear.") {
                res_face.push(e);
            }
        }
        per.push(json!({ "name": r.name, "error_px": evaluation::r4(e), "used": r.visible && r.weight > 0.0 }));
    }
    let rms_of = |v: &[f64]| (!v.is_empty()).then(|| (v.iter().map(|e| e * e).sum::<f64>() / v.len() as f64).sqrt());
    let (rms, rms_face) = (rms_of(&res), rms_of(&res_face));
    // Masks.
    let proj: Vec<Option<[f64; 2]>> = input.positions.iter().map(|p| cam.project(*p, w, h).map(|q| q.0)).collect();
    let fill_tris = |tris: &mut dyn Iterator<Item = [u32; 3]>| -> Mask {
        let flat: Vec<[[f64; 2]; 3]> = tris.filter_map(|t| Some([proj[t[0] as usize]?, proj[t[1] as usize]?, proj[t[2] as usize]?])).collect();
        rasterize_triangles(w, h, &flat)
    };
    let head_parts = fill_tris(
        &mut input
            .skin
            .iter()
            .filter(|t| !t.iter().all(|v| input.neck.contains(v)))
            .copied()
            .chain(input.eyes.iter().flat_map(|e| e.triangles.iter().copied()))
            .chain(input.ears.iter().flat_map(|e| e.1.iter().copied()))
            .chain(input.other.iter().copied()),
    );
    let iou = ref_head.as_ref().map(|r| r.iou(&head_parts));
    let iou_region = reference.head_mask(&head_parts).and_then(|m| ref_head.as_ref().map(|r| r.iou(&m)));
    let skin_mask = fill_tris(&mut input.skin.iter().copied());
    let contour = match &reference.head_contour {
        Some(hc) => {
            let outline = trace_outline(&figure);
            let segs = hc.resolve(&outline)?;
            let errs = compare_segments(&segs, &skin_mask);
            let (n, sum) = errs.iter().fold((0usize, 0.0), |a, e| (a.0 + e.samples.len(), a.1 + e.samples.iter().map(|s| s.1.abs()).sum::<f64>()));
            let mean = (n > 0).then(|| sum / n as f64);
            Some((mean, errs.iter().map(crate::reference::contour::SegmentError::to_json).collect::<Vec<_>>()))
        }
        None => None,
    };
    let hf = f64::from(h);
    let rows = vec![
        Row::new("match.landmark_rms_frac", rms_face.map(|r| r / hf)),
        Row::new("match.head_iou", iou),
        Row::new("match.contour_mean_frac", contour.as_ref().and_then(|c| c.0).map(|m| m / hf)),
    ];
    // The matched view: clay with the reference head outline (green) and landmarks (reference
    // green, model cyan).
    let scene = evaluation::raster::Scene::new(input, eval.frame.unit, &eval.measured_skin);
    let side = w.max(h);
    let r = dist(cam.target, cam.position) * 0.3;
    let imgs = evaluation::raster::render(&scene, &Camera { ..cam }, side, evaluation::raster::depth_range(&cam, r));
    let mut clay = sheet::resize(&imgs.clay, w, h);
    if let Some(rh) = &ref_head {
        for (x, y) in rh.outline() {
            crate::image::fill_disc(&mut clay, i64::from(x), i64::from(y), 1, [60, 230, 90, 255]);
        }
    }
    for r in reference.landmarks.iter().filter(|r| !r.is_body() && r.visible) {
        crate::image::fill_disc(&mut clay, r.pixel[0] as i64, r.pixel[1] as i64, 4, [60, 230, 90, 255]);
        if let Some((q, _)) = input.landmarks.get(&r.name).and_then(|p| cam.project(*p, w, h)) {
            crate::image::draw_ring(&mut clay, q[0] as i64, q[1] as i64, 5, [40, 220, 255, 255]);
            crate::image::draw_line(&mut clay, r.pixel[0] as i64, r.pixel[1] as i64, q[0] as i64, q[1] as i64, [255, 255, 255, 255]);
        }
    }
    let block = json!({
        "definition": "against the reference through the solved camera (bind pose): landmark_rms_px over the reference's visible, weighted face landmarks the model has (gated without the ears); head_iou = IoU of the model's head parts (skin outside the neck, eyes, ears, other head parts) projected and filled, against the reference's head region; head_iou_in_region = the same with the model's mask cut by the reference's head region too; contour = mean distance of the reference's head outline segments to the outline of the model's projected skin",
        "image_px": [w, h],
        "landmark_rms_px": rms.map(evaluation::r4),
        "landmark_rms_px_without_ears": rms_face.map(evaluation::r4),
        "landmark_note": "the gated row uses the face landmarks without the ears: the graph's ear landmarks are the ear bones' ends, which the ear's mesh no longer follows (`reference compare` reads them off the mesh instead)",
        "landmarks": per,
        "head_iou": iou.map(evaluation::r4),
        "head_iou_in_region": iou_region.map(evaluation::r4),
        "contour_mean_px": contour.as_ref().and_then(|c| c.0).map(evaluation::r4),
        "contour_segments": contour.map(|c| c.1),
        "head_pose_overrides_ignored": !solved.animation_overrides.is_empty(),
        "camera": cam.to_json(),
    });
    Ok((rows, block, clay))
}

/// Before/after: per-row deltas and a sheet of baseline | current | overlay per view.
fn baseline_block(eval: &Evaluation, base: &Value, base_dir: &Path, r: &Rendered, panel: u32) -> Result<(Value, TextureImage)> {
    let before: BTreeMap<String, (Option<f64>, Option<bool>)> = base["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| Some((x["key"].as_str()?.to_string(), (x["value"].as_f64(), x["pass"].as_bool()))))
        .collect();
    let mut deltas = Vec::new();
    let mut lines: Vec<(String, [u8; 4])> = vec![("BEFORE -> AFTER (CHANGED ROWS)".into(), [225, 228, 235, 255])];
    for c in &eval.rows {
        let Some((bv, bp)) = before.get(&c.row.key) else { continue };
        let delta = match (bv, c.row.value) {
            (Some(a), Some(b)) => Some(b - a),
            _ => None,
        };
        deltas.push(json!({ "key": c.row.key, "before": bv, "after": c.row.value.map(evaluation::r4), "delta": delta.map(evaluation::r4), "pass_before": bp, "pass_after": c.pass }));
        if delta.is_some_and(|d| d.abs() > 1e-4) || *bp != c.pass {
            let colour = match (bp, c.pass) {
                (Some(false), Some(true)) => [90, 210, 110, 255],
                (Some(true), Some(false)) => [255, 90, 80, 255],
                _ => [200, 205, 215, 255],
            };
            lines.push((
                format!(
                    "{:<44} {:>8} -> {:>8}",
                    c.row.key.to_uppercase(),
                    bv.map_or("-".into(), |v| format!("{v:.3}")),
                    c.row.value.map_or("-".into(), |v| format!("{v:.3}"))
                ),
                colour,
            ));
        }
    }
    let mut tiles = Vec::new();
    for (name, _, im) in &r.views {
        let b = load_png(&base_dir.join("views").join(format!("{name}-clay.png"))).map(|i| sheet::resize(&i, panel, panel));
        let bs = load_png(&base_dir.join("views").join(format!("{name}-silhouette.png"))).map(|i| sheet::resize(&i, panel, panel));
        let clay = sheet::resize(&im.clay, panel, panel);
        let mut over = clay.clone();
        let cur = Mask::from_black_on_white(&sheet::resize(&im.silhouette, panel, panel));
        if let Some(bs) = &bs {
            let bm = Mask::from_black_on_white(bs);
            for (x, y) in bm.outline() {
                crate::image::fill_disc(&mut over, i64::from(x), i64::from(y), 1, [255, 70, 60, 255]);
            }
        }
        for (x, y) in cur.outline() {
            crate::image::fill_disc(&mut over, i64::from(x), i64::from(y), 1, [70, 230, 90, 255]);
        }
        let blank = || {
            let mut t = TextureImage::new(panel, panel);
            fill(&mut t, [24, 26, 30, 255]);
            t
        };
        tiles.push(crate::image::Tile { image: b.unwrap_or_else(blank), label: format!("before {}", name.replace('_', " ")) });
        tiles.push(crate::image::Tile { image: clay, label: format!("after {}", name.replace('_', " ")) });
        tiles.push(crate::image::Tile { image: over, label: "outline before (red) after (green)".into() });
    }
    let grid = crate::image::contact_sheet(
        &tiles,
        3,
        &format!("before: {}  after: {}", base["label"].as_str().unwrap_or(""), eval.json["label"].as_str().unwrap_or("")),
    )?;
    let text = sheet::text_block(&lines, grid.width, 2);
    let mut out = crate::image::extend_down(&grid, text.height, [24, 26, 30, 255]);
    blit(&mut out, &text, 0, grid.height);
    Ok((
        json!({ "dir": base_dir.display().to_string(), "label": base["label"], "deltas": deltas, "cameras": "the baseline's cameras were reused, so the views line up pixel for pixel" }),
        out,
    ))
}

fn form(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| form_inner(s, p))
}

fn form_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let dir = out_dir(p)?;
    let panel = p.ranged("size", 256, 1024)?.unwrap_or(512) as u32;
    let silhouette_px = p.ranged("silhouette_px", 256, 4096)?.unwrap_or(1024) as u32;
    let (input, creature) = match p.str("fixture") {
        Some("disconnected") => (fixture::disconnected_head(), json!({ "fixture": "disconnected" })),
        Some(other) => return Err(super::reference_cmds::invalid(format!("unknown fixture `{other}`"), "fixture", "fixtures: disconnected")),
        None => {
            let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
            let art = session.synth.synthesize(&doc, SynthOptions::new(quality(p), 64))?;
            let label = p.str("label").map(str::to_string).unwrap_or_else(|| format!("{} seed {} tick {}", doc.species.id, doc.seed, doc.development.tick));
            (input_of(&art, quality(p), &label), summary(&doc))
        }
    };
    let mut opts = EvalOptions { silhouette_px, ..EvalOptions::default() };
    let baseline = match p.str("baseline") {
        Some(b) => {
            let bdir = PathBuf::from(b);
            let base = read_json(&bdir.join("evaluation.json"))?;
            for v in base["views"].as_array().into_iter().flatten() {
                if let (Some(n), Some(c)) = (v["view"].as_str(), Camera::from_json(&v["camera"])) {
                    opts.cameras.insert(n.to_string(), c);
                }
            }
            for v in base["coherence"]["silhouettes"]["views"].as_array().into_iter().flatten() {
                let pts: Vec<[f64; 2]> =
                    v["orthographic"]["outline_hw"].as_array().into_iter().flatten().filter_map(|q| Some([q.get(0)?.as_f64()?, q.get(1)?.as_f64()?])).collect();
                if let (Some(n), false) = (v["view"].as_str(), pts.is_empty()) {
                    opts.baseline_outlines.insert(n.to_string(), pts);
                }
            }
            Some((bdir, base))
        }
        None => None,
    };
    let mut eval = evaluation::evaluate(&input, &opts);
    let mut matched_img = None;
    if let Some(cam_path) = p.str("camera") {
        let reference = Reference::load(Path::new(p.str("reference").unwrap_or(DEFAULT_REFERENCE)))?;
        let solved = SolvedCamera::load(Path::new(cam_path))?;
        let (rows, block, img) = match_block(&input, &reference, &solved, &eval)?;
        evaluation::add_rows(&mut eval, rows, "match", block);
        matched_img = Some(img);
    } else {
        eval.json["match"] = json!({ "note": "no reference camera given (`camera`), so nothing is matched" });
    }
    let view_size = p.ranged("view_size", 256, 2048)?.unwrap_or(1024) as u32;
    let rendered = sheet::render_all(&input, &eval, view_size);
    let mut files = Vec::new();
    for (name, cam, im) in rendered.views.iter().chain(rendered.figure.iter()) {
        let clay = if name.starts_with("figure") { im.clay.clone() } else { sheet::annotate(&im.clay, im.clay.width, cam, &im.zbuf, &eval, im.clay.width) };
        for (pass, img) in [
            ("clay", &im.clay),
            ("marked", &clay),
            ("planes", &im.planes),
            ("curvature", &im.curvature),
            ("depth", &im.depth),
            ("silhouette", &im.silhouette),
            ("reflection", &im.reflection),
        ] {
            if name.starts_with("figure") && pass == "marked" {
                continue;
            }
            let path = dir.join("views").join(format!("{name}-{pass}.png"));
            save_png(img, &path)?;
            files.push(path.display().to_string());
        }
    }
    if let Some(img) = &matched_img {
        let path = dir.join("views").join("matched-clay.png");
        save_png(img, &path)?;
        files.push(path.display().to_string());
    }
    let sheet_img = sheet::sheet(&eval, &rendered, matched_img.as_ref().map(|i| ("matched view: reference outline green", i)), panel)?;
    let sheet_path = dir.join("sheet.png");
    let sheet_hash = save_png(&sheet_img, &sheet_path)?;
    let passes = sheet::passes_sheet(&rendered, 256)?;
    save_png(&passes, &dir.join("passes.png"))?;
    let table = sheet::table_panel(&eval, 1600);
    save_png(&table, &dir.join("table.png"))?;
    if let Some((bdir, base)) = &baseline {
        let (block, img) = baseline_block(&eval, base, bdir, &rendered, panel)?;
        eval.json["baseline"] = block;
        save_png(&img, &dir.join("baseline.png"))?;
        files.push(dir.join("baseline.png").display().to_string());
    }
    let json_path = dir.join("evaluation.json");
    write_atomic(&json_path, serde_json::to_string_pretty(&eval.json)?.as_bytes())?;
    Ok(json!({
        "out": dir.display().to_string(),
        "evaluation": json_path.display().to_string(),
        "sheet": sheet_path.display().to_string(),
        "sheet_hash": sheet_hash,
        "passes": dir.join("passes.png").display().to_string(),
        "table": dir.join("table.png").display().to_string(),
        "views": files,
        "creature": creature,
        "summary": eval.json["summary"],
    }))
}

fn compare_forms(_session: &mut Session, p: &Params) -> Result<Value> {
    let dirs = p.list("dirs").unwrap_or_default();
    if dirs.is_empty() {
        return Err(super::reference_cmds::invalid("no evaluation directories given", "dirs", "name the `eval form` output directories, comma separated"));
    }
    let panel = p.ranged("size", 256, 1024)?.unwrap_or(512) as u32;
    let mut columns = Vec::new();
    let mut labels = Vec::new();
    for d in &dirs {
        let dir = PathBuf::from(d);
        let j = read_json(&dir.join("evaluation.json"))?;
        labels.push(j["label"].clone());
        let mut tiles = Vec::new();
        for v in ["three_quarter", "front", "side"] {
            let img = load_png(&dir.join("views").join(format!("{v}-marked.png")))
                .map(|i| sheet::resize(&i, panel, panel))
                .unwrap_or_else(|| TextureImage::new(panel, panel));
            tiles.push(img);
        }
        // Summary and the gated coherence rows.
        let mut lines = sheet::summary_lines(&j);
        lines.push((String::new(), [0; 4]));
        for r in j["rows"].as_array().into_iter().flatten().filter(|r| {
            let k = r["key"].as_str().unwrap_or("");
            ((r["gate"] == "attached" || r["gate"] == "integrated") && !k.ends_with("band_width_fu") && !k.ends_with("valley_fu") && !k.contains(".right."))
                || (r["gate"] == "validity" && r["pass"] == false)
        }) {
            let pass = r["pass"].as_bool();
            let colour = match pass {
                Some(true) => [90, 210, 110, 255],
                Some(false) => [255, 90, 80, 255],
                None => [150, 155, 165, 255],
            };
            let key = r["key"].as_str().unwrap_or("").to_uppercase();
            let key: String = if key.len() > 34 { key[key.len() - 34..].to_string() } else { key };
            lines.push((format!("{key:<34} {:>7}", r["value"].as_f64().map_or("-".into(), |v| format!("{v:.3}"))), colour));
        }
        let text = sheet::text_block(&lines, panel, 1);
        let h = tiles.iter().map(|t| t.height).sum::<u32>() + text.height;
        let mut col = TextureImage::new(panel, h);
        fill(&mut col, [24, 26, 30, 255]);
        let mut y = 0;
        for t in &tiles {
            blit(&mut col, t, 0, y);
            y += t.height;
        }
        blit(&mut col, &text, 0, y);
        columns.push(col);
    }
    let gap = 8;
    let h = columns.iter().map(|c| c.height).max().unwrap_or(1) + 30;
    let w = columns.iter().map(|c| c.width + gap).sum::<u32>() + gap;
    let mut out = TextureImage::new(w, h);
    fill(&mut out, [24, 26, 30, 255]);
    draw_text(&mut out, 8, 8, "FORM EVALUATIONS SIDE BY SIDE (VIEWS: THREE QUARTER, FRONT, SIDE, MARKERS AS ON EACH SHEET)", 2, [225, 228, 235, 255]);
    let mut x = gap;
    for c in &columns {
        blit(&mut out, c, x, 30);
        x += c.width + gap;
    }
    let path = PathBuf::from(p.need("out")?);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let hash = save_png(&out, &path)?;
    Ok(json!({ "out": path.display().to_string(), "png_hash": hash, "labels": labels }))
}

pub fn specs() -> Vec<CommandSpec> {
    let mut form_params = vec![opt("creature", Ty::Path, "Creature to evaluate: a creature .json file or a session handle. Give this or `fixture`.")];
    form_params.extend([
        opt("fixture", Ty::Enum(FIXTURES), "Evaluate a calibration fixture instead of a creature: `disconnected` (a head of merely placed parts: skull, half-sunk eyeballs, a muzzle ellipsoid, a nose ball)."),
        req("out", Ty::Path, "Directory to write into (created if missing): `evaluation.json`, `sheet.png`, `table.png`, `passes.png`, `views/<view>-<pass>.png` (passes clay, marked, planes, curvature, reflection, depth, silhouette), and `baseline.png` with `baseline`."),
        def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
        opt("tick", Ty::U64, "Developmental tick, as in `capture`."),
        opt("label", Ty::Str, "Name used in titles (default: species, seed and tick)."),
        opt("camera", Ty::Path, "A solved reference camera (`reference fit`): adds the matched view and the `match` block."),
        def("reference", Ty::Path, DEFAULT_REFERENCE, "Reference annotation file the camera was solved against."),
        opt("baseline", Ty::Path, "An earlier `eval form` output directory: its cameras are reused and `baseline.png` and per-row deltas are written."),
        def("size", Ty::U64, "512", "Side of each panel of `sheet.png` in pixels (256..1024)."),
        def("view_size", Ty::U64, "1024", "Side of each view render in `views/` in pixels (256..2048)."),
        def("silhouette_px", Ty::U64, "1024", "Side of the masks the outline measures are read on (256..4096)."),
        art_param(),
    ]);
    let _ = creature_param;
    vec![
        CommandSpec::new(
            "eval.form",
            "Evaluate a head's form (docs/sculptural-anatomy.md section 8): validity (mesh defects, folds outside declared creases, skin inside an eyeball), coherence as attached (one skin, eye enclosure and proud depth, junction band width, normal jump and valley, intersection creases, declared crease seams) and integrated (tangent continuity, outline notches) and, with a reference camera, match; a class (invalid, disconnected, incoherent, coherent_different, coherent_matching) and a coherence score. Fixed head views in the head frame (front, side, top orthographic; three-quarter, elevated perspective) and figure views rendered on the CPU with neutral clay, planes, curvature, reflection, depth and silhouette; one `sheet.png` with markers and the table of checks; `evaluation.json` with every number, its definition and the thresholds table. Works for any creature with a head, or a calibration fixture; no GPU.",
            form_params,
            "`out`, `evaluation` (path of evaluation.json: `schema`, `summary` {class, verdict, checks, validity, coherence {score, check_scores, failing}, match}, `validity`, `coherence` {assembly, undeclared_sharpness, enclosure, junctions, crease_seams, silhouettes, depth}, `match`, `rows` [{key, value, band, unit, gate, pass}], `thresholds`, `views` (cameras), `not_present`, `baseline`), `sheet`, `table`, `passes`, `views` (files), `summary`.",
            form,
        )
        .needs_one_of(&[&["creature", "fixture"]]),
        CommandSpec::new(
            "eval.form_compare",
            "Lay several `eval form` outputs side by side in one PNG: three marked views and the summary block with the coherence rows of each.",
            vec![req("dirs", Ty::List, "`eval form` output directories, comma separated, in column order."), req("out", Ty::Path, "PNG to write."), def("size", Ty::U64, "512", "Panel side in pixels (256..1024).")],
            "`out`, `png_hash`, `labels`.",
            compare_forms,
        ),
    ]
}
