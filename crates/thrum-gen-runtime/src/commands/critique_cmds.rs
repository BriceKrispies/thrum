//! `critique`: the deterministic critique of one creature (docs/design-ir.md, section 10).
//!
//! The critique runs against the creature's resolved `CreatureDesign` (revisions applied). Besides
//! the mesh, silhouette and deformation validators it runs the relation validators and the module
//! validators on the realized anatomy and the surface checks on the baked textures, and reports
//! each group in `validators`. With `against <reference image>` it does not judge the image: it
//! writes side-by-side sheets (reference, beauty render, clay render at a standard view) for a
//! person or a vision-capable reviewer to turn into observations.

use super::capture_cmds::{body_view_frame, body_view_names, camera};
use super::handlers::{creature_param, quality, summary, texture_size, QUALITIES};
use super::render_cmds::{at_tick, save_png};
use super::{art_param, def, opt, with_call_art, CommandSpec, Params, Ty};
use crate::critique::deform::measure_poses;
use crate::critique::design::{default_profile, design_from_parts, Who};
use crate::critique::visual::{measure_views, render_views, DEFAULT_SIZE, DEFAULT_VIEWS};
use crate::critique::{assemble, observe_json, prepare};
use crate::image::{contact_sheet, Tile};
use crate::session::{RenderOptions, SceneItem, Session};
use crate::synth::{SynthOptions, Synthesizer};
use serde_json::{json, Value};
use std::path::Path;
use thrum_gen_core::{AnimationRequest, CreatureDocument, OntogenError, Result, TextureImage};
use thrum_gen_design::{CreatureDesign, CritiqueReport, Finding};
use thrum_gen_render::{Background, LightingPreset, RenderPassKind};

fn critique(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| critique_inner(s, p))
}

