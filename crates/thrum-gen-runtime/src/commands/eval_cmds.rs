//! The evaluation harness commands (`eval.*`) and quality control (`qc`). All are headless; the
//! `eval.*` commands need a Vulkan adapter, `qc` only for its visual group.

use super::handlers::{creature_param, quality, summary, QUALITIES};
use super::render_cmds::parse_seeds;
use super::{art_param, def, opt, req, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::eval;
use crate::qc::{self, QcOptions};
use crate::session::{write_atomic, Session};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use thrum_gen_core::{CreatureDocument, OntogenError, Result};

fn size_param() -> ParamSpec {
    def("size", Ty::U64, "256", "Side of every square tile in pixels (32..1024).")
}

fn quality_param() -> ParamSpec {
    def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level.")
}

fn sheet_out() -> ParamSpec {
    req("out", Ty::Path, "Contact-sheet PNG to write.")
}

fn tile_size(p: &Params) -> Result<u32> {
    Ok(p.ranged("size", 32, 1024)?.unwrap_or(256) as u32)
}

fn load(session: &mut Session, p: &Params) -> Result<CreatureDocument> {
    session.load_creature(p.need("creature")?)
}

fn eval_diagnostics(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = load(s, p)?;
        eval::diagnostics(s, &doc, p.need("out")?, tile_size(p)?, quality(p))
    })
}

fn eval_expressions(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = load(s, p)?;
        eval::expressions(s, &doc, p.need("out")?, tile_size(p)?, quality(p))
    })
}

fn eval_motion(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = load(s, p)?;
        let animations = p.list("animations");
        eval::motion(s, &doc, p.need("out")?, tile_size(p)?, quality(p), animations.as_deref())
    })
}

fn eval_development(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = load(s, p)?;
        eval::development(s, &doc, p.need("out")?, tile_size(p)?, quality(p))
    })
}

fn eval_compare(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let refs = p.list("creatures").unwrap_or_default();
        if refs.len() < 2 || refs.len() > 16 {
            return Err(OntogenError::new("command.invalid_param", "`creatures` needs between two and 16 creatures").subject("creatures"));
        }
        let docs: Vec<CreatureDocument> = refs.iter().map(|r| s.load_creature(r)).collect::<Result<_>>()?;
        let labels = p
            .list("labels")
            .unwrap_or_else(|| docs.iter().map(|d| format!("{} t{}", d.creature_id.chars().take(10).collect::<String>(), d.development.tick)).collect());
        eval::compare(s, &docs, &labels, p.need("out")?, tile_size(p)?, quality(p))
    })
}

fn numbers_of(p: &Params, name: &str) -> Result<Vec<u64>> {
    p.list(name)
        .unwrap_or_default()
        .iter()
        .map(|t| {
            t.trim()
                .parse::<u64>()
                .map_err(|_| OntogenError::new("command.invalid_param", format!("`{name}` entry `{t}` is not a non-negative integer")).subject(name))
        })
        .collect()
}

fn eval_gallery(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let seeds = parse_seeds(p.need("seeds")?)?;
        if seeds.len() > 64 {
            return Err(OntogenError::new("command.invalid_param", "a gallery shows at most 64 creatures").subject("seeds"));
        }
        let ticks = numbers_of(p, "ticks")?;
        let histories = p.list("histories").unwrap_or_default();
        let creatures = eval::gallery_creatures(s, p.need("species")?, &seeds, &ticks, &histories)?;
        let columns = match p.ranged("columns", 1, 64)? {
            Some(c) => c as u32,
            None => (creatures.len() as f64).sqrt().ceil().clamp(1.0, 64.0) as u32,
        };
        eval::gallery(s, &creatures, columns, p.need("out")?, tile_size(p)?, quality(p), p.flag("shared_scale"))
    })
}

fn qc_command(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = load(s, p)?;
        let opts = QcOptions { quality: quality(p), size: tile_size(p)?, render: p.bool_or("render", true) };
        let report = qc::run(s, &doc, &opts)?;
        let mut value = serde_json::to_value(&report)?;
        value["creature"] = summary(&doc);
        Ok(value)
    })
}

// ---------------------------------------------------------------------- eval.all

fn advance(session: &mut Session, creature: &str, ticks: u64) -> Result<String> {
    let r = super::run(session, "advance", json!({ "creature": creature, "ticks": ticks }))?;
    Ok(r["handle"].as_str().unwrap_or_default().to_string())
}

fn handle_of(result: &Value) -> String {
    result["handle"].as_str().unwrap_or_default().to_string()
}

