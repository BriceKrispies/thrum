//! `motion.*` documents: creating a performance, showing and validating it, diffing revisions and
//! instantiating a template (docs/motion-api.md sections 5.1 and 5.5). Revisions, branches and
//! explanations are in `motion_revise_cmds`; images in `motion_frame_cmds`.

use super::motion_support::{
    binding_json, compile_cached, creature_params, detail_params, diag_json, doc_hash, header, layers_param, load_selected, parse_select, read_doc,
    select_json, short, tidy, write_params, write_result, Compiled, Selected, TimeCtx, EVAL_VERSION,
};
use super::pose_support::{analysis_options, nearest, prepare, Prepared};
use super::{def, opt, req, with_call_art, CommandSpec, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use thrum_gen_core::{has_errors, Diagnostic, OntogenError, Result, Severity};
use thrum_gen_motion::{
    check_template, instantiate, resolved_hash, validate, validate_document, MotionTemplate, Performance, PerformanceDocument, Source, Target, Timeline,
};

// ------------------------------------------------------------------ shared

/// The creature of a call, prepared for analysis (a coarse mesh), when one is given.
pub(crate) fn prep_of(s: &mut Session, p: &Params) -> Result<Option<Prepared>> {
    match p.str("creature") {
        None => Ok(None),
        Some(c) => Ok(Some(prepare(s, c, p.u64("tick"), analysis_options())?)),
    }
}

/// `v` as JSON, or the JSON file it names.
pub(crate) fn json_or_path(v: &Value, name: &str) -> Result<Value> {
    match v {
        Value::String(path) if !path.trim_start().starts_with(['{', '[']) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{path}`: {e}")).subject(name).subject(path.as_str()))?;
            serde_json::from_str(&text).map_err(|e| OntogenError::new("command.invalid_param", format!("`{path}` is not JSON: {e}")).subject(name))
        }
        other => Ok(other.clone()),
    }
}

/// A compile that may fail without failing the command: the compiled performance or the error as JSON.
pub(crate) fn try_compile(s: &mut Session, prep: &Prepared, sel: &Selected, p: &Params) -> Result<std::result::Result<Compiled, OntogenError>> {
    let select = parse_select(p.json("layers"), &sel.perf)?;
    Ok(compile_cached(s, prep, &sel.perf, &select))
}

pub(crate) fn error_json(e: &OntogenError) -> Value {
    json!({ "code": e.code, "message": e.message, "subjects": e.subjects, "hint": e.hint })
}

/// Beats as `{id, from_s, to_s, ...}`; the times are `null` from the first derived beat on when the
/// performance has not been compiled against a body.
fn beat_rows(perf: &Performance, timeline: Option<&Timeline>, style: &thrum_gen_motion::Style) -> Vec<Value> {
    let mut start = Some(0.0f32);
    let tempo = style.value("tempo");
    perf.timing
        .beats
        .iter()
        .map(|b| {
            let (from, to) = match timeline.and_then(|t| t.beat(&b.id)) {
                Some(r) => (Some(r.start), Some(r.start + r.duration)),
                None => match (&b.duration, start) {
                    (thrum_gen_motion::Duration::Fixed { seconds }, Some(s)) => {
                        let d = seconds / (tempo * style.value(&format!("tempo.{}", b.id)));
                        start = Some(s + d);
                        (Some(s), Some(s + d))
                    }
                    _ => {
                        start = None;
                        (None, None)
                    }
                },
            };
            json!({ "id": b.id, "label": b.label, "from_s": from, "to_s": to, "duration": b.duration, "purpose": b.purpose,
                "emotion": b.emotion, "warp": b.warp })
        })
        .collect()
}

fn counts(perf: &Performance) -> Value {
    let (mut poses, mut steps) = (0, 0);
    let mut sources = 0;
    for s in perf.sources() {
        sources += 1;
        match s {
            Source::Poses(p) => poses += p.keys.len(),
            Source::Steps(st) => steps += st.steps.len(),
            _ => {}
        }
    }
    json!({ "layers": perf.layers.len(), "sources": sources, "pose_keys": poses, "steps": steps, "constraints": perf.constraints.len(),
        "dynamics": perf.dynamics.len(), "exceptions": perf.policies.exceptions.len(), "targets": perf.scene.targets.len() })
}

/// Every addressable element: `(kind, id, parent ids, value)`.
pub(crate) fn elements_of(perf: &Performance) -> Vec<(&'static str, String, Vec<String>, Value)> {
    let v = |x: &dyn erased::Ser| x.value();
    let mut out: Vec<(&'static str, String, Vec<String>, Value)> = Vec::new();
    for b in &perf.timing.beats {
        out.push(("beat", b.id.clone(), vec![], v(b)));
    }
    for a in &perf.intent.arcs {
        out.push(("arc", a.id.clone(), vec![], v(a)));
    }
    for r in &perf.intent.must_read {
        out.push(("read_target", r.id.clone(), vec![r.beat.clone()], v(r)));
    }
    for l in &perf.layers {
        out.push(("layer", l.id.clone(), vec![], v(l)));
        for s in &l.sources {
            out.push(("source", s.id().to_string(), vec![l.id.clone()], v(s)));
            match s {
                Source::Poses(ps) => {
                    for k in &ps.keys {
                        out.push(("pose", k.id.clone(), vec![l.id.clone(), ps.id.clone()], v(k)));
                    }
                }
                Source::Steps(st) => {
                    for k in &st.steps {
                        out.push(("step", k.id.clone(), vec![l.id.clone(), st.id.clone()], v(k)));
                    }
                }
                _ => {}
            }
        }
    }
    for c in &perf.constraints {
        out.push(("constraint", c.id.clone(), vec![], v(c)));
    }
    for d in &perf.dynamics {
        out.push(("dynamic", d.id.clone(), vec![], v(d)));
    }
    for l in &perf.policies.limits {
        out.push(("policy", l.id.clone(), vec![], v(l)));
    }
    for e in &perf.policies.exceptions {
        out.push(("exception", e.id.clone(), vec![], v(e)));
    }
    for t in &perf.scene.targets {
        out.push(("target", t.id.clone(), vec![], v(t)));
    }
    out
}

mod erased {
    use serde::Serialize;
    use serde_json::Value;

    pub trait Ser {
        fn value(&self) -> Value;
    }
    impl<T: Serialize> Ser for T {
        fn value(&self) -> Value {
            crate::commands::motion_support::canonical(self)
        }
    }
}

// ------------------------------------------------------------------ motion.new

fn default_seed(id: &str) -> u64 {
    let h = thrum_gen_core::hash_bytes(id.as_bytes());
    u64::from_str_radix(h.short(13), 16).unwrap_or(1) & ((1u64 << 53) - 1)
}

fn schema_error(what: &str, e: impl std::fmt::Display) -> OntogenError {
    OntogenError::new("motion.schema", format!("{what}: {e}")).subject(what).hint("see docs/motion-ir.md for the shape")
}

fn normalise_beats(v: &Value) -> Result<Value> {
    let list = v.as_array().ok_or_else(|| schema_error("beats", "must be a list of beats"))?;
    let mut out = Vec::new();
    for b in list {
        let mut b = b.as_object().cloned().ok_or_else(|| schema_error("beats", "every beat is an object"))?;
        let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        match b.get("duration").cloned() {
            Some(d) if d.is_number() => {
                b.insert("duration".into(), json!({ "kind": "fixed", "seconds": d }));
            }
            Some(_) => {}
            None => {
                return Err(OntogenError::new("motion.beat", format!("beat `{id}` needs a `duration`"))
                    .subject(id)
                    .hint("a number of seconds, {\"kind\": \"fixed\", \"seconds\": 0.8} or {\"kind\": \"derived\", \"source\": \"walk\", \"pad\": 0.3}"))
            }
        }
        b.entry("label").or_insert_with(|| json!(id));
        b.entry("purpose").or_insert_with(|| json!(""));
        out.push(Value::Object(b));
    }
    Ok(Value::Array(out))
}

pub(crate) fn build_performance(p: &Params) -> Result<Performance> {
    let mut base: Map<String, Value> = match p.json("performance") {
        Some(v) => json_or_path(v, "performance")?.as_object().cloned().ok_or_else(|| schema_error("performance", "must be a Performance object"))?,
        None => Map::new(),
    };
    if let Some(id) = p.str("id") {
        base.insert("id".into(), json!(id));
    }
    let id = base.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    base.entry("name").or_insert_with(|| json!(id));
    if let Some(n) = p.str("name") {
        base.insert("name".into(), json!(n));
    }
    let mut intent = match p.json("intent") {
        Some(v) => json_or_path(v, "intent")?,
        None => base.remove("intent").unwrap_or_else(|| json!({})),
    };
    if let Some(m) = intent.as_object_mut() {
        m.entry("brief").or_insert_with(|| json!(""));
        m.entry("qualities").or_insert_with(|| json!({}));
        m.entry("must_read").or_insert_with(|| json!([]));
    }
    base.insert("intent".into(), intent);
    let beats = match p.json("beats") {
        Some(v) => Some(normalise_beats(&json_or_path(v, "beats")?)?),
        None => None,
    };
    let mut timing = base.remove("timing").unwrap_or_else(|| json!({ "beats": [], "looping": false }));
    if let Some(b) = beats {
        timing["beats"] = b;
    }
    for (param, key) in [("looping", "looping"), ("fps", "fps"), ("snap", "snap")] {
        if let Some(v) = p.json(param) {
            timing[key] = v.clone();
        }
    }
    base.insert("timing".into(), timing);
    for (key, empty) in [("layers", json!([])), ("constraints", json!([])), ("dynamics", json!([]))] {
        base.entry(key).or_insert(empty);
    }
    base.entry("policies").or_insert_with(|| json!({ "limits": [], "exceptions": [] }));
    for (param, key, default) in [
        ("style", "style", json!({ "id": "default", "values": {}, "notes": "" })),
        ("scene", "scene", json!({ "id": "scene", "ground": { "kind": "flat", "height": 0 }, "surfaces": [], "targets": [] })),
        ("start", "start", json!({ "position": [0, 0, 0], "heading_deg": 0 })),
    ] {
        let v = match p.json(param) {
            Some(v) => json_or_path(v, param)?,
            None => base.remove(key).unwrap_or(default),
        };
        base.insert(key.into(), v);
    }
    let mut binding = base.remove("binding").unwrap_or_else(|| json!({ "signature": null, "proportion_key": null, "reference_length": null, "requires": [] }));
    if let Some(r) = p.json("requires") {
        binding["requires"] = r.clone();
    }
    base.insert("binding".into(), binding);
    let seed = p.u64("seed").map(|s| json!(s)).or_else(|| base.get("seed").cloned()).unwrap_or_else(|| json!(default_seed(&id)));
    base.insert("seed".into(), seed);
    thrum_gen_motion::from_value(Value::Object(base))
}

/// The error of a diagnostics list with errors in it, as the validation codes of `motion-ir.md` section 14.
fn rejection(what: &str, diags: Vec<Diagnostic>) -> OntogenError {
    thrum_gen_motion::revise::rejection(what, diags)
}

fn motion_new(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let mut perf = build_performance(p)?;
        let prep = prep_of(s, p)?;
        if let Some(prep) = &prep {
            if p.bool_or("bind", true) {
                perf.binding.signature = Some(prep.articulation.signature.clone());
                perf.binding.proportion_key = Some(prep.articulation.proportion_key.clone());
                perf.binding.reference_length = Some(prep.articulation.reference_length);
            }
        }
        let mut diagnostics = validate(&perf);
        // A derived-duration beat whose source does not exist yet cannot validate. The source may come
        // in the same call (`performance`); otherwise the beat is kept with a fixed placeholder and a
        // warning names the op that makes it derived once the source has been added.
        let mut pending: Vec<Value> = Vec::new();
        let only_pending = diagnostics.iter().filter(|d| d.severity == Severity::Error).all(|d| d.code == "motion.derived_duration");
        if has_errors(&diagnostics) && only_pending {
            let mut warned = Vec::new();
            let known: Vec<String> = perf.sources().map(|x| x.id().to_string()).collect();
            for b in perf.timing.beats.iter_mut() {
                if let thrum_gen_motion::Duration::Derived { source, pad } = b.duration.clone() {
                    if !known.contains(&source) {
                        let placeholder = 10.0 + pad;
                        pending.push(json!({ "beat": b.id, "source": source, "pad": pad, "placeholder_s": placeholder,
                            "op": { "op": "set_beat", "beat": b.id, "duration": { "kind": "derived", "source": source, "pad": pad } } }));
                        warned.push(
                            Diagnostic::warning(
                                "motion.derived_pending",
                                format!(
                                    "beat `{}` derives its duration from `{source}`, which does not exist yet; it is kept at a placeholder of {placeholder} s",
                                    b.id
                                ),
                            )
                            .subject(b.id.clone())
                            .hint(format!(
                                "after adding the source `{source}`, apply set_beat {{beat: {}, duration: {{kind: derived, source: {source}, pad: {pad}}}}}",
                                b.id
                            )),
                        );
                        b.duration = thrum_gen_motion::Duration::Fixed { seconds: placeholder };
                    }
                }
            }
            diagnostics = validate(&perf);
            diagnostics.extend(warned);
        }
        if has_errors(&diagnostics) {
            return Err(rejection(&format!("performance `{}` is invalid", perf.id), diagnostics));
        }
        let doc = PerformanceDocument::new(perf.clone(), EVAL_VERSION);
        if p.str("out").is_none() && !p.flag("dry") {
            return Err(OntogenError::new("command.missing_param", "`out` is required unless `dry` is true")
                .subject("out")
                .hint("pass the path of the `*.motion.json` file to create"));
        }
        let hash = resolved_hash(&perf)?.0;
        let mut result = Map::new();
        result.insert("performance".into(), json!({ "id": perf.id, "name": perf.name, "document_hash": doc_hash(&doc)?, "performance_hash": short(&hash) }));
        let timeline = Timeline::fixed(&perf.timing, &perf.style).ok();
        result.insert("duration_s".into(), json!(timeline.as_ref().map(|t| t.total)));
        result.insert(
            "beats".into(),
            json!(beat_rows(&perf, timeline.as_ref(), &perf.style)
                .into_iter()
                .map(|b| json!({ "id": b["id"], "from_s": b["from_s"], "to_s": b["to_s"], "purpose": b["purpose"] }))
                .collect::<Vec<_>>()),
        );
        if let Some(prep) = &prep {
            let sel = Selected { doc: doc.clone(), branch: doc.log.active.clone(), head: thrum_gen_core::RevisionId::root(), perf: perf.clone(), hash };
            match try_compile(s, prep, &sel, p)? {
                Ok(c) => result.insert("binding".into(), binding_json(&c.compiled)),
                Err(e) => result.insert("binding".into(), json!({ "class": null, "error": error_json(&e) })),
            };
        }
        result.insert("diagnostics".into(), json!(diagnostics.iter().map(|d| super::motion_support::core_diag_json(d, None)).collect::<Vec<_>>()));
        if !pending.is_empty() {
            result.insert("pending_derived".into(), json!(pending));
        }
        write_result(&doc, p, None, result).map(tidy)
    })
}

// ------------------------------------------------------------------ motion.show

fn section_value(perf: &Performance, name: &str) -> Result<Value> {
    use super::motion_support::canonical;
    Ok(match name {
        "intent" => canonical(&perf.intent),
        "timing" => canonical(&perf.timing),
        "layers" => canonical(&perf.layers),
        "constraints" => canonical(&perf.constraints),
        "dynamics" => canonical(&perf.dynamics),
        "style" => canonical(&perf.style),
        "policies" => canonical(&perf.policies),
        "scene" => canonical(&perf.scene),
        "binding" => canonical(&perf.binding),
        "start" => canonical(&perf.start),
        other => {
            return Err(OntogenError::new("command.invalid_param", format!("unknown section `{other}`"))
                .subject("sections")
                .hint("sections: intent, timing, layers, constraints, dynamics, style, policies, scene, binding, start"))
        }
    })
}

fn element_json(perf: &Performance, id: &str) -> Result<Value> {
    let all = elements_of(perf);
    match all.iter().find(|e| e.1 == id) {
        Some((kind, id, parents, value)) => Ok(json!({ "kind": kind, "id": id, "parents": parents, "value": value })),
        None => Err(OntogenError::new("motion.unknown_element", format!("the performance has no element `{id}`"))
            .subject(id)
            .hint(format!("nearest: {}", nearest(all.iter().map(|e| e.1.clone()), id, 5).join(", ")))),
    }
}

fn motion_show(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let sel = load_selected(p)?;
        let prep = prep_of(s, p)?;
        let compiled = match &prep {
            Some(prep) => Some(try_compile(s, prep, &sel, p)?),
            None => None,
        };
        let ok = compiled.as_ref().and_then(|c| c.as_ref().ok());
        let ctx = TimeCtx::new(&sel.perf, ok.map(|c| &*c.compiled)).ok();
        let mut result = header(p.need("performance")?, &sel, p.str("creature"), ok, true);
        let perf = &sel.perf;
        let timeline = ctx.as_ref().map(|c| &c.timeline);
        let mut summary = json!({ "id": perf.id, "name": perf.name, "document_hash": doc_hash(&sel.doc)?, "performance_hash": short(&sel.hash),
            "eval_version": { "document": sel.doc.eval_version, "library": EVAL_VERSION }, "revision": sel.head.as_str(), "branch": sel.branch,
            "branches": sel.doc.log.heads, "active": sel.doc.log.active, "seed": perf.seed, "duration_s": timeline.map(|t| t.total),
            "looping": perf.timing.looping, "fps": perf.timing.fps, "beats": beat_rows(perf, timeline, &perf.style), "arcs": perf.intent.arcs,
            "counts": counts(perf), "style": perf.style.values, "binding": perf.binding });
        if let Some(c) = &compiled {
            summary["compile"] = match c {
                Ok(c) => json!({ "ok": true, "binding": binding_json(&c.compiled), "select": select_json(&c.select) }),
                Err(e) => json!({ "ok": false, "error": error_json(e) }),
            };
        }
        result.insert("summary".into(), summary);
        for name in p.list("sections").unwrap_or_default() {
            result.insert(name.clone(), section_value(perf, &name)?);
        }
        if let Some(id) = p.str("element") {
            result.insert("element".into(), element_json(perf, id)?);
        }
        if p.flag("full") || p.str("detail") == Some("full") {
            result.insert("performance".into(), super::motion_support::canonical(perf));
        }
        if let Some(out) = p.str("out") {
            super::motion_support::write_text(out, &serde_json::to_string_pretty(&super::motion_support::canonical(perf))?)?;
            result.insert("files".into(), json!([{ "path": out, "kind": "json", "hash": short(&sel.hash) }]));
        }
        Ok(tidy(Value::Object(result)))
    })
}

// ------------------------------------------------------------------ motion.validate

fn motion_validate(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |s| {
        let mut diags: Vec<Value> = Vec::new();
        let mut warnings: Vec<Value> = Vec::new();
        let mut binding = Value::Null;
        let mut valid = true;
        let mut eval_version = json!({ "document": EVAL_VERSION, "library": EVAL_VERSION });
        let sel = if let Some(t) = p.str("template") {
            let text = std::fs::read_to_string(t).map_err(|e| OntogenError::new("motion.read", format!("cannot read `{t}`: {e}")).subject(t))?;
            let template: MotionTemplate = thrum_gen_motion::from_json(&text)?;
            let perf = match check_template(&template) {
                Ok(perf) => perf,
                Err(e) => {
                    let list = if e.diagnostics.is_empty() {
                        vec![diag_json(&e.code, Severity::Error, &e.message, &e.subjects, None, &[], e.hint.as_deref())]
                    } else {
                        e.diagnostics.iter().map(|d| super::motion_support::core_diag_json(d, None)).collect()
                    };
                    return Ok(json!({ "valid": false, "diagnostics": list, "binding": null, "warnings": [], "eval_version": eval_version }));
                }
            };
            let hash = resolved_hash(&perf)?.0;
            let doc = PerformanceDocument::new(perf.clone(), EVAL_VERSION);
            Selected { branch: doc.log.active.clone(), doc, head: thrum_gen_core::RevisionId::root(), perf, hash }
        } else {
            let sel = load_selected(p)?;
            eval_version["document"] = json!(sel.doc.eval_version);
            for d in validate_document(&sel.doc).into_iter().chain(validate(&sel.perf)) {
                let row = super::motion_support::core_diag_json(&d, None);
                if d.severity == Severity::Error {
                    valid = false;
                }
                if !diags.contains(&row) {
                    diags.push(row);
                }
            }
            if let Some(w) = thrum_gen_motion::check_eval_version(&sel.doc, EVAL_VERSION) {
                warnings.push(super::motion_support::core_diag_json(&w, None));
            }
            sel
        };
        if valid {
            if let Some(prep) = prep_of(s, p)? {
                match try_compile(s, &prep, &sel, p)? {
                    Ok(c) => {
                        binding = binding_json(&c.compiled);
                        valid = !matches!(c.compiled.binding().class, thrum_gen_perform::BindingClass::Invalid);
                        warnings.extend(c.compiled.warnings().iter().map(|d| super::motion_support::core_diag_json(d, None)));
                    }
                    Err(e) => {
                        valid = false;
                        let list: Vec<Diagnostic> = e.diagnostics.clone();
                        if list.is_empty() {
                            diags.push(diag_json(&e.code, Severity::Error, &e.message, &e.subjects, None, &[], e.hint.as_deref()));
                        }
                        diags.extend(list.iter().map(|d| super::motion_support::core_diag_json(d, None)));
                    }
                }
            }
        }
        Ok(tidy(json!({ "valid": valid, "diagnostics": diags, "binding": binding, "warnings": warnings, "eval_version": eval_version })))
    })
}

// ------------------------------------------------------------------ motion.diff

/// The element difference of two performances as the API shows it: `{added, removed, changed, summary, identical}`.
pub(crate) fn diff_json(a: &Performance, b: &Performance, limit: usize) -> Result<Value> {
    let d = thrum_gen_motion::diff(a, b)?;
    let (ea, eb) = (thrum_gen_motion::diff::elements(a)?, thrum_gen_motion::diff::elements(b)?);
    let kind = |addr: &str| addr.split_once(':').map_or(addr.to_string(), |(k, _)| k.to_string());
    let changed: Vec<Value> = d
        .changed
        .iter()
        .map(|c| {
            let (va, vb) = (ea.get(&c.element).map(|e| &e.1), eb.get(&c.element).map(|e| &e.1));
            let fields: BTreeMap<&String, Value> = c
                .fields
                .iter()
                .map(|f| {
                    let pick = |v: Option<&Value>| match v {
                        Some(Value::Object(m)) => m.get(f).cloned().unwrap_or(Value::Null),
                        Some(other) => other.clone(),
                        None => Value::Null,
                    };
                    (f, json!([pick(va), pick(vb)]))
                })
                .collect();
            json!({ "id": c.element, "kind": kind(&c.element), "group": c.group, "fields": fields })
        })
        .collect();
    let rows =
        |v: &[thrum_gen_motion::ElementRef]| v.iter().map(|e| json!({ "id": e.element, "kind": kind(&e.element), "group": e.group })).collect::<Vec<_>>();
    let total = d.added.len() + d.removed.len() + d.changed.len();
    let cut = |mut v: Vec<Value>, room: &mut usize| {
        v.truncate(*room);
        *room -= v.len();
        v
    };
    let mut room = limit;
    let (changed_cut, added_cut, removed_cut) = (cut(changed, &mut room), cut(rows(&d.added), &mut room), cut(rows(&d.removed), &mut room));
    let shown = changed_cut.len() + added_cut.len() + removed_cut.len();
    Ok(json!({ "elements": { "changed": changed_cut, "added": added_cut, "removed": removed_cut }, "summary": d.summary, "identical": d.is_empty(),
        "truncated": total - shown, "changed": d.changed.len(), "added": d.added.len(), "removed": d.removed.len() }))
}

fn motion_diff(_: &mut Session, p: &Params) -> Result<Value> {
    let doc = read_doc(p.need("performance")?)?;
    let branch = doc.log.active.clone();
    let at = |sel: &str| -> Result<Performance> {
        let id = super::motion_support::revision_id(&doc, sel)?;
        super::motion_support::perf_at(&doc, &branch, &id)
    };
    let (a, b) = (at(p.need("a")?)?, at(p.need("b")?)?);
    let mut result = diff_json(&a, &b, p.u64("limit").unwrap_or(50) as usize)?;
    result["a"] = json!(p.need("a")?);
    result["b"] = json!(p.need("b")?);
    Ok(tidy(result))
}

// ------------------------------------------------------------------ motion.instantiate

fn motion_instantiate(_: &mut Session, p: &Params) -> Result<Value> {
    let path = p.need("template")?;
    let text = std::fs::read_to_string(path).map_err(|e| OntogenError::new("motion.read", format!("cannot read `{path}`: {e}")).subject(path))?;
    let template: MotionTemplate = thrum_gen_motion::from_json(&text)?;
    let given: BTreeMap<String, f32> = match p.json("values") {
        None => BTreeMap::new(),
        Some(v) => serde_json::from_value(json_or_path(v, "values")?)
            .map_err(|e| OntogenError::new("command.invalid_param", format!("`values` is not {{param: number}}: {e}")).subject("values"))?,
    };
    let mut targets: BTreeMap<String, Target> = BTreeMap::new();
    if let Some(v) = p.json("targets") {
        let map = json_or_path(v, "targets")?;
        for (slot, t) in
            map.as_object().ok_or_else(|| OntogenError::new("command.invalid_param", "`targets` must be an object of slot to target").subject("targets"))?
        {
            let target = match t {
                Value::Array(a) if a.len() == 3 => {
                    let pos: Vec<f32> = a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect();
                    Target { id: slot.clone(), position: [pos[0], pos[1], pos.get(2).copied().unwrap_or(0.0)], radius: 0.1, kind: "object".into(), track: None }
                }
                other => {
                    let mut o = other.clone();
                    o["id"] = json!(slot);
                    thrum_gen_motion::from_value(o)?
                }
            };
            targets.insert(slot.clone(), target);
        }
    }
    let mut perf = instantiate(&template, &given, &targets)?;
    if let Some(id) = p.str("id") {
        perf.id = id.to_string();
        if perf.name.is_empty() {
            perf.name = id.to_string();
        }
    }
    let doc = PerformanceDocument::new(perf.clone(), EVAL_VERSION);
    if p.str("out").is_none() && !p.flag("dry") {
        return Err(OntogenError::new("command.missing_param", "`out` is required unless `dry` is true")
            .subject("out")
            .hint("pass the path of the `*.motion.json` file to create"));
    }
    let mut result = Map::new();
    result.insert("performance".into(), json!({ "id": perf.id, "document_hash": doc_hash(&doc)?, "performance_hash": short(&resolved_hash(&perf)?.0) }));
    result.insert(
        "bound".into(),
        json!(template
            .params
            .iter()
            .map(|(name, decl)| json!({ "param": name, "value": given.get(name).copied().unwrap_or(decl.default), "source": if given.contains_key(name) { "given" } else { "default" } }))
            .collect::<Vec<_>>()),
    );
    result.insert("slots".into(), json!(template.slots.iter().map(|s| json!({ "name": s.name, "target": targets.get(&s.name) })).collect::<Vec<_>>()));
    result.insert("diagnostics".into(), json!(validate(&perf).iter().map(|d| super::motion_support::core_diag_json(d, None)).collect::<Vec<_>>()));
    write_result(&doc, p, None, result).map(tidy)
}

// ------------------------------------------------------------------ registry

fn creature_optional_params() -> Vec<ParamSpec> {
    let mut v = creature_params(false);
    v.push(def(
        "quality",
        Ty::Enum(super::handlers::QUALITIES),
        "low",
        "Mesh quality of the creature the performance is bound and compiled against (the analysis never draws).",
    ));
    v
}

pub fn specs() -> Vec<CommandSpec> {
    let mut new_params = vec![
        opt("id", Ty::Str, "Performance id, `[a-z][a-z0-9_.-]*`. Required unless `performance` carries one."),
        opt("name", Ty::Str, "Display name; default the id."),
        opt("intent", Ty::Json, "`{brief, qualities, must_read, camera, arcs}` (or the path of a JSON file); every key optional."),
        opt("beats", Ty::Json, "`[{id, label?, duration, purpose, emotion?, warp?, style?}]`; `duration` is a number of seconds, `{\"kind\": \"fixed\", \"seconds\": 0.8}` or `{\"kind\": \"derived\", \"source\": \"walk\", \"pad\": 0.3}`; or the path of a JSON file."),
        opt("performance", Ty::Json, "A whole `Performance` object (or the path of a file holding one) to start from; the other parameters override its parts."),
        opt("looping", Ty::Bool, "The performance loops."),
        opt("fps", Ty::F64, "The frame rate the performance is staged at."),
        opt("snap", Ty::Bool, "Keys land on whole frames (needs `fps`)."),
        opt("scene", Ty::Json, "Inline scene or the path of a `*.scene.json`; default flat ground at 0."),
        opt("style", Ty::Json, "Inline style or the path of a `*.style.json`; default neutral."),
        opt("start", Ty::Json, "`{position: [x, y, z], heading_deg}`."),
        opt("seed", Ty::U64, "Seed of every deterministic irregularity, at most 2^53; default derived from the id."),
        opt("requires", Ty::Json, "`Binding.requires`: `[{\"kind\": \"role\", \"role\": \"supports\", \"min\": 2}]`."),
        def("bind", Ty::Bool, "true", "With `creature`: record the body's signature, proportion key and reference length in `binding`."),
    ];
    new_params.extend(creature_optional_params());
    new_params.extend(write_params().into_iter().filter(|p| p.name == "dry"));
    new_params.push(opt("out", Ty::Path, "The `*.motion.json` file to create (required unless `dry`)."));

    let mut show = super::motion_support::performance_params();
    show.extend(creature_optional_params());
    show.push(layers_param());
    show.extend(detail_params());
    show.extend([
        opt("sections", Ty::List, "Sections to return: intent, timing, layers, constraints, dynamics, style, policies, scene, binding, start."),
        opt("element", Ty::Str, "An element id (beat, arc, layer, source, pose key, step, constraint, dynamic, policy, exception, target, read target); returns it with its parent ids."),
        def("full", Ty::Bool, "false", "Return the whole resolved performance."),
        opt("out", Ty::Path, "Write the resolved performance as JSON."),
    ]);

    let mut validate_params = vec![
        opt("performance", Ty::Path, "Performance document."),
        opt("template", Ty::Path, "A template document, checked as `docs/motion-ir.md` section 13 says."),
        opt("branch", Ty::Str, "Branch to read."),
        opt("revision", Ty::Str, "Revision to read instead of a branch head."),
    ];
    validate_params.extend(creature_optional_params());
    validate_params.push(layers_param());

    vec![
        CommandSpec::new(
            "motion.new",
            "Create a performance document from an intent and beats (or a whole Performance), with no layers; with a creature, record its articulation signature and proportion key and report the binding.",
            new_params,
            "`performance` {id, name, document_hash, performance_hash}, `duration_s`, `beats` [{id, from_s, to_s, purpose}], `binding`, `diagnostics`, `out`, `written`, `hash_after`, `document_hash`.",
            motion_new,
        )
        .stateful()
        .needs_one_of(&[&["id", "performance"]]),
        CommandSpec::new(
            "motion.show",
            "The resolved performance at a branch head or revision: a summary (beats with times, counts, style, binding), chosen sections, one element by id, or everything; with a creature, derived beat durations resolve and the compile status and binding report are shown.",
            show,
            "`{...header}`, `summary`, the requested sections, `element`, `performance`, `files`.",
            motion_show,
        ),
        CommandSpec::new(
            "motion.validate",
            "Check a performance (or a template) structurally and, with a creature, compile it and report the binding report and warnings; `valid` false exits with status 3.",
            validate_params,
            "`valid`, `diagnostics`, `binding`, `warnings`, `eval_version`.",
            motion_validate,
        )
        .needs_one_of(&[&["performance", "template"]]),
        CommandSpec::new(
            "motion.diff",
            "The IR difference of two revisions by element id: added, removed and changed elements with the fields that differ. No creature, no evaluation.",
            vec![
                req("performance", Ty::Path, "Performance document."),
                req("a", Ty::Str, "First revision selector: `root`, a branch, a revision id or a prefix of one."),
                req("b", Ty::Str, "Second revision selector."),
                opt("limit", Ty::U64, "Most changed elements listed; default 50."),
            ],
            "`elements` {changed, added, removed}, `summary` (counts by group), `identical`, `truncated`.",
            motion_diff,
        ),
        CommandSpec::new(
            "motion.instantiate",
            "Make a concrete performance document from a template: every parameter reference replaced by a value and every target slot bound.",
            vec![
                req("template", Ty::Path, "Template document (`ontogen.motion-template/1`)."),
                opt("values", Ty::Json, "`{param: number}`; the others use their declared default."),
                opt("targets", Ty::Json, "`{slot: Target}` or `{slot: [x, y, z]}` (a target of radius 0.1, kind `object`)."),
                opt("id", Ty::Str, "Id of the new performance; default the template's."),
                def("dry", Ty::Bool, "false", "Do everything except write the document."),
                opt("out", Ty::Path, "The `*.motion.json` file to create (required unless `dry`)."),
            ],
            "`performance` {id, document_hash, performance_hash}, `bound`, `slots`, `diagnostics`, `out`, `written`.",
            motion_instantiate,
        )
        .stateful(),
    ]
}
