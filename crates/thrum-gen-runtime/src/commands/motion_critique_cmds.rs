//! `motion.critique.package`, `.observe`, `.recheck` and `.list` (docs/motion-api.md section 7.2).
//! The critique file is `<name>.critique.json` beside the performance document.

use super::motion_cmds::prep_of;
use super::motion_frame_cmds::{load, Loaded};
use super::motion_obs::{analysis_base, call, cut, detail_params, limit_of};
use super::motion_support::{creature_params, head_of, performance_params, read_doc, revision_id, short, tidy};
use super::{def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use thrum_gen_core::{Author, AuthorKind, OntogenError, Result, RevisionId};
use thrum_gen_observe::{
    load_critique, rhythm, rhythm_signals, write_critique, CritiqueContext, CritiqueFile, DiagnosisDigest, MotionObservation, ObservationEvidence,
    ObservationStatus, Recheck, RecheckOutcome, RhythmOptions,
};

/// `<dir>/<name>.critique.json` for a performance at `<dir>/<name>.motion.json`.
pub(super) fn critique_path(p: &Params) -> Result<PathBuf> {
    if let Some(c) = p.str("critique") {
        return Ok(PathBuf::from(c));
    }
    let perf = p.need("performance")?;
    let path = Path::new(perf);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.strip_suffix(".motion.json").or_else(|| name.strip_suffix(".json")).unwrap_or(&name);
    Ok(path.with_file_name(format!("{stem}.critique.json")))
}

fn read_critique(path: &Path, perf: &str) -> Result<CritiqueFile> {
    if path.exists() {
        load_critique(path).map_err(|e| OntogenError::new("critique.file", e.message.clone()).subject(path.display().to_string()))
    } else {
        Ok(CritiqueFile::new(perf))
    }
}

fn author_of(s: &Session, p: &Params) -> Author {
    let kind = match p.str("author_kind") {
        Some("human") => AuthorKind::Human,
        Some("agent") => AuthorKind::Agent,
        _ => AuthorKind::Tool,
    };
    Author { kind, name: p.str("author").map_or_else(|| s.origin.clone(), str::to_string) }
}

/// Evidence ids of the manifests beside the performance (and one level below) and in `manifests`.
fn manifest_ids(p: &Params) -> (BTreeSet<String>, Vec<String>) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(perf) = p.str("performance") {
        if let Some(d) = Path::new(perf).parent() {
            let d = if d.as_os_str().is_empty() { PathBuf::from(".") } else { d.to_path_buf() };
            dirs.push(d.clone());
            if let Ok(rd) = std::fs::read_dir(&d) {
                dirs.extend(rd.flatten().map(|e| e.path()).filter(|x| x.is_dir()));
            }
        }
    }
    for m in p.list("manifests").unwrap_or_default() {
        dirs.push(PathBuf::from(m));
    }
    let mut ids = BTreeSet::new();
    let mut searched = Vec::new();
    for d in dirs {
        let f = if d.extension().is_some_and(|e| e == "json") { d.clone() } else { d.join("evidence.json") };
        if let Ok(text) = std::fs::read_to_string(&f) {
            searched.push(f.display().to_string());
            if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(&text) {
                ids.extend(a.iter().filter_map(|e| e["id"].as_str().map(str::to_string)));
            }
        }
    }
    (ids, searched)
}

fn parse_evidence(v: &[String]) -> Result<Vec<ObservationEvidence>> {
    v.iter()
        .map(|e| {
            if let Some(rest) = e.strip_prefix("signal:") {
                let bad = || OntogenError::new("critique.invalid", format!("`{e}` is not `signal:<name>@<subject>=<value>`")).subject("evidence");
                let (name, rest) = rest.split_once('@').ok_or_else(bad)?;
                let (subject, value) = rest.rsplit_once('=').ok_or_else(bad)?;
                let value: f32 = value.parse().map_err(|_| bad())?;
                Ok(ObservationEvidence::Signal { name: name.into(), subject: subject.into(), value })
            } else {
                Ok(ObservationEvidence::Image { image: e.clone() })
            }
        })
        .collect()
}

fn enum_of<T: serde::de::DeserializeOwned>(v: &str, what: &str) -> Result<T> {
    serde_json::from_value(json!(v)).map_err(|_| OntogenError::new("critique.invalid", format!("`{v}` is not a valid {what}")).subject(what))
}