fn eval_all(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let small = p.str("scale") == Some("small");
        // `small` is for tests and smoke runs: tiny tiles, few gallery creatures, low quality, small textures.
        let size = if small { 48 } else { tile_size(p)? };
        let q = if small { "low".to_string() } else { p.str("quality").unwrap_or("medium").to_string() };
        let (quad_seeds, biped_seeds, gallery_columns, export_texture) = if small { ("1..6", "1..4", 3, 64) } else { ("1..24", "1..12", 6, 512) };
        let previous_texture = s.eval_texture_size;
        s.eval_texture_size = if small { 64 } else { previous_texture };
        let result = eval_all_run(s, p, &dir_args(p)?, size, &q, quad_seeds, biped_seeds, gallery_columns, export_texture);
        s.eval_texture_size = previous_texture;
        result
    })
}

type DirArgs = (PathBuf, PathBuf);

fn dir_args(p: &Params) -> Result<DirArgs> {
    Ok((PathBuf::from(p.need("out_dir")?), PathBuf::from(p.str("events_dir").unwrap_or("assets/gen/events"))))
}

#[allow(clippy::too_many_arguments)]
fn eval_all_run(
    s: &mut Session,
    p: &Params,
    dirs: &DirArgs,
    size: u32,
    q: &str,
    quad_seeds: &str,
    biped_seeds: &str,
    gallery_columns: u32,
    export_texture: u32,
) -> Result<Value> {
    {
        let (dir, events) = (dirs.0.clone(), dirs.1.clone());
        let q = q.to_string();
        let seed = p.u64("seed").unwrap_or(42);
        for needed in ["swimming.json", "cold.json", "highland.json"] {
            if !events.join(needed).is_file() {
                return Err(OntogenError::new("eval.missing_input", format!("`{}` was not found", events.join(needed).display()))
                    .hint("run from the repository root or pass `events_dir`"));
            }
        }
        std::fs::create_dir_all(&dir).map_err(|e| OntogenError::new("io.create_dir", format!("cannot create `{}`: {e}", dir.display())))?;
        let path = |name: &str| dir.join(name).display().to_string().replace('\\', "/");
        let ev = |name: &str| events.join(name).display().to_string().replace('\\', "/");
        let run = super::run;

        // The regression scenario: one seed, two developmental histories, advanced to the same adult tick.
        let genesis = handle_of(&run(s, "generate", json!({ "species": "quadruped", "seed": seed }))?);
        let aquatic = handle_of(&run(s, "event.apply", json!({ "creature": genesis, "input": ev("swimming.json") }))?);
        let aquatic = handle_of(&run(s, "event.apply", json!({ "creature": aquatic, "input": ev("cold.json") }))?);
        let branch = handle_of(&run(s, "branch", json!({ "creature": genesis, "label": "highland" }))?);
        let highland = handle_of(&run(s, "event.apply", json!({ "creature": branch, "input": ev("highland.json") }))?);
        let (doc_a, doc_b) = (s.load_creature(&aquatic)?, s.load_creature(&highland)?);
        let maturity = doc_a.inline_species()?.growth.maturity_tick;
        let target = doc_a.development.tick.max(doc_b.development.tick).max(maturity);
        let a = advance(s, &aquatic, target - doc_a.development.tick)?;
        let b = advance(s, &highland, target - doc_b.development.tick)?;

        let common = |extra: Value| {
            let mut v = json!({ "size": size, "quality": q });
            if let (Some(base), Some(more)) = (v.as_object_mut(), extra.as_object()) {
                for (k, x) in more {
                    base.insert(k.clone(), x.clone());
                }
            }
            v
        };
        let comparison = run(s, "eval.compare", common(json!({ "creatures": [a, b], "labels": ["aquatic+cold", "highland"], "out": path("comparison.png") })))?;
        let diag_a = run(s, "eval.diagnostics", common(json!({ "creature": a, "out": path("diagnostics-a.png") })))?;
        let diag_b = run(s, "eval.diagnostics", common(json!({ "creature": b, "out": path("diagnostics-b.png") })))?;
        let expressions = run(s, "eval.expressions", common(json!({ "creature": a, "out": path("expressions.png") })))?;
        let motion = run(s, "eval.motion", common(json!({ "creature": a, "out": path("motion.png") })))?;
        let development = run(s, "eval.development", common(json!({ "creature": a, "out": path("development.png") })))?;
        let histories = json!(["none", ev("swimming.json"), ev("cold.json"), ev("highland.json")]);
        let quad = run(
            s,
            "eval.gallery",
            common(json!({ "species": "quadruped", "seeds": quad_seeds, "ticks": ["0", "300", "600", "1000", "1500"],
            "histories": histories, "columns": gallery_columns, "out": path("gallery-quadruped.png") })),
        )?;
        let biped = run(
            s,
            "eval.gallery",
            common(json!({ "species": "biped", "seeds": biped_seeds, "ticks": ["0", "400", "1000", "1500"],
            "histories": histories, "columns": gallery_columns, "out": path("gallery-biped.png") })),
        )?;

        // The animated GLB of creature A, exported and validated.
        let glb_path = path("creature.glb");
        let exported = run(s, "export", json!({ "creature": a, "format": "glb", "out": glb_path, "quality": q, "texture_size": export_texture }))?;
        let validation = run(s, "validate", json!({ "glb": glb_path }))?;
        let glb_valid = validation["valid"] == json!(true);

        let qc_a = run(s, "qc", json!({ "creature": a, "quality": q, "size": size }))?;
        let qc_b = run(s, "qc", json!({ "creature": b, "quality": q, "size": size }))?;
        let qc_doc = json!({ "a": qc_a, "b": qc_b });
        write_atomic(Path::new(&path("qc.json")), thrum_gen_core::pretty_json(&qc_doc)?.as_bytes())?;

        let qc_ok = |v: &Value| v["passed"] == json!(true);
        let passed = glb_valid && qc_ok(&qc_a) && qc_ok(&qc_b);
        let summary_doc = json!({
            "scenario": "seed regression: two developmental histories of one seed, advanced to the same adult tick",
            "generator": thrum_gen_core::GENERATOR_VERSION,
            "seed": seed, "target_tick": target,
            "art": s.art_info(),
            "creatures": { "a": summary(&s.load_creature(&a)?), "b": summary(&s.load_creature(&b)?) },
            "files": ["comparison.png", "diagnostics-a.png", "diagnostics-b.png", "expressions.png", "motion.png", "development.png",
                "gallery-quadruped.png", "gallery-biped.png", "creature.glb", "qc.json", "summary.json"],
            "comparison": comparison, "diagnostics_a": diag_a, "diagnostics_b": diag_b, "expressions": expressions, "motion": motion,
            "development": development, "gallery_quadruped": quad, "gallery_biped": biped,
            "glb": { "valid": glb_valid, "export": exported, "validation": validation },
            "qc": { "a": { "passed": qc_a["passed"], "hard_failures": qc_a["hard_failures"], "warnings": qc_a["warnings"], "skipped": qc_a["skipped"] },
                    "b": { "passed": qc_b["passed"], "hard_failures": qc_b["hard_failures"], "warnings": qc_b["warnings"], "skipped": qc_b["skipped"] } },
            "passed": passed,
        });
        write_atomic(Path::new(&path("summary.json")), thrum_gen_core::pretty_json(&summary_doc)?.as_bytes())?;
        Ok(json!({ "out_dir": dir.display().to_string(), "summary": path("summary.json"), "passed": passed, "glb_valid": glb_valid,
            "qc": { "a": qc_a["passed"], "b": qc_b["passed"] }, "state_hashes": { "a": summary_doc["creatures"]["a"]["state_hash"], "b": summary_doc["creatures"]["b"]["state_hash"] },
            "target_tick": target, "files": summary_doc["files"] }))
    }
}

