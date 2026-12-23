//! The composites of docs/motion-api.md section 8: `motion.review`, `motion.iterate` and
//! `motion.batch`, each defined as a sequence of the primitives on one compiled performance.

use super::motion_cmds::json_or_path;
use super::motion_critique_cmds::critique_path;
use super::motion_diag_cmds::{delta_json, diagnosis, diagnosis_of_selector, report_json};
use super::motion_frame_cmds::load;
use super::motion_obs::{analysis_base, call, thresholds_of, thresholds_param};
use super::motion_support::{header, tidy, write_params};
use super::{def, opt, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_observe::{delta, load_critique};

/// The parameters of `p` named in `keys`, as a map for a primitive.
fn pass(p: &Params, keys: &[&str]) -> Map<String, Value> {
    keys.iter().filter_map(|k| p.json(k).map(|v| ((*k).to_string(), v.clone()))).collect()
}

const BODY: [&str; 7] = ["performance", "creature", "tick", "quality", "layers", "branch", "revision"];
const IMAGE: [&str; 3] = ["size", "max_px", "lighting"];

fn merged(mut a: Map<String, Value>, extra: Value) -> Value {
    if let Some(o) = extra.as_object() {
        a.extend(o.clone());
    }
    Value::Object(a)
}

fn manifest_of(v: &Value) -> Vec<Value> {
    v["images"].as_array().cloned().unwrap_or_default()
}

fn files_of(v: &Value) -> Vec<Value> {
    v["files"].as_array().cloned().unwrap_or_default()
}

fn review_value(s: &mut Session, p: &Params, against: Option<&str>) -> Result<Value> {
    let images = p.bool_or("images", true);
    if images && !p.has("out_dir") {
        return Err(OntogenError::new("command.missing_param", "`out_dir` is required unless `images` is false")
            .subject("out_dir")
            .hint("pass `out_dir`, or `images: false` for the numbers only"));
    }
    let l = load(s, p, false)?;
    let th = thresholds_of(p)?;
    let top = p.u64("top").unwrap_or(5) as usize;
    let mut calls: Vec<Value> = Vec::new();
    // 1: diagnose.
    let (_, report) = diagnosis(s, &l, p, &th)?;
    calls.push(json!({ "command": "motion.diagnose", "params": { "limit": top, "against": against.or(p.str("against")), "attribute": p.str("attribute"), "rate": p.f32("rate") } }));
    let diag = report_json(&report, top, false, false);
    let delta_v = match against.or(p.str("against")) {
        Some(sel) => Some(delta_json(&delta(&diagnosis_of_selector(s, &l, sel, p, &th)?, &report))),
        None => None,
    };
    // 2: rhythm.
    let rparams = merged(pass(p, &BODY), json!({ "detail": "summary" }));
    calls.push(json!({ "command": "motion.rhythm", "params": rparams }));
    let rhythm = call(s, "motion.rhythm", rparams)?;
    let mut anticipation: Vec<Value> = rhythm["anticipation"].as_array().cloned().unwrap_or_default();
    anticipation.sort_by(|a, b| b["anticipation_depth"].as_f64().unwrap_or(0.0).total_cmp(&a["anticipation_depth"].as_f64().unwrap_or(0.0)));
    anticipation.truncate(3);
    let parts: Vec<Value> = rhythm["parts"]
        .as_array()
        .map(|a| a.iter().map(|x| json!({ "part": x["part"], "holds": x["holds"], "moves": x["moves"], "peak_speed_L_s": x["peak_speed_L_s"] })).collect())
        .unwrap_or_default();
    // 3 and 4: the default evidence.
    let mut manifest: Vec<Value> = Vec::new();
    let mut files: Vec<Value> = Vec::new();
    let mut sil_v = Value::Null;
    if images {
        let dir = p.str("out_dir").unwrap_or(".");
        let times = p.json("times").cloned().unwrap_or(json!("keys"));
        let views = p.json("views").cloned().unwrap_or(json!(["shot", "side"]));
        let sheet = merged(
            pass(p, &[&BODY[..], &IMAGE[..]].concat()),
            json!({ "times": times, "views": views, "fit": "performance", "pass": ["beauty"], "out": format!("{dir}/sheet.png"), "out_dir": dir }),
        );
        calls.push(json!({ "command": "motion.sheet", "params": sheet }));
        let r = call(s, "motion.sheet", sheet)?;
        manifest.extend(manifest_of(&r));
        files.extend(files_of(&r));
        let sil = merged(
            pass(p, &[&BODY[..], &["size"][..]].concat()),
            json!({ "times": times, "views": views, "detail": "summary", "out": format!("{dir}/silhouette.png"), "out_dir": dir }),
        );
        calls.push(json!({ "command": "motion.silhouette", "params": sil }));
        let r = call(s, "motion.silhouette", sil)?;
        manifest.extend(manifest_of(&r));
        files.extend(files_of(&r));
        sil_v = json!({ "summary": r["summary"], "must_read": r["must_read"] });
    }
    let open: Value = match p.str("critique").map(std::path::PathBuf::from).or_else(|| critique_path(p).ok()).filter(|f| f.exists()) {
        Some(f) => {
            let c = load_critique(&f)?;
            let ids = c.open_on(&l.sel.doc, &l.sel.branch)?;
            json!(ids.iter().map(|id| json!({ "id": id, "aspect": c.observation(id).map(|o| o.aspect) })).collect::<Vec<_>>())
        }
        None => json!([]),
    };
    let mut result = header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), true);
    result.insert("passed".into(), diag["passed"].clone());
    let mut d = diag;
    d.remove("passed");
    d.insert("thresholds".into(), json!(report.thresholds));
    if let Some(x) = delta_v {
        d.insert("delta".into(), x);
    }
    result.insert("diagnosis".into(), Value::Object(d));
    result.insert("rhythm".into(), json!({ "contrast": rhythm["contrast"], "followers": rhythm["followers"], "anticipation": anticipation, "parts": parts }));
    result.insert("silhouette".into(), sil_v);
    result.insert("open_observations".into(), open);
    result.insert("images".into(), json!(manifest));
    result.insert("calls".into(), json!(calls));
    result.insert("files".into(), json!(files));
    Ok(Value::Object(result))
}