fn critique_error(e: OntogenError) -> OntogenError {
    if e.code.starts_with("critique.") {
        e
    } else {
        OntogenError::new("critique.invalid", e.message.clone()).with_diagnostics(e.diagnostics.clone())
    }
}

fn write_critique_result(file: &CritiqueFile, p: &Params, path: &Path, mut result: Map<String, Value>) -> Result<Value> {
    let target = p.str("out").map_or_else(|| path.to_path_buf(), PathBuf::from);
    let before = std::fs::read(&target).ok().map(|b| thrum_gen_core::hash_bytes(&b).0);
    let written = !p.flag("dry");
    if written {
        write_critique(&target, file)?;
    }
    let after = std::fs::read(&target).ok().map(|b| thrum_gen_core::hash_bytes(&b).0);
    result.insert("out".into(), json!(target.display().to_string()));
    result.insert("written".into(), json!(written));
    result.insert("hash_before".into(), json!(before.map(|h| short(&h))));
    result.insert("hash_after".into(), json!(after.map(|h| short(&h))));
    Ok(tidy(Value::Object(result)))
}

fn observe(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = read_doc(p.need("performance")?)?;
        let prep = prep_of(s, p)?;
        let path = critique_path(p)?;
        let branch = p.str("branch").map_or_else(|| doc.log.active.clone(), str::to_string);
        let mut file = read_critique(&path, &doc.base.id)?;
        let mut o: Value = match p.json("input") {
            Some(Value::String(path)) => serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| OntogenError::new("critique.file", e.to_string()))?)?,
            Some(v) => v.clone(),
            None => json!({}),
        };
        let obj = o.as_object_mut().ok_or_else(|| OntogenError::new("critique.invalid", "`input` must be an observation object").subject("input"))?;
        let set = |obj: &mut Map<String, Value>, k: &str, v: Value| {
            obj.insert(k.into(), v);
        };
        for k in ["aspect", "verdict", "statement"] {
            if let Some(x) = p.str(k) {
                set(obj, k, json!(x));
            }
        }
        if let Some(ev) = p.list("evidence") {
            let parsed = parse_evidence(&ev)?;
            set(obj, "evidence", serde_json::to_value(parsed)?);
        }
        if let Some(sug) = p.json("suggests") {
            set(obj, "suggests", sug.clone());
        }
        let mut about = obj.get("about").cloned().unwrap_or_else(|| json!({}));
        for (k, param) in [("beats", "beats"), ("subjects", "subjects")] {
            if let Some(x) = p.list(param) {
                about[k] = json!(x);
            }
        }
        for (k, param) in [("read_target", "read_target"), ("quality", "about_quality")] {
            if let Some(x) = p.str(param) {
                about[k] = json!(x);
            }
        }
        if let Some(iv) = p.numbers("interval").filter(|v| v.len() == 2) {
            about["interval"] = json!({ "from_s": iv[0], "to_s": iv[1], "beats": [] });
        }
        set(obj, "about", about);
        let rev: RevisionId = match p.str("revision") {
            Some(sel) => revision_id(&doc, sel)?,
            None => head_of(&doc, &branch),
        };
        set(obj, "revision", json!(rev.as_str()));
        obj.entry("author").or_insert(serde_json::to_value(author_of(s, p))?);
        obj.entry("evidence").or_insert(json!([]));
        obj.entry("about").or_insert(json!({}));
        let obs: MotionObservation = serde_json::from_value(o)
            .map_err(|e| OntogenError::new("critique.invalid", format!("not an observation: {e}")).hint("needs aspect, verdict, statement, evidence"))?;
        let (images, searched) = manifest_ids(p);
        let ctx = CritiqueContext { document: &doc, articulation: prep.as_ref().map(|x| &*x.articulation), images: &images };
        let id = file.observe(&ctx, obs).map_err(|e| {
            let hint = format!("manifests searched: {}", if searched.is_empty() { "none".to_string() } else { searched.join(", ") });
            critique_error(e).hint(hint)
        })?;
        let obs = file.observation(&id).cloned();
        let status = file.status(&doc, &branch, &id)?;
        let mut result = Map::new();
        result.insert(
            "observation".into(),
            json!({ "id": id, "aspect": obs.as_ref().map(|o| o.aspect), "verdict": obs.as_ref().map(|o| o.verdict),
                "statement": obs.as_ref().map(|o| &o.statement), "revision": rev.as_str(), "status": status }),
        );
        write_critique_result(&file, p, &path, result)
    })
}