fn critique_inner(session: &mut Session, p: &Params) -> Result<Value> {
    let all: Vec<&str> = body_view_names().collect();
    let views: Vec<String> = match p.list("views") {
        Some(v) if !v.is_empty() => v,
        _ => DEFAULT_VIEWS.iter().map(|s| s.to_string()).collect(),
    };
    for v in &views {
        if !all.contains(&v.as_str()) {
            return Err(OntogenError::new("command.invalid_param", format!("unknown view `{v}`")).subject("views").hint(format!("views: {}", all.join(", "))));
        }
    }
    let observations = match p.str("observations") {
        Some(path) => {
            let text =
                std::fs::read_to_string(path).map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{path}`: {e}")).subject("observations"))?;
            let value: Value = serde_json::from_str(&text)
                .map_err(|e| OntogenError::new("command.invalid_param", format!("`{path}` is not JSON: {e}")).subject("observations"))?;
            Some(value)
        }
        None => None,
    };
    let doc = at_tick(session.load_creature(p.need("creature")?)?, p.u64("tick"))?;
    let size = (p.ranged("width", 16, 4096)?.map_or(DEFAULT_SIZE.0, |v| v as u32), p.ranged("height", 16, 4096)?.map_or(DEFAULT_SIZE.1, |v| v as u32));
    let synth = SynthOptions::new(quality(p), texture_size(p)?);
    let against = match p.str("against") {
        Some(path) => {
            if p.str("out").is_none() {
                return Err(OntogenError::new("command.missing_param", "`against` writes comparison sheets, so it needs `out`")
                    .subject("out")
                    .hint("give `out` a directory for the sheets"));
            }
            let bytes = std::fs::read(path).map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{path}`: {e}")).subject("against"))?;
            Some((path.to_string(), thrum_gen_export::decode_png(&bytes).map_err(|e| e.subject("against"))?))
        }
        None => None,
    };
    let against_view = p.str("against_view").unwrap_or("three-quarter-front").to_string();
    if against.is_some() && !all.contains(&against_view.as_str()) {
        return Err(OntogenError::new("command.invalid_param", format!("unknown view `{against_view}`"))
            .subject("against_view")
            .hint(format!("views: {}", all.join(", "))));
    }
    let art = session.synth.synthesize(&doc, synth)?;
    let mesh = &art.geometry.mesh;
    let who = Who {
        species: doc.species.id.clone(),
        species_revision: doc.species.revision,
        creature_id: doc.creature_id.clone(),
        seed: doc.seed,
        tick: doc.development.tick,
    };
    let design: &CreatureDesign = &art.design;
    let prepared = prepare(mesh, &who, Some(design))?;

    let (measures, images) = if p.bool_or("visual", true) {
        let images = render_views(session, &doc, (art.geometry.report.bounds_min, art.geometry.report.bounds_max), &views, size, synth)?;
        (measure_views(&images, &mesh.part_ids), images)
    } else {
        (Vec::new(), Vec::new())
    };
    let (poses, skipped) = if p.bool_or("deformation", true) { measure_poses(&art, &prepared.pairs)? } else { (Vec::new(), Vec::new()) };
    let (report, pose_summaries) = assemble(&prepared, &measures, &poses)?;

    // The design's own validators on the realized anatomy, and the surface checks on the textures.
    let relations = thrum_gen_anatomy::validate_relations(design, &art.geometry.graph);
    let modules = thrum_gen_anatomy::validate_modules(design, &art.geometry.graph);
    let surface = thrum_gen_material::surface_findings(&Synthesizer::material_context(&doc, &art), mesh, &art.textures);
    let mut all_findings: Vec<Finding> = report.deterministic;
    all_findings.extend(relations.iter().cloned());
    all_findings.extend(modules.iter().cloned());
    all_findings.extend(surface.iter().cloned());
    let mut report = CritiqueReport::new(report.design, all_findings);
    if let Some(value) = observations {
        // Observations may name design parts or parts of the mesh's part table.
        let mut observable = design.clone();
        let table = design_from_parts(&mesh.part_ids, &who, &default_profile()?)?;
        for (id, part) in table.design.plan.parts {
            observable.plan.parts.entry(id).or_insert(part);
        }
        observe_json(&mut report, &observable, value)?;
    }

    let mut files = Vec::new();
    if let Some(out) = p.str("out") {
        for image in &images {
            for (pass, img) in [("silhouette", &image.silhouette), ("semantic", &image.semantic)] {
                let file = format!("{pass}-{}.png", image.view);
                save_png(img, &Path::new(out).join(&file))?;
                files.push(file);
            }
        }
    }

    let mut comparison = Vec::new();
    if let (Some((reference_path, reference)), Some(out)) = (&against, p.str("out")) {
        let bounds = (art.geometry.report.bounds_min, art.geometry.report.bounds_max);
        for (file, path) in comparison_sheets(session, &doc, bounds, synth, reference, reference_path, &against_view, Path::new(out))? {
            files.push(file);
            comparison.push(path);
        }
    }

    let counts = report.counts_by_category();
    let mut result = serde_json::to_value(&report)?;
    if let Value::Object(map) = &mut result {
        let a = &prepared.analysis;
        map.insert("creature".into(), summary(&doc));
        map.insert("geometry_hash".into(), json!(art.geometry.geometry_hash));
        map.insert("counts".into(), serde_json::to_value(counts)?);
        map.insert("views".into(), serde_json::to_value(&measures)?);
        map.insert(
            "measurements".into(),
            json!({
                "diagonal": a.diagonal, "total_area": a.total_area, "edge_density": a.edge_density, "parts": a.parts, "seams": a.seams,
                "intersections": a.intersections, "attachments": a.attachments, "pairs_tested": a.pairs_tested, "truncated": a.truncated,
            }),
        );
        map.insert("poses".into(), serde_json::to_value(&pose_summaries)?);
        map.insert("skipped_poses".into(), json!(skipped));
        map.insert("unmapped_parts".into(), json!(prepared.table.unmapped));
        map.insert("evidence".into(), json!({ "out": p.str("out"), "files": files }));
        map.insert(
            "validators".into(),
            json!({ "relations": relations, "modules": modules, "surface": surface,
                "counts": { "relations": relations.len(), "modules": modules.len(), "surface": surface.len() } }),
        );
        map.insert(
            "design".into(),
            json!({ "hash": design.hash()?, "profile": design.profile, "revision_head": art.revision_head, "parts": design.plan.parts.len(),
                "relations": design.plan.relations.len() }),
        );
        map.insert(
            "comparison".into(),
            json!({ "against": against.as_ref().map(|a| &a.0), "view": against.as_ref().map(|_| &against_view), "sheets": comparison,
                "note": against.as_ref().map(|_| "the sheets are evidence for observations (critique --observations); the critique does not judge the reference image") }),
        );
    }
    Ok(result)
}