fn motion_review(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| Ok(tidy(review_value(s, p, None)?)))
}

fn review_params() -> Vec<ParamSpec> {
    let mut v = analysis_base();
    v.push(thresholds_param());
    v.extend([
        def("rate", Ty::F64, "60", "Sampling rate in Hz, 24..240."),
        opt("validators", Ty::List, "Validator ids or `family.*` patterns."),
        def("min_severity", Ty::Enum(&["info", "warning", "error"]), "info", "Lowest severity listed."),
        def("attribute", Ty::Enum(&["recorded", "deep"]), "recorded", "Attribution depth."),
        opt("deform", Ty::Json, "Opt in to the deform validators (`true` or a deform document path)."),
        opt("against", Ty::Str, "A revision selector: adds a `delta`."),
        def("top", Ty::U64, "5", "Findings listed."),
        opt("times", Ty::Json, "Time set for both sheets; default `keys`."),
        opt("views", Ty::List, "Default `shot,side`."),
        opt("critique", Ty::Path, "Critique file; the open observations are listed."),
        opt("out_dir", Ty::Path, "Directory for `sheet.png`, `silhouette.png` and `evidence.json`."),
        def("images", Ty::Bool, "true", "`false` returns the numbers only."),
        opt("size", Ty::U64, "Tile size."),
        opt("max_px", Ty::U64, "Largest long side of a sheet."),
        opt("lighting", Ty::Str, "Lighting preset."),
        opt("detail", Ty::Str, "summary, standard or full."),
        opt("limit", Ty::U64, "Unused; `top` limits the findings."),
    ]);
    v
}

// ------------------------------------------------------------------ iterate