fn recheck(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let doc = read_doc(p.need("performance")?)?;
        let prep = prep_of(s, p)?;
        let path = critique_path(p)?;
        let branch = p.str("branch").map_or_else(|| doc.log.active.clone(), str::to_string);
        let mut file = read_critique(&path, &doc.base.id)?;
        let rev = match p.str("revision") {
            Some(sel) => revision_id(&doc, sel)?,
            None => head_of(&doc, &branch),
        };
        let r = Recheck {
            observation: p.need("observation")?.to_string(),
            revision: rev,
            outcome: enum_of::<RecheckOutcome>(p.need("outcome")?, "outcome")?,
            author: author_of(s, p),
            statement: p.need("statement")?.to_string(),
            evidence: parse_evidence(&p.list("evidence").unwrap_or_default())?,
        };
        let (images, searched) = manifest_ids(p);
        let ctx = CritiqueContext { document: &doc, articulation: prep.as_ref().map(|x| &*x.articulation), images: &images };
        file.recheck(&ctx, r.clone()).map_err(|e| {
            let e = if e.code == "critique.unknown_observation" {
                OntogenError::new("critique.not_found", e.message.clone()).subject(r.observation.as_str())
            } else {
                critique_error(e)
            };
            e.hint(format!("manifests searched: {}", searched.join(", ")))
        })?;
        let status = file.status(&doc, &branch, &r.observation)?;
        let mut result = Map::new();
        result.insert("recheck".into(), serde_json::to_value(&r)?);
        result.insert("status".into(), json!(status));
        write_critique_result(&file, p, &path, result)
    })
}

fn list(_: &mut Session, p: &Params) -> Result<Value> {
    let doc = read_doc(p.need("performance")?)?;
    let path = critique_path(p)?;
    let branch = p.str("branch").map_or_else(|| doc.log.active.clone(), str::to_string);
    let file = read_critique(&path, &doc.base.id)?;
    let statuses = file.statuses(&doc, &branch)?;
    let want = p.str("status").unwrap_or("all");
    let name = |s: ObservationStatus| serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    let mut rows = Vec::new();
    for o in &file.observations {
        let st = name(statuses[&o.id]);
        *counts.entry(st.clone()).or_default() += 1;
        let aspect = serde_json::to_value(o.aspect)?;
        if (want != "all" && want != st)
            || p.str("aspect").is_some_and(|a| aspect != json!(a))
            || p.str("beat").is_some_and(|b| !o.about.beats.iter().any(|x| x == b))
        {
            continue;
        }
        let addressed_by: Vec<&str> = doc.log.revisions.iter().filter(|r| r.addresses.contains(&o.id)).map(|r| r.id.as_str()).collect();
        let rechecks: Vec<&Recheck> = file.rechecks.iter().filter(|r| r.observation == o.id).collect();
        rows.push(json!({ "id": o.id, "aspect": o.aspect, "verdict": o.verdict, "statement": o.statement, "about": o.about, "evidence": o.evidence,
            "revision": o.revision.as_str(), "status": st, "addressed_by": addressed_by, "rechecks": rechecks }));
    }
    let (rows, truncated) = cut(rows, limit_of(p, 50));
    Ok(tidy(json!({ "critique": path.display().to_string(), "branch": branch, "observations": rows, "counts": counts, "truncated": truncated })))
}

// ------------------------------------------------------------------ package

fn first_image(v: &Value) -> Option<String> {
    v["images"].as_array()?.first()?["id"].as_str().map(str::to_string)
}

