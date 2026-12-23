//! `repertoire.show`, `repertoire.validate`, `repertoire.pin` and `repertoire.bake`
//! (docs/motion-api.md section 11.1). A repertoire is a plain document: no revision log, written by
//! hand or by `repertoire.pin`. The commands that run a performer are in `perform_cmds`.

use super::motion_support::{subject, tidy, write_text};
use super::pose_support::{analysis_options, prepare};
use super::{def, opt, req, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thrum_gen_behaviour::repertoire::requirements_reason;
use thrum_gen_behaviour::{bake_repertoire, check_repertoire, template_hash, BakeOptions, TemplateStore};
use thrum_gen_core::{Diagnostic, OntogenError, Result, Severity};
use thrum_gen_motion::{template_beats, validate_repertoire_with, Bind, BindSource, BindTarget, Capability, MotionTemplate, PerformanceRef, Repertoire};

// ------------------------------------------------------------------ reading

/// A repertoire file read from disk.
pub(crate) struct RepFile {
    pub path: String,
    /// Template paths are relative to this directory.
    pub dir: PathBuf,
    pub text: String,
    pub rep: Repertoire,
}

/// Read and parse the repertoire at `path`: `repertoire.read` or `repertoire.parse`.
pub(crate) fn read_repertoire(path: &str) -> Result<RepFile> {
    let text = std::fs::read_to_string(path).map_err(|e| OntogenError::new("repertoire.read", format!("cannot read `{path}`: {e}")).subject(path))?;
    let rep: Repertoire = serde_json::from_str(&text).map_err(|e| {
        OntogenError::new("repertoire.parse", format!("`{path}` is not an `ontogen.repertoire/1` document: {e}"))
            .subject(path)
            .hint("check field names and shapes against docs/performer.md section 3")
    })?;
    let dir = Path::new(path).parent().map(Path::to_path_buf).filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from("."));
    Ok(RepFile { path: path.to_string(), dir, text, rep })
}

/// Every file template of `rep` that can be read, and a `repertoire.performance` diagnostic for
/// each that cannot.
pub(crate) fn lenient_store(rep: &Repertoire, dir: &Path) -> (TemplateStore, Vec<Diagnostic>) {
    let mut store = TemplateStore::new();
    let mut bad = Vec::new();
    for cap in &rep.capabilities {
        for r in std::iter::once(&cap.performance).chain(cap.variants.iter().map(|v| &v.performance)) {
            let PerformanceRef::File { path, .. } = r else { continue };
            if store.get(path).is_some() {
                continue;
            }
            let loaded = std::fs::read_to_string(dir.join(path))
                .map_err(|e| e.to_string())
                .and_then(|t| thrum_gen_motion::from_json::<MotionTemplate>(&t).map_err(|e| e.message));
            match loaded {
                Ok(t) => {
                    if let Err(e) = store.insert(path.clone(), t) {
                        bad.push(Diagnostic::error("repertoire.performance", e.message).subject(cap.id.as_str()).subject(path.as_str()));
                    }
                }
                Err(m) => bad.push(
                    Diagnostic::error("repertoire.performance", format!("template `{path}` of `{}` cannot be used: {m}", cap.id))
                        .subject(cap.id.as_str())
                        .subject(path.as_str())
                        .hint("paths are relative to the repertoire file"),
                ),
            }
        }
    }
    (store, bad)
}

pub(crate) fn diag_json(d: &Diagnostic) -> Value {
    json!({ "code": d.code, "severity": d.severity, "capability": d.subjects.first(), "message": d.message, "subjects": d.subjects, "hint": d.hint })
}

fn param_specs() -> Vec<ParamSpec> {
    vec![req("repertoire", Ty::Path, "Repertoire document (`*.repertoire.json`).")]
}

fn creature_specs() -> Vec<ParamSpec> {
    vec![
        opt("creature", Ty::Path, "Creature to check the repertoire against: a creature .json file or a `mem:` handle."),
        opt("tick", Ty::U64, "Developmental tick of the creature."),
        super::art_param(),
    ]
}

// ------------------------------------------------------------------ show

fn bind_json(b: &Bind) -> Value {
    let from = match &b.from {
        BindSource::Manner { key, default } => json!({ "kind": "manner", "key": key, "default": default }),
        BindSource::DistanceToTarget {} => json!({ "kind": "distance_to_target" }),
        BindSource::BearingToTarget {} => json!({ "kind": "bearing_to_target" }),
        BindSource::Target {} => json!({ "kind": "target" }),
        BindSource::Constant { value } => json!({ "kind": "constant", "value": value }),
    };
    let to = match &b.to {
        BindTarget::Param { name } => json!({ "kind": "param", "name": name }),
        BindTarget::Slot { name } => json!({ "kind": "slot", "name": name }),
    };
    json!({ "from": from, "to": to, "scale": b.scale, "offset": b.offset, "clamp": b.clamp })
}