fn motion_iterate(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let l = load(s, p, false)?;
        let h0 = p.str("expected_head").map_or_else(|| l.sel.head.as_str().to_string(), str::to_string);
        let dry = p.flag("dry");
        let revise_keys = [
            "performance",
            "branch",
            "creature",
            "tick",
            "quality",
            "layers",
            "ops",
            "ops_file",
            "reason",
            "addresses",
            "author",
            "author_kind",
            "detail",
            "out",
        ];
        let mut rp = pass(p, &revise_keys);
        rp.insert("expected_head".into(), json!(h0));
        let mut calls = vec![];
        let mut result = Map::new();
        if dry {
            rp.remove("out");
            rp.extend(pass(p, &["out_dir", "images", "size", "views", "times", "thresholds", "rate"]));
            calls.push(json!({ "command": "motion.revise.preview", "params": rp }));
            let r = call(s, "motion.revise.preview", Value::Object(rp))?;
            result.insert("revision".into(), r);
            result.insert("review".into(), Value::Null);
            result.insert("comparison".into(), Value::Null);
            result.insert("passed".into(), json!(true));
            result.insert("calls".into(), json!(calls));
            return Ok(tidy(Value::Object(result)));
        }
        calls.push(json!({ "command": "motion.revise.apply", "params": rp }));
        let rev = call(s, "motion.revise.apply", Value::Object(rp))?;
        let doc_path = rev["out"].as_str().map(str::to_string).or_else(|| p.str("performance").map(str::to_string)).unwrap_or_default();
        let new_head = rev["head"].as_str().unwrap_or("").to_string();
        // The review reads the revised document (at `out` when given).
        let mut review_p = pass(
            p,
            &[
                "creature",
                "tick",
                "quality",
                "layers",
                "branch",
                "thresholds",
                "rate",
                "validators",
                "min_severity",
                "attribute",
                "deform",
                "top",
                "times",
                "views",
                "critique",
                "out_dir",
                "images",
                "size",
                "max_px",
                "lighting",
            ],
        );
        review_p.insert("performance".into(), json!(doc_path));
        review_p.insert("revision".into(), json!(new_head));
        review_p.remove("branch");
        let spec = super::registry().into_iter().find(|c| c.name == "motion.review").ok_or_else(|| OntogenError::new("command.unknown", "motion.review"))?;
        let review_params = Params::build(&spec, &review_p)?;
        calls.push(json!({ "command": "motion.review", "params": review_p, "against": h0 }));
        let review = review_value(s, &review_params, Some(&h0))?;
        let mut comparison = Value::Null;
        let mut manifest = manifest_of(&review);
        let mut files = files_of(&review);
        if p.bool_or("images", true) && p.has("out_dir") {
            let dir = p.str("out_dir").unwrap_or(".");
            let cp = merged(
                pass(p, &["creature", "tick", "quality", "layers"]),
                json!({ "performance": doc_path, "a": h0, "b": new_head, "kinds": ["sheet"], "times": { "kind": "uniform", "count": 8 }, "views": p.json("views").cloned().unwrap_or(json!(["shot", "side"])),
                    "align": "absolute", "detail": "summary", "out": format!("{dir}/compare.png"), "out_dir": dir, "size": p.u64("size").unwrap_or(256) }),
            );
            calls.push(json!({ "command": "motion.compare", "params": cp }));
            let c = call(s, "motion.compare", cp)?;
            manifest.extend(manifest_of(&c));
            files.extend(files_of(&c));
            let ten: Vec<Value> = c["landmarks"].as_array().map(|a| a.iter().take(10).cloned().collect()).unwrap_or_default();
            comparison = json!({ "elements": c["elements"], "landmarks": ten, "diagnostics": c["diagnostics"], "signals": c["signals"], "identical": c["identical"], "unattributed": c["unattributed"] });
        }
        let mut rv = review;
        let passed = rv["passed"].clone();
        if let Some(o) = rv.as_object_mut() {
            for k in [
                "performance",
                "ref",
                "revision",
                "branch",
                "performance_hash",
                "creature",
                "compile_key",
                "reference_length_m",
                "select",
                "binding",
                "warnings",
                "intent",
                "images",
                "calls",
                "files",
                "passed",
            ] {
                o.remove(k);
            }
        }
        result.insert("revision".into(), rev);
        result.insert("review".into(), rv);
        result.insert("comparison".into(), comparison);
        result.insert("passed".into(), passed);
        result.insert("images".into(), json!(manifest));
        result.insert("calls".into(), json!(calls));
        result.insert("files".into(), json!(files));
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ batch

const ALLOWED: [&str; 18] = [
    "motion.show",
    "motion.timeline",
    "motion.frame",
    "motion.pose_diff",
    "motion.onion",
    "motion.trails",
    "motion.sheet",
    "motion.contacts",
    "motion.deformation",
    "motion.silhouette",
    "motion.derivatives",
    "motion.curves",
    "motion.rhythm",
    "motion.plan",
    "motion.explain",
    "motion.expand",
    "motion.diagnose",
    "motion.capture",
];
const FIXED: [&str; 7] = ["creature", "performance", "branch", "revision", "layers", "deform", "quality"];
const HEADER: [&str; 12] = [
    "performance",
    "ref",
    "revision",
    "branch",
    "performance_hash",
    "creature",
    "compile_key",
    "reference_length_m",
    "select",
    "binding",
    "warnings",
    "intent",
];

fn motion_batch(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let list = json_or_path(
            p.json("commands").ok_or_else(|| OntogenError::new("command.missing_param", "`commands` is required").subject("commands"))?,
            "commands",
        )?;
        let list = list.as_array().cloned().ok_or_else(|| OntogenError::new("command.invalid_param", "`commands` must be a list").subject("commands"))?;
        if list.len() > 32 {
            return Err(OntogenError::new("command.invalid_param", "a batch holds at most 32 commands").subject("commands"));
        }
        let l = load(s, p, false)?;
        let stop = p.flag("stop_on_error");
        let mut results = Vec::new();
        let mut manifest = Vec::new();
        let mut files = Vec::new();
        let mut all_ok = true;
        let mut passed = true;
        let mut stopped = false;
        for (i, entry) in list.iter().enumerate() {
            let id = entry["id"].clone();
            let id = if id.is_null() { json!(format!("c{}", i + 1)) } else { id };
            let name = entry["command"].as_str().unwrap_or("").to_string();
            if stopped {
                results.push(json!({ "id": id, "command": name, "ok": false, "not_run": true }));
                continue;
            }
            let outcome: Result<Value> = (|| {
                if !ALLOWED.contains(&name.as_str()) {
                    return Err(OntogenError::new("command.invalid_param", format!("`{name}` cannot run in a batch"))
                        .subject("command")
                        .hint(format!("allowed: {}", ALLOWED.join(", "))));
                }
                let mut params = entry["params"].as_object().cloned().unwrap_or_default();
                if let Some(k) = FIXED.iter().find(|k| params.contains_key(**k)) {
                    return Err(OntogenError::new("command.invalid_param", format!("`{k}` comes from the batch"))
                        .subject(*k)
                        .hint("a different value is a different compile: make a second batch"));
                }
                params.extend(pass(p, &["performance", "creature", "tick", "quality", "layers", "branch", "revision", "deform"]));
                call(s, &name, Value::Object(params))
            })();
            match outcome {
                Ok(mut r) => {
                    manifest.extend(manifest_of(&r));
                    files.extend(files_of(&r));
                    if r["passed"] == json!(false) || r["valid"] == json!(false) {
                        passed = false;
                    }
                    if let Some(o) = r.as_object_mut() {
                        for k in HEADER {
                            o.remove(k);
                        }
                    }
                    results.push(json!({ "id": id, "command": name, "ok": true, "result": r }));
                }
                Err(e) => {
                    all_ok = false;
                    results.push(json!({ "id": id, "command": name, "ok": false, "error": { "code": e.code, "message": e.message, "subjects": e.subjects, "hint": e.hint } }));
                    stopped = stop;
                }
            }
        }
        let mut result = header(&l.path, &l.sel, p.str("creature"), Some(&l.compiled), false);
        result.insert("results".into(), json!(results));
        result.insert("ok".into(), json!(all_ok));
        result.insert("passed".into(), json!(passed));
        result.insert("images".into(), json!(manifest));
        result.insert("files".into(), json!(files));
        Ok(tidy(Value::Object(result)))
    })
}