pub fn specs() -> Vec<CommandSpec> {
    let species_help = "Species: a built-in name (`quadruped`, `biped`), which always means the built-in; any other bare name is looked up as `<name>.json` in the species directories; a value ending in `.json` or containing `/` or `\\` is a file path.";
    let one = |extra: Vec<ParamSpec>| {
        let mut v = vec![creature_param(), sheet_out(), size_param(), quality_param()];
        v.extend(extra);
        v.push(art_param());
        v
    };
    vec![
        CommandSpec::new("eval.diagnostics", "One labelled diagnostics sheet: beauty views, silhouettes, structure (skeleton, masses, joint axes) and material regions (zones, tissue, albedo) at shared framing and lighting.",
          one(vec![]),
          "`out`, `png_hash`, `width`, `height`, `columns` (5), `rows` (4), `rows_detail` (row names and tile labels), `size`, `creature`, `art`.", eval_diagnostics).gpu().varying(),
        CommandSpec::new("eval.expressions", "A grid with one tile per emotion at full intensity in idle: head and shoulders (top row) and full body from the side (bottom row).",
          one(vec![]),
          "`out`, `png_hash`, `width`, `height`, `columns` (8), `rows` (2), `emotions`, `intensity`, `size`, `creature`, `art`.", eval_expressions).gpu().varying(),
        CommandSpec::new("eval.motion", "Six evenly spaced frames across one cycle of idle, walk, trot (if supported), run, turn and the reactions curiosity, fear and happiness, from the side with ground contacts drawn, plus the motion report of every animation.",
          one(vec![opt("animations", Ty::List, "Rows to show instead of the defaults: animation names the creature supports and emotion names (a reaction row: idle with that emotion).")]),
          "`out`, `png_hash`, `width`, `height`, `columns` (6), `rows`, `frames_per_row`, `rows_detail` (animation, emotion, duration, frame times, report), `motion_reports`, `skipped`, `creature`, `art`.", eval_motion).gpu().varying(),
        CommandSpec::new("eval.development", "The creature at each life stage it has reached (side and three-quarter) at one scale, labelled with tick, stage and milestones.",
          one(vec![]),
          "`out`, `png_hash`, `width`, `height`, `columns` (one per state), `rows` (2), `states` (label, tick, stage, growth, milestones, state hash, height), `shared_bounds`, `size`, `creature`, `art`.", eval_development).gpu().varying(),
        CommandSpec::new("eval.compare", "Compare creatures at one scale (rows: three-quarter, side, silhouette side, zones side) with a JSON diff of phenotype, structures, body metrics, personality and gait against the first.",
          vec![req("creatures", Ty::List, "Creatures to compare (two to 16); the first is the reference of the diffs."), opt("labels", Ty::List, "Label per creature."),
               sheet_out(), size_param(), quality_param(), art_param()],
          "`out`, `png_hash`, `width`, `height`, `columns` (one per creature), `rows` (4), `diffs`: per creature {diff: {differs, phenotype, structures, body_metrics, personality, gait}}, `differs`, `creatures`, `labels`, `art`.", eval_compare).gpu().varying(),
        CommandSpec::new("eval.gallery", "A multi-seed sheet with histories and stages mixed round-robin; labels carry seed, shape families and history; the JSON has silhouette descriptors and diversity metrics.",
          vec![req("species", Ty::Str, species_help), req("seeds", Ty::Str, "Seed range `a..b` (inclusive) or comma-separated list (at most 64)."),
               opt("ticks", Ty::List, "Ticks to advance each creature to, applied round-robin (comma-separated whole numbers)."),
               opt("histories", Ty::List, "Event files applied round-robin; `none` (or empty) leaves a creature without history."),
               opt("columns", Ty::U64, "Sheet columns (1..64); default: the square root of the count, rounded up."),
               def("shared_scale", Ty::Bool, "false", "Frame every creature with the same bounds so sizes are comparable."),
               sheet_out(), size_param(), quality_param(), art_param()],
          "`out`, `png_hash`, `width`, `height`, `columns`, `rows`, `creatures` (seed, id, hash, stage, history, shape families, palette, silhouette measurements, descriptor), `diversity` (min/mean pairwise distance, near_duplicates, outliers, distinct_shape_family_pairs, distinct_palettes), `art`.", eval_gallery).gpu().varying(),
        CommandSpec::new("eval.all", "Run the whole regression set for seed 42: the quadruped with swimming and cold versus a highland branch at the same adult tick, with every sheet, an animated GLB, qc.json and summary.json.",
          vec![req("out_dir", Ty::Path, "Directory for comparison.png, diagnostics-a.png, diagnostics-b.png, expressions.png, motion.png, development.png, gallery-quadruped.png, gallery-biped.png, creature.glb, qc.json and summary.json."),
               def("seed", Ty::U64, "42", "Genesis seed of the scenario."), def("events_dir", Ty::Path, "assets/gen/events", "Directory holding swimming.json, cold.json and highland.json."),
               size_param(), quality_param(),
               def("scale", Ty::Enum(&["full", "small"]), "full", "`full`: the sizes of `size` and `quality`, 24 quadruped and 12 biped gallery creatures, 512 px export textures. `small`: 48 px tiles, low quality, 6 and 4 gallery creatures, 64 px textures; for tests and smoke runs."),
               art_param()],
          "`summary` (path), `passed` (the GLB validates and every QC hard constraint holds), `glb_valid`, `qc`, `state_hashes`, `target_tick`, `files`.", eval_all).gpu().varying(),
        CommandSpec::new("qc", "Quality-control a creature in five groups (structural, functional, visual, developmental, expressive): hard constraints that pass or fail, heuristics with ranges that only warn. Nothing is regenerated or repaired.",
          vec![creature_param(), quality_param(), size_param(),
               def("render", Ty::Bool, "true", "Let the visual group render silhouettes. When false, or when no Vulkan adapter exists, the visual group reports `skipped: no renderer`."),
               art_param()],
          "`passed` (no hard constraint failed), `groups` (name, status pass|fail|skipped, skipped reason, hard checks {id, passed, detail, subjects}, heuristics {id, value, range, status pass|warn, detail, subject}, notes, data), `hard_failures`, `warnings`, `skipped`, `art`, `creature`.", qc_command).varying(),
    ]
}