fn performance_json(r: &PerformanceRef, store: &TemplateStore, full: bool) -> Value {
    let (kind, path, hash, template, matches) = match r {
        PerformanceRef::Inline { template } => ("inline", None, template_hash(template).ok().map(|h| h.0), Some(template.as_ref()), true),
        PerformanceRef::File { path, hash } => {
            let t = store.get(path);
            let actual = t.and_then(|t| template_hash(t).ok()).map(|h| h.0);
            ("file", Some(path.as_str()), Some(hash.clone()), t, actual.as_deref() == Some(hash.as_str()))
        }
    };
    let mut v = json!({ "kind": kind, "ref": path, "hash": hash, "hash_matches": matches, "resolved": template.is_some() });
    if let Some(t) = template {
        v["slots"] = json!(t.slots.iter().map(|s| &s.name).collect::<Vec<_>>());
        v["beats"] = json!(template_beats(t));
        if full {
            v["params"] = json!(t.params.iter().map(|(n, d)| json!({ "name": n, "default": d.default, "min": d.min, "max": d.max })).collect::<Vec<_>>());
        }
    }
    v
}

fn capability_json(cap: &Capability, store: &TemplateStore, detail: &str, performable: Option<bool>) -> Value {
    let mut v = json!({ "id": cap.id, "serves": cap.serves, "slot": cap.slot, "bridge": cap.bridge });
    if let Some(p) = performable {
        v["performable"] = json!(p);
    }
    if detail == "summary" {
        return v;
    }
    v["priority"] = json!(cap.priority);
    v["protect"] = json!(cap.protect);
    v["pre"] = json!(cap.pre);
    v["effects"] = json!(cap.effects);
    v["binds"] = json!(cap.binds.iter().map(bind_json).collect::<Vec<_>>());
    v["phases"] = json!(cap.phases);
    v["variants"] = json!(cap.variants.len());
    v["performance"] = performance_json(&cap.performance, store, detail == "full");
    if detail == "full" {
        v["interrupt"] = json!(cap.interrupt);
        v["reached"] = json!(cap.reached);
        v["mask"] = json!(cap.mask);
        v["requires"] = json!(cap.requires);
        v["max_latency"] = json!(cap.max_latency);
        v["blend_in"] = json!(cap.blend_in);
        v["notes"] = json!(cap.notes);
        v["variant_refs"] = json!(cap
            .variants
            .iter()
            .map(|x| json!({ "weight": x.weight, "performance": performance_json(&x.performance, store, false) }))
            .collect::<Vec<_>>());
    }
    v
}

/// Whether the body can perform each capability, from the requirements of the capability and of its template.
fn performable(cap: &Capability, store: &TemplateStore, art: &thrum_gen_rig::Articulation) -> Option<String> {
    requirements_reason(cap, store.template_of(&cap.performance), art).map(|r| r.detail)
}

fn repertoire_show(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let f = read_repertoire(p.need("repertoire")?)?;
        let (store, _) = lenient_store(&f.rep, &f.dir);
        let prep = match p.str("creature") {
            Some(c) => Some(prepare(s, c, p.u64("tick"), analysis_options())?),
            None => None,
        };
        let one = p.str("capability");
        if let Some(id) = one {
            if !f.rep.capabilities.iter().any(|c| c.id == id) {
                let ids: Vec<String> = f.rep.capabilities.iter().map(|c| c.id.clone()).collect();
                return Err(OntogenError::new("repertoire.capability", format!("the repertoire has no capability `{id}`"))
                    .subject(id)
                    .hint(format!("capabilities: {}", ids.join(", "))));
            }
        }
        let detail = if one.is_some() { "full" } else { p.str("detail").unwrap_or("standard") };
        let limit = p.u64("limit").map_or(40, |l| l as usize);
        let mut degraded = Vec::new();
        let mut rows = Vec::new();
        let mut kinds: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for cap in &f.rep.capabilities {
            let can = prep.as_ref().map(|pr| performable(cap, &store, &pr.articulation));
            if let Some(Some(reason)) = &can {
                degraded.push(json!({ "capability": cap.id, "reason": reason }));
            }
            for k in &cap.serves {
                kinds.entry(k.clone()).or_default().push(cap.id.clone());
            }
            if one.is_none_or(|id| id == cap.id) {
                rows.push(capability_json(cap, &store, detail, can.map(|c| c.is_none())));
            }
        }
        let total = rows.len();
        rows.truncate(limit);
        let bridges: Vec<&str> = f.rep.capabilities.iter().filter(|c| c.bridge).map(|c| c.id.as_str()).collect();
        Ok(tidy(json!({
            "repertoire": { "id": f.rep.id, "document_hash": thrum_gen_core::hash_bytes(f.text.as_bytes()), "defaults": f.rep.defaults,
                "ref": f.path },
            "capabilities": rows,
            "kinds": kinds,
            "bridges": bridges,
            "degraded": degraded,
            "truncated": total - rows.len(),
        })))
    })
}