fn package(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let images = p.bool_or("images", true);
        let dir = p.str("out_dir").map(str::to_string);
        if images && dir.is_none() {
            return Err(OntogenError::new("command.missing_param", "`out_dir` is required unless `images` is false").subject("out_dir"));
        }
        let l: Loaded = load(s, p, false)?;
        let perf = &l.sel.perf;
        let common = |extra: Value| -> Value {
            let mut m = json!({ "performance": l.path, "creature": p.str("creature"), "branch": l.sel.branch, "quality": p.str("quality").unwrap_or("low") });
            if let Some(t) = p.u64("tick") {
                m["tick"] = json!(t);
            }
            if let Some(r) = p.str("revision") {
                m["revision"] = json!(r);
            }
            if let (Some(a), Some(b)) = (m.as_object_mut(), extra.as_object()) {
                a.extend(b.clone());
            }
            m
        };
        let views: Vec<String> = p.list("views").unwrap_or_else(|| ["shot", "side", "top"].map(String::from).to_vec());
        let size = p.u64("size").unwrap_or(384);
        let th = thrum_gen_observe::Thresholds::defaults();
        let set = super::motion_obs::whole_set(s, &l, &th)?;
        let decl = set.declarations();
        let wanted = p.list("beats");
        let mut beats = Vec::new();
        let mut manifest: Vec<Value> = Vec::new();
        let mut failures: Vec<Value> = Vec::new();
        let max_px = p.json("max_px").cloned();
        // Every image is independent: one that fails is reported and the rest are kept.
        let shoot = |s: &mut Session, what: &str, cmd: &str, params: Value, manifest: &mut Vec<Value>, failures: &mut Vec<Value>| -> Option<Value> {
            let mut params = params;
            if let (Some(m), Some(o), true) = (&max_px, params.as_object_mut(), cmd != "motion.curves") {
                o.insert("max_px".into(), m.clone());
            }
            match call(s, cmd, params) {
                Ok(r) => {
                    if let Some(a) = r["images"].as_array() {
                        manifest.extend(a.iter().cloned());
                    }
                    Some(r)
                }
                Err(e) => {
                    failures.push(json!({ "image": what, "command": cmd, "code": e.code, "message": e.message, "hint": e.hint }));
                    None
                }
            }
        };
        let mut pose_entries: Vec<Value> = Vec::new();
        for b in &decl.beats {
            if wanted.as_ref().is_some_and(|w| !w.contains(&b.id)) {
                continue;
            }
            let keys: Vec<&thrum_gen_observe::PoseKeyInfo> = decl.pose_keys.iter().filter(|k| k.t >= b.from_s - 1e-4 && k.t <= b.to_s + 1e-4).collect();
            let times: Vec<f32> = if keys.is_empty() { vec![b.from_s, 0.5 * (b.from_s + b.to_s), b.to_s - 1e-3] } else { keys.iter().map(|k| k.t).collect() };
            let (mut sheet, mut onion, mut trails) = (Value::Null, Value::Null, Value::Null);
            let mut key_images: Vec<Value> = Vec::new();
            if images {
                let d = dir.as_deref().unwrap_or(".");
                if let Some(r) = shoot(
                    s,
                    &format!("beat {} sheet", b.id),
                    "motion.sheet",
                    common(
                        json!({ "times": times, "views": views, "size": size, "out": format!("{d}/beat-{}-sheet.png", b.id), "out_dir": d, "pass": ["beauty", "silhouette"] }),
                    ),
                    &mut manifest,
                    &mut failures,
                ) {
                    sheet = json!(first_image(&r));
                }
                let (a, z) = (times[0], *times.last().unwrap_or(&times[0]));
                if z - a > 0.05 {
                    let onion_times: Vec<String> = [a, 0.5 * (a + z), z].iter().map(|t| format!("{t:.4}")).collect();
                    if let Some(r) = shoot(
                        s,
                        &format!("beat {} onion", b.id),
                        "motion.onion",
                        common(
                            json!({ "times": onion_times, "views": ["three-quarter"], "size": 512, "out": format!("{d}/beat-{}-onion.png", b.id), "out_dir": d }),
                        ),
                        &mut manifest,
                        &mut failures,
                    ) {
                        onion = json!(first_image(&r));
                    }
                    if let Some(r) = shoot(
                        s,
                        &format!("beat {} trails", b.id),
                        "motion.trails",
                        common(
                            json!({ "from": format!("{a:.4}"), "to": format!("{z:.4}"), "views": ["side", "top"], "size": 512, "out": format!("{d}/beat-{}-trails.png", b.id), "out_dir": d }),
                        ),
                        &mut manifest,
                        &mut failures,
                    ) {
                        trails = json!(first_image(&r));
                    }
                }
                // One small image per pose key: shot camera, beauty over silhouette.
                for k in &keys {
                    let out = format!("{d}/key-{}-{}.png", b.id, k.id.replace('/', "_"));
                    let r = shoot(
                        s,
                        &format!("key {}", k.id),
                        "motion.sheet",
                        common(
                            json!({ "times": [format!("{:.4}", k.t)], "views": ["shot"], "size": 192, "out": out, "out_dir": d, "pass": ["beauty", "silhouette"], "labels": false }),
                        ),
                        &mut manifest,
                        &mut failures,
                    );
                    let id = r.as_ref().and_then(first_image);
                    if let Some(id) = &id {
                        if let Some(m) = manifest.iter_mut().find(|m| m["id"] == json!(id)) {
                            m["pose"] = json!(k.id);
                            pose_entries.push(m.clone());
                        }
                    }
                    key_images.push(json!({ "id": k.id, "t": k.t, "image": id }));
                }
            } else {
                key_images = keys.iter().map(|k| json!({ "id": k.id, "t": k.t, "image": null })).collect();
            }
            beats.push(json!({ "beat": b.id, "purpose": b.purpose, "emotion": b.emotion,
                "reads": perf.intent.must_read.iter().filter(|r| r.beat == b.id).collect::<Vec<_>>(),
                "key_poses": key_images, "sheet": sheet, "onion": onion, "trails": trails }));
        }
        let mut whole = Vec::new();
        if images {
            let d = dir.as_deref().unwrap_or(".");
            if let Some(r) = shoot(
                s,
                "whole sheet",
                "motion.sheet",
                common(json!({ "times": "uniform:12", "views": views, "size": size, "out": format!("{d}/whole-sheet.png"), "out_dir": d })),
                &mut manifest,
                &mut failures,
            ) {
                whole.push(first_image(&r));
            }
            if let Some(r) = shoot(
                s,
                "whole speed plot",
                "motion.curves",
                common(
                    json!({ "plots": [{ "subject": "body", "quantity": "speed", "frame": "world" }, { "subject": "head", "quantity": "speed", "frame": "root" }], "out": format!("{d}/whole-speed.png"), "out_dir": d }),
                ),
                &mut manifest,
                &mut failures,
            ) {
                whole.push(first_image(&r));
            }
            if let (Some(dd), false) = (&dir, pose_entries.is_empty()) {
                super::motion_compose::merge_evidence(Path::new(dd), &pose_entries)?;
            }
        }
        let report = thrum_gen_observe::diagnose(&set, &th)?;
        let rhy = rhythm(&set, &RhythmOptions::default(), &th)?;
        let signals = rhythm_signals(&rhy, decl);
        let path = critique_path(p)?;
        let open: Vec<String> = match (p.str("critique").map(PathBuf::from).or(Some(path)).filter(|x| x.exists()), ()) {
            (Some(f), ()) => load_critique(&f).ok().and_then(|c| c.open_on(&l.sel.doc, &l.sel.branch).ok()).unwrap_or_default(),
            _ => Vec::new(),
        };
        let pkg = json!({
            "schema": thrum_gen_observe::EVIDENCE_SCHEMA, "performance": perf.id, "revision": l.sel.head.as_str(), "branch": l.sel.branch,
            "intent": thrum_gen_observe::intent_restated(perf), "beats": beats, "whole": whole, "open_observations": open,
            "diagnostics": DiagnosisDigest::of(&report), "signals": signals, "manifest": manifest, "failures": failures,
        });
        let mut result = super::motion_support::header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), true);
        let mut files = Vec::new();
        if let Some(d) = &dir {
            std::fs::create_dir_all(d).map_err(|e| OntogenError::new("io.write_failed", e.to_string()))?;
            let pp = format!("{d}/package.json");
            super::motion_support::write_text(&pp, &serde_json::to_string_pretty(&pkg)?)?;
            result.insert("package".into(), json!(pp));
            files.push(json!({ "path": pp, "kind": "json" }));
        }
        if let Some(o) = pkg.as_object() {
            result.extend(o.clone());
        }
        result.insert("images".into(), json!(manifest));
        result.insert("files".into(), json!(files));
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let store = |mut v: Vec<super::ParamSpec>| {
        v.push(opt("critique", Ty::Path, "Critique file; default `<name>.critique.json` beside the performance."));
        v.push(def("dry", Ty::Bool, "false", "Do everything except write the file."));
        v.push(opt("out", Ty::Path, "The file written; default in place."));
        v.push(opt("manifests", Ty::List, "Directories or `evidence.json` files searched for image ids (besides those beside the performance)."));
        v.push(opt("author", Ty::Str, "Author name recorded."));
        v.push(def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "agent", "Kind of author."));
        v
    };
    let mut perf_creature = performance_params();
    perf_creature.extend(creature_params(false));
    perf_creature.push(def("quality", Ty::Enum(super::handlers::QUALITIES), "low", "Mesh quality of the creature subjects are checked against."));
    let mut obs = store(perf_creature.clone());
    obs.extend([
        opt("input", Ty::Json, "A whole observation (or the path of a JSON file); the parameters below override its fields."),
        opt("aspect", Ty::Str, "pose_appeal, silhouette, personality, timing, spacing, clarity, weight, rhythm, anticipation, follow_through, emotional_progression, secondary_motion, coherence, overall."),
        opt("verdict", Ty::Enum(&["works", "weak", "fails"]), "The verdict."),
        opt("statement", Ty::Str, "The judgement in words."),
        opt("evidence", Ty::List, "Image ids (`img-...`) or `signal:<name>@<subject>=<value>`."),
        opt("beats", Ty::List, "Beats it is about."),
        opt("subjects", Ty::List, "Controls or landmarks it is about."),
        opt("read_target", Ty::Str, "An `Intent.must_read` id."),
        opt("about_quality", Ty::Str, "An `Intent.qualities` name the observation is about."),
        opt("interval", Ty::List, "`[from_s, to_s]`."),
        opt("suggests", Ty::Json, "Ops, as a finding's `suggest`."),
    ]);
    let mut rc = store(perf_creature);
    rc.extend([
        req("observation", Ty::Str, "`obs-<n>`."),
        req("outcome", Ty::Enum(&["resolved", "persists"]), "Whether the observation still holds."),
        req("statement", Ty::Str, "Why."),
        opt("evidence", Ty::List, "At least one image id or signal."),
    ]);
    let mut ls = performance_params();
    ls.extend(detail_params());
    ls.extend([
        opt("critique", Ty::Path, "Critique file."),
        def("status", Ty::Enum(&["open", "addressed", "resolved", "persists", "all"]), "all", "Status filter, derived for the branch."),
        opt("aspect", Ty::Str, "Aspect filter."),
        opt("beat", Ty::Str, "Beat filter."),
    ]);
    let mut pk = analysis_base();
    pk.extend([
        opt("beats", Ty::List, "Restrict to these beats."),
        opt("views", Ty::List, "Default `shot,side,top`."),
        opt("size", Ty::U64, "Tile size; default 384."),
        opt("max_px", Ty::U64, "Largest long side of a composed image."),
        opt("critique", Ty::Path, "Critique file for open observations."),
        opt("out_dir", Ty::Path, "Directory for the images and `package.json`."),
        def("images", Ty::Bool, "true", "`false` returns the package without images."),
    ]);
    vec![
        CommandSpec::new("motion.critique.package", "Collect what a judge needs in one pass: per beat its purpose and key poses (sheets, onion, trails, signals), for the whole a sheet and speed plot, the diagnostics digest and the open observations. No verdict.", pk, "`{...header}`, the package `ontogen.motion-evidence/1`, `images`, `package`, `files`.", package).gpu(),
        CommandSpec::new("motion.critique.observe", "Append an observation against the performance's intent, with the evidence it was made from. The store assigns `obs-<n>`.", obs, "`observation`, `out`, `written`, `hash_before`, `hash_after`.", observe).stateful(),
        CommandSpec::new("motion.critique.recheck", "Record whether an observation still holds on a newer revision.", rc, "`recheck`, `status`, `out`, `written`.", recheck).stateful(),
        CommandSpec::new("motion.critique.list", "The observations of a critique file with their status on the branch, derived from the log and the rechecks.", ls, "`observations`, `counts`, `truncated`.", list),
    ]
}