pub fn specs() -> Vec<CommandSpec> {
    let mut iter = review_params();
    iter.retain(|x| x.name != "against" && x.name != "performance");
    iter.insert(0, super::req("performance", Ty::Path, "Performance document."));
    iter.extend(write_params());
    iter.extend([
        opt("ops", Ty::Json, "The revision's ops (a list, an object or a path)."),
        opt("ops_file", Ty::Path, "A JSON file holding the ops."),
        opt("reason", Ty::Str, "Why the change is made."),
        opt("addresses", Ty::List, "Finding or observation ids this revision responds to."),
        opt("author", Ty::Str, "Author name."),
        def("author_kind", Ty::Enum(&["human", "agent", "tool"]), "tool", "Kind of author."),
        opt("expected_head", Ty::Str, "The head the branch must be at; default the head read by this call."),
    ]);
    iter.retain(|x| x.name != "detail" && x.name != "limit");
    iter.push(opt("detail", Ty::Str, "summary, standard or full."));
    let mut batch = analysis_base();
    batch.extend([
        opt("deform", Ty::Json, "Deform document for entries that take one."),
        super::req("commands", Ty::Json, "`[{\"id\": \"c1\", \"command\": \"motion.contacts\", \"params\": {...}}]`, at most 32 (or a path)."),
        def("stop_on_error", Ty::Bool, "false", "Stop at the first entry that fails; the others are listed as not run."),
    ]);
    vec![
        CommandSpec::new(
            "motion.review",
            "Diagnose the head, measure its rhythm and write the default evidence set: a sheet and a silhouette sheet at the pose keys, from the shot camera and a side view. One call, one manifest.",
            review_params(),
            "`{...header}`, `passed`, `diagnosis`, `rhythm`, `silhouette`, `open_observations`, `images`, `calls`, `files`.",
            motion_review,
        )
        .gpu(),
        CommandSpec::new(
            "motion.iterate",
            "Apply a revision, then review the result against the head it replaced, with a comparison sheet.",
            iter,
            "`revision`, `review`, `comparison`, `passed`, `images`, `calls`, `files`.",
            motion_iterate,
        )
        .gpu()
        .stateful(),
        CommandSpec::new(
            "motion.batch",
            "Run a list of read-only inspection commands against one compiled performance and return their results in order.",
            batch,
            "`{...header}`, `results`, `ok`, `passed`, `images`, `files`.",
            motion_batch,
        )
        .gpu(),
    ]
}