// ------------------------------------------------------------------ validate

fn repertoire_validate(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let f = read_repertoire(p.need("repertoire")?)?;
        let (store, mut diagnostics) = lenient_store(&f.rep, &f.dir);
        let prep = match p.str("creature") {
            Some(c) => Some(prepare(s, c, p.u64("tick"), analysis_options())?),
            None => None,
        };
        let found = match &prep {
            Some(pr) => check_repertoire(&f.rep, &store, &pr.articulation),
            None => validate_repertoire_with(&f.rep, &|path, hash| store.resolve(path, hash)),
        };
        diagnostics.extend(found);
        let valid = !diagnostics.iter().any(|d| d.severity == Severity::Error);
        let per_capability: Vec<Value> = f
            .rep
            .capabilities
            .iter()
            .map(|cap| {
                let issues: Vec<Value> =
                    diagnostics.iter().filter(|d| d.subjects.first().map(String::as_str) == Some(cap.id.as_str())).map(diag_json).collect();
                let mut row = json!({ "id": cap.id, "slot": cap.slot, "issues": issues });
                if let Some(pr) = &prep {
                    let reason = performable(cap, &store, &pr.articulation);
                    let masks_ok = !diagnostics.iter().any(|d| d.code == "perform.degraded" && d.subjects.first() == Some(&cap.id));
                    row["binds"] = json!(reason.is_none() && masks_ok);
                    row["reason"] = json!(reason);
                }
                row
            })
            .collect();
        Ok(tidy(json!({
            "valid": valid,
            "repertoire": f.rep.id,
            "capability_count": f.rep.capabilities.len(),
            "creature": p.str("creature"),
            "diagnostics": diagnostics.iter().map(diag_json).collect::<Vec<_>>(),
            "capabilities": per_capability,
            "degraded": diagnostics.iter().filter(|d| d.code == "perform.degraded").map(diag_json).collect::<Vec<_>>(),
        })))
    })
}

// ------------------------------------------------------------------ pin

fn repertoire_pin(_s: &mut Session, p: &Params) -> Result<Value> {
    let f = read_repertoire(p.need("repertoire")?)?;
    let store = TemplateStore::load(&f.rep, &f.dir)?;
    let mut pinned = Vec::new();
    for cap in &f.rep.capabilities {
        for r in std::iter::once(&cap.performance).chain(cap.variants.iter().map(|v| &v.performance)) {
            let PerformanceRef::File { path, hash } = r else { continue };
            let Some(t) = store.get(path) else {
                return Err(OntogenError::new("repertoire.performance", format!("template `{path}` of `{}` does not resolve", cap.id))
                    .subject(cap.id.as_str())
                    .subject(path.as_str()));
            };
            pinned.push(json!({ "capability": cap.id, "path": path, "before": hash, "after": template_hash(t)?.0 }));
        }
    }
    // Only the hash strings are replaced, so a file that is already pinned stays byte for byte as it was.
    let mut text = f.text.clone();
    for row in &pinned {
        let (before, after) = (row["before"].as_str().unwrap_or_default(), row["after"].as_str().unwrap_or_default());
        if before != after {
            text = text.replace(&format!("\"{before}\""), &format!("\"{after}\""));
        }
    }
    let changed = text != f.text;
    let target = p.str("out").unwrap_or(&f.path).to_string();
    let written = !p.flag("dry") && (changed || target != f.path);
    if written {
        write_text(&target, &text)?;
    }
    Ok(json!({
        "pinned": pinned,
        "changed": pinned.iter().filter(|r| r["before"] != r["after"]).count(),
        "out": target,
        "written": written,
        "hash_before": thrum_gen_core::hash_bytes(f.text.as_bytes()),
        "hash_after": thrum_gen_core::hash_bytes(text.as_bytes()),
    }))
}

// ------------------------------------------------------------------ bake