/// Fit `image` inside `w` x `h` (box-filtered, aspect kept, centred on `background`).
fn fit(image: &TextureImage, w: u32, h: u32, background: [u8; 4]) -> TextureImage {
    let mut out = TextureImage::new(w, h);
    crate::image::fill(&mut out, background);
    if image.width == 0 || image.height == 0 {
        return out;
    }
    let scale = (w as f32 / image.width as f32).min(h as f32 / image.height as f32);
    let (tw, th) = (((image.width as f32 * scale).round() as u32).clamp(1, w), ((image.height as f32 * scale).round() as u32).clamp(1, h));
    let (ox, oy) = ((w - tw) / 2, (h - th) / 2);
    for y in 0..th {
        let (sy0, sy1) = ((y as f32 / scale) as u32, (((y + 1) as f32 / scale).ceil() as u32).min(image.height));
        for x in 0..tw {
            let (sx0, sx1) = ((x as f32 / scale) as u32, (((x + 1) as f32 / scale).ceil() as u32).min(image.width));
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in sy0..sy1.max(sy0 + 1).min(image.height) {
                for sx in sx0..sx1.max(sx0 + 1).min(image.width) {
                    let i = ((sy * image.width + sx) * 4) as usize;
                    for (a, v) in acc.iter_mut().zip(&image.rgba[i..i + 4]) {
                        *a += u32::from(*v);
                    }
                    n += 1;
                }
            }
            let o = (((oy + y) * w + ox + x) * 4) as usize;
            for (dst, a) in out.rgba[o..o + 4].iter_mut().zip(acc) {
                *dst = (a / n.max(1)) as u8;
            }
        }
    }
    out
}

/// Side-by-side comparison sheets: the reference next to the creature's beauty render and its
/// clay render at the body view `view`. Returns `(file name, path)` of each file written.
#[allow(clippy::too_many_arguments)]
fn comparison_sheets(
    session: &mut Session,
    doc: &CreatureDocument,
    bounds: ([f32; 3], [f32; 3]),
    synth: SynthOptions,
    reference: &TextureImage,
    reference_path: &str,
    view: &str,
    out: &Path,
) -> Result<Vec<(String, String)>> {
    const SIZE: u32 = 512;
    let frame = body_view_frame(bounds.0, bounds.1, view)
        .ok_or_else(|| OntogenError::new("command.invalid_param", format!("unknown view `{view}`")).subject("against_view"))?;
    let mut shoot = |clay: bool| -> Result<TextureImage> {
        let mut o = RenderOptions { camera: camera(&frame), width: SIZE, height: SIZE, pass: RenderPassKind::Beauty, clay, ..RenderOptions::default() };
        o.lighting = LightingPreset::Studio;
        o.background = Background::Studio;
        o.quality = synth.quality;
        o.texture_size = synth.texture_size.max(512);
        let item = SceneItem { doc, animation: AnimationRequest::default(), offset: [0.0; 3], highlight_bone: None };
        Ok(session.render(&[item], &o)?.0)
    };
    let beauty = shoot(false)?;
    let clay = shoot(true)?;
    let fitted = fit(reference, SIZE, SIZE, [126, 126, 141, 255]);
    let mut written = Vec::new();
    let mut save = |name: String, image: &TextureImage| -> Result<()> {
        let path = out.join(&name);
        save_png(image, &path)?;
        written.push((name, path.display().to_string()));
        Ok(())
    };
    let reference_name = Path::new(reference_path).file_name().map_or_else(|| "reference".to_string(), |n| n.to_string_lossy().into_owned());
    let sheet = contact_sheet(
        &[
            Tile { image: fitted, label: format!("reference {reference_name}") },
            Tile { image: beauty.clone(), label: format!("beauty {view}") },
            Tile { image: clay.clone(), label: format!("clay {view}") },
        ],
        3,
        &format!("{} vs {reference_name}", doc.creature_id),
    )?;
    save(format!("compare-{view}.png"), &sheet)?;
    save(format!("beauty-{view}.png"), &beauty)?;
    save(format!("clay-{view}.png"), &clay)?;
    Ok(written)
}

pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec::new(
        "critique",
        "Deterministic critique of a creature: measure its mesh parts, silhouette views and deformation poses and turn the measurements into findings with stable issue ids; merge outside observations into a separate list.",
        vec![
            creature_param(),
            def("views", Ty::List, "front,left,top", "Views to render for the silhouette checks, from the capture command's body views: front, rear, left, right, three-quarter-front, three-quarter-rear, top. The side-view checks (negative spaces, lobes, legs) need `left`."),
            opt("out", Ty::Path, "Directory to write the evidence renders (`silhouette-<view>.png`, `semantic-<view>.png`) into (created if missing). Omit to write nothing."),
            opt("observations", Ty::Path, "JSON file with one observation or an array of them (schema `ontogen.observation/1`), about parts of this creature's part table or about the design. Validated and merged into the `observations` list; one unacceptable observation rejects the whole file."),
            def("visual", Ty::Bool, "true", "Render the views and run the silhouette checks (needs a GPU adapter). False skips category A."),
            def("deformation", Ty::Bool, "true", "Skin the mesh over the pose set (walk in four phases, sit, rest, happiness, anger) and run the deformation checks. False skips category F."),
            opt("width", Ty::U64, "Width of the view renders (16..4096). Default 480."),
            opt("height", Ty::U64, "Height of the view renders (16..4096). Default 400."),
            def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."),
            def("texture_size", Ty::U64, "64", "Baked texture size (16..4096); the critique reads no colours."),
            opt("tick", Ty::U64, "Developmental tick to critique: earlier than now rewinds, later advances (in memory only)."),
            opt("against", Ty::Path, "A reference image (PNG), e.g. examples/reference/dog-target.png. The critique does not judge it: it writes side-by-side sheets (`compare-<view>.png`: the reference, the creature's beauty render and its clay render at `against_view`) into `out` and returns their paths, as evidence for observations. Needs `out` and a GPU adapter."),
            def("against_view", Ty::Str, "three-quarter-front", "Body view the comparison renders use (the capture command's body views: front, rear, left, right, three-quarter-front, three-quarter-rear, top); pick the one closest to the reference."),
            art_param(),
        ],
        "A `CritiqueReport` (`design` hash, `deterministic` findings sorted by issue id, `observations` in their own list) with these extra keys: `creature`, `geometry_hash`, `counts` (per category: [deterministic, observations]), `views` (per-view silhouette measurements: area, hull ratio, holes, per-part visibility), `measurements` (per-part geometry, seams, intersections, attachments), `poses` (per-pose summary), `skipped_poses`, `unmapped_parts`, `evidence` (`out` and `files`), `validators` {relations, modules, surface: the findings of the relation validators, the construction-module validators and the surface checks (also in `deterministic`), counts}, `design` {hash, profile, revision_head, parts, relations} (the resolved design the critique ran against), `comparison` {against, view, sheets: paths of the files written, note}.",
        critique,
    )
    .gpu()]
}