fn repertoire_bake(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let f = read_repertoire(p.need("repertoire")?)?;
        let store = TemplateStore::load(&f.rep, &f.dir)?;
        let prep = prepare(s, p.need("creature")?, p.u64("tick"), analysis_options())?;
        let scene = match p.json("scene") {
            Some(v) => super::perform_cmds::scene_of(v)?,
            None => thrum_gen_motion::Scene::default(),
        };
        let fps = p.f32("fps").unwrap_or(30.0);
        if !(1.0..=240.0).contains(&fps) {
            return Err(OntogenError::new("command.invalid_param", format!("fps {fps} is outside 1..240")).subject("fps"));
        }
        let options = BakeOptions { fps, capabilities: p.list("capabilities").filter(|l| !l.is_empty()) };
        let baked = bake_repertoire(subject(&prep), &f.rep, &store, &scene, &options)?;
        let out_dir = PathBuf::from(p.need("out_dir")?);
        let mut files = Vec::new();
        let mut clips = Vec::new();
        for clip in &baked.clips {
            let name = clip.name.replace(['@', '=', ','], "_");
            let path = out_dir.join(format!("{name}.clip.json"));
            let body = json!({ "name": clip.name, "fps": clip.fps, "looping": clip.looping,
                "bones": prep.art.geometry.rig.bones.iter().map(|b| &b.id).collect::<Vec<_>>(),
                "poses": clip.frames.iter().zip(&clip.morphs).map(|(pose, morphs)| json!({
                    "locals": pose.locals.iter().map(|t| json!([t.translation, t.rotation, t.scale])).collect::<Vec<_>>(), "morphs": morphs })).collect::<Vec<_>>(),
                "roots": clip.roots });
            write_text(&path.display().to_string(), &serde_json::to_string(&body)?)?;
            files.push(json!({ "path": path.display().to_string(), "kind": "clip-json" }));
            clips.push(json!({ "capability": clip.name.split('@').next(), "name": clip.name, "frames": clip.frames.len(), "max_error": clip.max_error, "file": path.display().to_string() }));
        }
        let table_path = out_dir.join("table.json");
        write_text(&table_path.display().to_string(), &serde_json::to_string_pretty(&baked.table)?)?;
        files.push(json!({ "path": table_path.display().to_string(), "kind": "table" }));
        let skipped: Vec<Value> = baked.table.skipped.iter().map(|r| json!({ "capability": r.capability, "code": r.code, "reason": r.detail })).collect();
        Ok(tidy(json!({
            "clips": clips,
            "table": table_path.display().to_string(),
            "skipped": skipped,
            "lost": ["the performer's selection, bridging and interruption", "style at run time", "live targets and re-planning", "travel (not baked)"],
            "format": "clip",
            "files": files,
        })))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut show = param_specs();
    show.extend(creature_specs());
    show.push(opt("capability", Ty::Str, "One capability in full."));
    show.push(def("detail", Ty::Enum(&["summary", "standard", "full"]), "standard", "How much of each capability is returned."));
    show.push(opt("limit", Ty::U64, "Most capabilities listed (default 40); the rest is counted in `truncated`."));
    let mut validate = param_specs();
    validate.extend(creature_specs());
    let mut pin = param_specs();
    pin.push(def("dry", Ty::Bool, "false", "Do everything except write the document."));
    pin.push(opt("out", Ty::Path, "Where to write the document. Default: the repertoire itself, in place."));
    let mut bake = param_specs();
    bake.push(req("creature", Ty::Path, "Creature to bake for: a creature .json file or a `mem:` handle."));
    bake.push(opt("tick", Ty::U64, "Developmental tick of the creature."));
    bake.push(super::art_param());
    bake.push(opt("scene", Ty::Json, "Inline scene or the path of a `*.scene.json`; default flat ground at 0."));
    bake.push(def("fps", Ty::F64, "30", "Clip rate."));
    bake.push(opt("capabilities", Ty::List, "Bake only these capabilities."));
    bake.push(req("out_dir", Ty::Path, "Directory for the clips and `table.json`."));
    vec![
        CommandSpec::new(
            "repertoire.show",
            "List the capabilities of a repertoire: what each serves, its slot, preconditions, effects, binds and phases.",
            show,
            "`repertoire` {id, document_hash, defaults}, `capabilities`, `kinds` (kind to capability ids), `bridges`, `degraded` (with a creature), `truncated`.",
            repertoire_show,
        ),
        CommandSpec::new(
            "repertoire.validate",
            "Check a repertoire's structure and, with a creature, whether each capability binds to the body.",
            validate,
            "`valid` (false gives exit status 3), `diagnostics`, `capabilities` (per capability: `binds`, `issues`), `degraded`.",
            repertoire_validate,
        ),
        CommandSpec::new(
            "repertoire.pin",
            "Set the sha256 pin of every template file a repertoire references to the file's current content hash.",
            pin,
            "`pinned` [{capability, path, before, after}], `changed`, `out`, `written`, `hash_before`, `hash_after`.",
            repertoire_pin,
        )
        .stateful(),
        CommandSpec::new(
            "repertoire.bake",
            "Bake every non-travel capability to clips for an engine that cannot host the performer; travel capabilities are skipped.",
            bake,
            "`clips`, `table`, `skipped` (travel capabilities: `perform.not_provided`), `lost`, `files`.",
            repertoire_bake,
        ),
    ]
}
