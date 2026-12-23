//! What the `motion.*` commands share: reading and writing performance documents, choosing a
//! branch or revision, compiling a performance against a body (cached in the session), the time
//! grammar of `docs/motion-api.md` section 1.4 and the shapes of results (header, time info,
//! diagnostics). The image helpers are in `motion_render`.

pub(crate) use super::motion_time::{convert_op_times, KeyTime, TimeCtx, MAX_TIMES};
use super::pose_support::{nearest, Prepared};
use super::{def, opt, ParamSpec, Params, Ty};
use crate::session::{Session, SharedCompiled};
use serde_json::{json, Map, Value};
use std::path::Path;
use thrum_gen_core::{ContentHash, Diagnostic, OntogenError, Result, RevisionId, Severity};
use thrum_gen_motion::{resolve, resolved_hash, MotionOp, Performance, PerformanceDocument};
use thrum_gen_perform::{CompileOptions, CompiledPerformance, LayerSelect, Select, Subject};

/// The evaluation version of the gesture and cycle libraries documents are written with.
pub(crate) const EVAL_VERSION: u32 = 1;

// ------------------------------------------------------------------ parameters

/// `[performance]`.
pub(crate) fn performance_params() -> Vec<ParamSpec> {
    vec![
        super::req("performance", Ty::Path, "Performance document (`*.motion.json` file)."),
        opt("branch", Ty::Str, "Branch to read; default the document's active branch."),
        opt(
            "revision",
            Ty::Str,
            "A revision id (or a unique prefix of at least 6 hex digits), a branch name or `root`: read the performance as it was there; excludes `branch`.",
        ),
    ]
}

/// `[creature]` where the creature is optional.
pub(crate) fn creature_params(required: bool) -> Vec<ParamSpec> {
    let creature = if required {
        super::req("creature", Ty::Path, "Creature to evaluate the performance on: a creature .json file or a `mem:` handle.")
    } else {
        opt("creature", Ty::Path, "Creature to bind and compile the performance against: a creature .json file or a `mem:` handle.")
    };
    vec![creature, opt("tick", Ty::U64, "Developmental tick of the creature."), super::art_param()]
}

/// `[layers]`.
pub(crate) fn layers_param() -> ParamSpec {
    opt("layers", Ty::Json, "Layer selection, a compile input: `all`, `only:a,b`, `without:a`, `levels:primary`, each optionally followed by `;dynamics=off`, `;constraints=off`, `;style=off`; or the object `{\"layers\": {\"kind\": \"only\", \"ids\": [...]}, \"dynamics\": true, \"constraints\": true, \"style\": true}` (every key optional).")
}

/// `[detail]`.
pub(crate) fn detail_params() -> Vec<ParamSpec> {
    vec![
        def("detail", Ty::Enum(&["summary", "standard", "full"]), "standard", "How much of each item is returned."),
        opt("limit", Ty::U64, "Most items of each long array; the rest is counted in `truncated`."),
    ]
}

/// The parameters of a stateful command that writes a document.
pub(crate) fn write_params() -> Vec<ParamSpec> {
    vec![
        def("dry", Ty::Bool, "false", "Do everything except write the document."),
        opt("out", Ty::Path, "Where to write the document. Default: the `performance` file itself, in place."),
    ]
}

// ------------------------------------------------------------------ errors and diagnostics

/// A JSON diagnostic as `docs/motion-api.md` section 1.6 shows it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn diag_json(
    code: &str,
    severity: Severity,
    message: &str,
    subjects: &[String],
    op_index: Option<usize>,
    closest: &[String],
    hint: Option<&str>,
) -> Value {
    let mut d = json!({ "code": code, "severity": severity, "message": message, "subjects": subjects, "op_index": op_index });
    if !closest.is_empty() {
        d["closest"] = json!(closest);
    }
    if let Some(h) = hint {
        d["hint"] = json!(h);
    }
    d
}

/// A core diagnostic as JSON, with the op index it was found at.
pub(crate) fn core_diag_json(d: &Diagnostic, op_index: Option<usize>) -> Value {
    diag_json(&d.code, d.severity, &d.message, &d.subjects, op_index, &[], d.hint.as_deref())
}

fn io_error(code: &str, what: &str, path: &str, e: impl std::fmt::Display) -> OntogenError {
    OntogenError::new(code, format!("cannot {what} `{path}`: {e}")).subject(path)
}

// ------------------------------------------------------------------ documents

fn check_reference(path: &str) -> Result<()> {
    if path.starts_with("mem:") || path.starts_with("live:") {
        return Err(OntogenError::new("session.handle_kind", format!("`{path}`: performance documents are files in this build, not session handles"))
            .subject(path)
            .hint("pass the path of a `*.motion.json` file"));
    }
    Ok(())
}

/// Read and parse the performance document at `path`.
pub(crate) fn read_doc(path: &str) -> Result<PerformanceDocument> {
    check_reference(path)?;
    let text = std::fs::read_to_string(path).map_err(|e| io_error("motion.read", "read", path, e))?;
    thrum_gen_motion::parse_document(&text).map_err(|e| {
        if e.code == "motion.schema" && serde_json::from_str::<Value>(&text).is_err() {
            OntogenError::new("motion.parse", format!("`{path}` is not JSON: {}", e.message)).subject(path)
        } else {
            e
        }
    })
}

/// Write `doc` over `path` (through a temporary file) and create missing parent directories.
pub(crate) fn write_doc(path: &str, doc: &PerformanceDocument) -> Result<()> {
    check_reference(path)?;
    if let Some(parent) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| io_error("io.write_failed", "create the directory of", path, e))?;
    }
    thrum_gen_motion::write_document(Path::new(path), doc)
}

pub(crate) fn doc_hash(doc: &PerformanceDocument) -> Result<String> {
    Ok(thrum_gen_motion::document_hash(doc)?.0)
}

pub(crate) fn head_of(doc: &PerformanceDocument, branch: &str) -> RevisionId {
    doc.log.heads.get(branch).cloned().unwrap_or_else(RevisionId::root)
}

pub(crate) fn branch_names(doc: &PerformanceDocument) -> Vec<String> {
    if doc.log.heads.is_empty() {
        vec![doc.log.active.clone()]
    } else {
        doc.log.heads.keys().cloned().collect()
    }
}

/// The branch a call acts on: `branch`, else the document's active one.
pub(crate) fn branch_of(doc: &PerformanceDocument, p: &Params) -> Result<String> {
    let branch = p.str("branch").map_or_else(|| doc.log.active.clone(), str::to_string);
    if branch_names(doc).contains(&branch) {
        return Ok(branch);
    }
    Err(OntogenError::new("motion.branch", format!("the document has no branch `{branch}`"))
        .subject(branch.clone())
        .hint(format!("branches: {}", branch_names(doc).join(", "))))
}

/// A revision selector: `root`, a branch name (its head), a revision id or a prefix of one.
pub(crate) fn revision_id(doc: &PerformanceDocument, selector: &str) -> Result<RevisionId> {
    let sel = selector.trim();
    if sel == "root" {
        return Ok(RevisionId::root());
    }
    if let Some(head) = doc.log.heads.get(sel) {
        return Ok(head.clone());
    }
    if let Some(r) = doc.log.revisions.iter().find(|r| r.id.as_str() == sel) {
        return Ok(r.id.clone());
    }
    let digits = sel.strip_prefix("rev-").unwrap_or(sel);
    if digits.len() >= 6 && digits.chars().all(|c| c.is_ascii_hexdigit()) {
        let matches: Vec<&RevisionId> =
            doc.log.revisions.iter().map(|r| &r.id).filter(|id| id.as_str().strip_prefix("rev-").unwrap_or(id.as_str()).starts_with(digits)).collect();
        match matches.as_slice() {
            [one] => return Ok((*one).clone()),
            [] => {}
            many => {
                return Err(OntogenError::new("motion.unknown_revision", format!("`{sel}` is a prefix of {} revisions", many.len()))
                    .subject(sel)
                    .hint(format!("use more digits: {}", many.iter().map(|i| i.as_str()).collect::<Vec<_>>().join(", "))))
            }
        }
    }
    let recent = doc.log.revisions.iter().rev().take(5).map(|r| r.id.as_str().to_string()).collect::<Vec<_>>().join(", ");
    Err(OntogenError::new("motion.unknown_revision", format!("`{sel}` is neither `root`, a branch nor a revision of this document"))
        .subject(sel)
        .hint(format!("recent revisions: {recent}; branches: {}", branch_names(doc).join(", "))))
}

/// The resolved performance at revision `id` of `branch`.
pub(crate) fn perf_at(doc: &PerformanceDocument, branch: &str, id: &RevisionId) -> Result<Performance> {
    if id.is_root() {
        return Ok(doc.base.clone());
    }
    let mut probe = doc.clone();
    probe.log.heads.insert(branch.to_string(), id.clone());
    resolve(&probe, branch)
}

/// A performance as selected by `branch` or `revision`.
pub(crate) struct Selected {
    pub doc: PerformanceDocument,
    pub branch: String,
    /// The head of the branch, or the pinned revision.
    pub head: RevisionId,
    pub perf: Performance,
    /// The resolved performance hash.
    pub hash: String,
}

/// The performance a call reads: the document's head of `branch`, or the pinned `revision`.
pub(crate) fn select_doc(doc: PerformanceDocument, p: &Params) -> Result<Selected> {
    if p.has("branch") && p.has("revision") {
        return Err(OntogenError::new("command.invalid_param", "`revision` excludes `branch`").subjects(["branch", "revision"]));
    }
    let branch = branch_of(&doc, p)?;
    let (head, pinned) = match p.str("revision") {
        Some(sel) => (revision_id(&doc, sel)?, true),
        None => (head_of(&doc, &branch), false),
    };
    let perf = if pinned { perf_at(&doc, &branch, &head)? } else { resolve(&doc, &branch)? };
    let hash = resolved_hash(&perf)?.0;
    Ok(Selected { doc, branch, head, perf, hash })
}

/// Read the `performance` of a call and select a branch or revision of it.
pub(crate) fn load_selected(p: &Params) -> Result<Selected> {
    select_doc(read_doc(p.need("performance")?)?, p)
}

/// The fields every stateful command reports after writing (or not writing) a document.
pub(crate) fn write_result(doc: &PerformanceDocument, p: &Params, before: Option<&str>, mut result: Map<String, Value>) -> Result<Value> {
    let target = p.str("out").or_else(|| p.str("performance")).map(str::to_string);
    let dry = p.flag("dry");
    let after = doc_hash(doc)?;
    let mut written = false;
    if let (false, Some(path)) = (dry, &target) {
        write_doc(path, doc)?;
        written = true;
    }
    result.insert("out".into(), json!(target));
    result.insert("written".into(), json!(written));
    result.insert("hash_before".into(), json!(before));
    result.insert("hash_after".into(), json!(after));
    result.insert("document_hash".into(), json!(after));
    Ok(Value::Object(result))
}

pub(crate) fn short(hash: &str) -> String {
    ContentHash(hash.to_string()).short(10).to_string()
}

// ------------------------------------------------------------------ compiling

/// The compile subject of a prepared creature.
pub(crate) fn subject(prep: &Prepared) -> Subject<'_> {
    Subject { graph: &prep.art.geometry.graph, rig: &prep.art.geometry.rig, articulation: &prep.articulation }
}

/// A `Select` as the header shows it.
pub(crate) fn select_json(select: &Select) -> Value {
    serde_json::to_value(select).unwrap_or(Value::Null)
}

fn layer_error(performance: &Performance, ids: &[String]) -> Option<OntogenError> {
    let known: Vec<String> = performance.layers.iter().map(|l| l.id.clone()).collect();
    let missing: Vec<&String> = ids.iter().filter(|i| !known.contains(i)).collect();
    let first = missing.first()?;
    Some(OntogenError::new("observe.layers", format!("the performance has no layer `{first}`")).subjects(missing.iter().map(|s| s.as_str())).hint(format!(
        "nearest layers: {}; all: {}",
        nearest(known.clone(), first, 5).join(", "),
        known.join(", ")
    )))
}

fn parse_levels(names: &[String]) -> Result<Vec<thrum_gen_motion::MotionLevel>> {
    names
        .iter()
        .map(|n| {
            serde_json::from_value(Value::String(n.clone())).map_err(|_| {
                OntogenError::new("observe.layers", format!("`{n}` is not a motion level")).subject(n.as_str()).hint("levels: primary, secondary, tertiary")
            })
        })
        .collect()
}

/// The `layers` parameter as a compile selection; an unknown layer id is `observe.layers`.
pub(crate) fn parse_select(v: Option<&Value>, performance: &Performance) -> Result<Select> {
    let mut select = Select::default();
    let Some(v) = v else {
        return Ok(select);
    };
    let bad = |what: String| {
        OntogenError::new("command.invalid_param", what)
            .subject("layers")
            .hint("`all`, `only:a,b`, `without:a`, `levels:primary`, with `;dynamics=off`, `;constraints=off` or `;style=off`")
    };
    match v {
        Value::String(text) => {
            let mut parts = text.split(';');
            let head = parts.next().unwrap_or("all").trim();
            let list = |s: &str| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect::<Vec<_>>();
            select.layers = match head.split_once(':') {
                None if head == "all" || head.is_empty() => LayerSelect::All {},
                Some(("only", rest)) => LayerSelect::Only { ids: list(rest) },
                Some(("without", rest)) => LayerSelect::Without { ids: list(rest) },
                Some(("levels", rest)) => LayerSelect::Levels { levels: parse_levels(&list(rest))? },
                _ => return Err(bad(format!("`{head}` is not a layer selection"))),
            };
            for flag in parts.map(str::trim).filter(|f| !f.is_empty()) {
                let (name, value) = flag.split_once('=').ok_or_else(|| bad(format!("`{flag}` is not `name=on|off`")))?;
                if name.trim() == "collide" {
                    // `collide=0.8` (a strength), `collide=on` (full), `collide=off`.
                    let strength = match value.trim() {
                        "on" | "true" => 1.0,
                        "off" | "false" => 0.0,
                        n => n.parse::<f32>().map_err(|_| bad(format!("`{n}` is not a strength in 0..1")))?,
                    };
                    select.collide = (strength > 0.0).then(|| thrum_gen_rig::CollideOptions { strength: strength.min(1.0), ..Default::default() });
                    continue;
                }
                let on = match value.trim() {
                    "on" | "true" => true,
                    "off" | "false" => false,
                    other => return Err(bad(format!("`{other}` is not `on` or `off`"))),
                };
                match name.trim() {
                    "dynamics" => select.dynamics = on,
                    "constraints" => select.constraints = on,
                    "style" => select.style = on,
                    other => return Err(bad(format!("unknown selection flag `{other}`"))),
                }
            }
        }
        Value::Object(m) => {
            if let Some(l) = m.get("layers") {
                select.layers = serde_json::from_value(l.clone()).map_err(|e| bad(format!("`layers.layers` is not a layer selection: {e}")))?;
            }
            if let Some(c) = m.get("collide") {
                select.collide = match c {
                    Value::Null | Value::Bool(false) => None,
                    Value::Bool(true) => Some(thrum_gen_rig::CollideOptions::default()),
                    Value::Number(n) => {
                        let strength = n.as_f64().unwrap_or(0.0) as f32;
                        (strength > 0.0).then(|| thrum_gen_rig::CollideOptions { strength: strength.min(1.0), ..Default::default() })
                    }
                    o => Some(serde_json::from_value(o.clone()).map_err(|e| bad(format!("`collide` is not collide options: {e}")))?),
                }
                .filter(|o| o.active());
            }
            for (key, slot) in [("dynamics", &mut select.dynamics), ("constraints", &mut select.constraints), ("style", &mut select.style)] {
                if let Some(b) = m.get(key) {
                    *slot = b.as_bool().ok_or_else(|| bad(format!("`{key}` must be true or false")))?;
                }
            }
        }
        other => return Err(bad(format!("`layers` must be a string or an object, got `{other}`"))),
    }
    match &select.layers {
        LayerSelect::Only { ids } | LayerSelect::Without { ids } => {
            if let Some(e) = layer_error(performance, ids) {
                return Err(e);
            }
        }
        _ => {}
    }
    Ok(select)
}

/// A performance compiled against a body, with the cache key the compile was found under.
pub(crate) struct Compiled {
    pub compiled: SharedCompiled,
    pub key: String,
    pub select: Select,
}

/// Compile `perf` against `prep` under `select`, reusing the session's cache.
pub(crate) fn compile_cached(session: &mut Session, prep: &Prepared, perf: &Performance, select: &Select) -> Result<Compiled> {
    let select_text = serde_json::to_string(select)?;
    let key = format!("{}|{}|{}", prep.art.geometry_key, resolved_hash(perf)?.0, select_text);
    if let Some(compiled) = session.compiled_get(&key) {
        return Ok(Compiled { compiled, key, select: select.clone() });
    }
    let options = CompileOptions { select: select.clone(), start: None };
    let compiled = std::sync::Arc::new(thrum_gen_perform::compile(perf, &subject(prep), &options)?);
    session.compiled_put(key.clone(), compiled.clone());
    Ok(Compiled { compiled, key, select: select.clone() })
}

/// The class of a binding report, as the header prints it.
pub(crate) fn binding_class(c: &CompiledPerformance) -> Value {
    serde_json::to_value(c.binding().class).unwrap_or(Value::Null)
}

/// The binding report as JSON with its issues.
pub(crate) fn binding_json(c: &CompiledPerformance) -> Value {
    let b = c.binding();
    json!({ "class": b.class,
        "issues": b.issues.iter().map(|i| json!({ "kind": i.kind, "element": i.element, "name": i.name, "severity": i.severity,
            "detail": i.reason, "required": i.required })).collect::<Vec<_>>(),
        "signature": { "authored": b.authored_signature, "actual": b.signature },
        "proportion_key": { "authored": b.authored_proportion_key, "actual": b.proportion_key } })
}

/// The header every command that evaluates a performance starts its result with.
pub(crate) fn header(path: &str, sel: &Selected, creature: Option<&str>, compiled: Option<&Compiled>, with_intent: bool) -> Map<String, Value> {
    let mut h = Map::new();
    h.insert("performance".into(), json!(sel.perf.id));
    h.insert("ref".into(), json!(path));
    h.insert("revision".into(), json!(sel.head.as_str()));
    h.insert("branch".into(), json!(sel.branch));
    h.insert("performance_hash".into(), json!(short(&sel.hash)));
    if let Some(c) = creature {
        h.insert("creature".into(), json!(c));
    }
    if let Some(c) = compiled {
        h.insert("compile_key".into(), json!(short(&thrum_gen_core::hash_bytes(c.key.as_bytes()).0)));
        h.insert("reference_length_m".into(), json!(c.compiled.articulation().reference_length));
        h.insert("select".into(), select_json(&c.select));
        h.insert("binding".into(), binding_class(&c.compiled));
        let warnings: Vec<Value> =
            if matches!(c.compiled.binding().class, thrum_gen_perform::BindingClass::Exact) { Vec::new() } else { vec![binding_json(&c.compiled)] };
        h.insert("warnings".into(), json!(warnings));
    }
    if with_intent {
        h.insert("intent".into(), json!({ "brief": sel.perf.intent.brief, "qualities": sel.perf.intent.qualities }));
    }
    h
}

/// The ops of a `RevisionDraft` JSON: from the `ops` or `ops_file` parameter, as a list, one op or
/// `{ops, reason, addresses}`. Returns the raw op values and the reason and addresses it carried.
pub(crate) fn raw_ops(p: &Params) -> Result<(Vec<Value>, Option<String>, Vec<String>)> {
    let read = |v: &Value, name: &str| -> Result<Value> {
        match v {
            Value::String(path) => {
                let text = std::fs::read_to_string(path).map_err(|e| io_error("io.read_failed", "read", path, e).subject(name))?;
                serde_json::from_str(&text).map_err(|e| OntogenError::new("command.invalid_param", format!("`{path}` is not JSON: {e}")).subject(name))
            }
            other => Ok(other.clone()),
        }
    };
    let raw = match (p.json("ops"), p.str("ops_file")) {
        (Some(v), _) => read(v, "ops")?,
        (None, Some(path)) => read(&Value::String(path.to_string()), "ops_file")?,
        (None, None) => {
            return Err(OntogenError::new("command.missing_param", "give `ops` or `ops_file`")
                .subjects(["ops", "ops_file"])
                .hint("[{\"op\": \"set_brief\", \"brief\": \"...\"}]"))
        }
    };
    let (mut list, reason, addresses) = match raw {
        Value::Object(mut m) if m.contains_key("ops") => {
            let reason = m.remove("reason").and_then(|r| r.as_str().map(str::to_string));
            let addresses =
                m.remove("addresses").and_then(|a| a.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())).unwrap_or_default();
            (m.remove("ops").unwrap_or(Value::Null), reason, addresses)
        }
        other => (other, None, Vec::new()),
    };
    if list.is_object() {
        list = Value::Array(vec![list]);
    }
    match list {
        Value::Array(a) => Ok((a, reason, addresses)),
        other => Err(OntogenError::new("command.invalid_param", format!("`ops` must be a list of ops, got `{other}`")).subject("ops")),
    }
}

/// A revision's ops that are valid JSON with every time converted, with the index each had in the
/// submitted list; the failures are diagnostics with the index of the op.
pub(crate) fn parse_op_list(ctx: &TimeCtx, raw: Vec<Value>) -> (Vec<MotionOp>, Vec<usize>, Vec<Value>, Vec<Value>) {
    let mut ops = Vec::new();
    let mut indices = Vec::new();
    let mut diags = Vec::new();
    let mut resolved = Vec::new();
    for (i, mut v) in raw.into_iter().enumerate() {
        if let Err(e) = convert_op_times(ctx, &mut v, i, &mut resolved) {
            diags.push(diag_json(&e.code, Severity::Error, &e.message, &e.subjects, Some(i), &[], e.hint.as_deref()));
            continue;
        }
        match serde_json::from_value::<MotionOp>(v.clone()) {
            Ok(op) => {
                ops.push(op);
                indices.push(i);
            }
            Err(e) => diags.push(op_shape_diag(&v, &e.to_string(), i)),
        }
    }
    (ops, indices, diags, resolved)
}

fn op_shape_diag(v: &Value, message: &str, index: usize) -> Value {
    let table = super::motion_vocab::OPS;
    let name = v.get("op").and_then(Value::as_str);
    match name {
        None => diag_json(
            "motion.op",
            Severity::Error,
            "an op needs an `op` name",
            &[],
            Some(index),
            &[],
            Some("write {\"op\": \"set_brief\", ...}; `motion.vocabulary` with `topics: ops` lists them"),
        ),
        Some(n) if !table.iter().any(|o| o.0 == n) => {
            let near = nearest(table.iter().map(|o| format!("{} ({})", o.0, o.1)), n, 5);
            diag_json(
                "motion.op",
                Severity::Error,
                &format!("there is no op `{n}`"),
                &[n.to_string()],
                Some(index),
                &near,
                Some(&format!("nearest ops: {}", near.join(", "))),
            )
        }
        Some(n) => {
            let fields: Vec<String> = table
                .iter()
                .find(|o| o.0 == n)
                .map(|o| {
                    let mut f: Vec<_> = o.3.iter().collect();
                    f.sort_by_key(|(_, required)| !*required);
                    f.iter().map(|(name, required)| if *required { format!("{name} (required)") } else { (*name).to_string() }).collect()
                })
                .unwrap_or_default();
            diag_json(
                "motion.op",
                Severity::Error,
                &format!("op `{n}`: {message}"),
                &[n.to_string()],
                Some(index),
                &[],
                Some(&format!("`{n}` has the fields: {}", fields.join(", "))),
            )
        }
    }
}

/// Round every fractional number to a micrometre or a millionth; see `pose_support::tidy`.
pub(crate) fn tidy(v: Value) -> Value {
    super::pose_support::tidy(v)
}

/// The canonical JSON value of `v` (`null` if it cannot be serialised).
pub(crate) fn canonical<T: serde::Serialize>(v: &T) -> Value {
    thrum_gen_motion::canonical_value(v).unwrap_or(Value::Null)
}

/// Write `text` to `path`, creating the parent directory.
pub(crate) fn write_text(path: &str, text: &str) -> Result<()> {
    if let Some(parent) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| io_error("io.write_failed", "create the directory of", path, e))?;
    }
    crate::session::write_atomic(Path::new(path), text.as_bytes())
}
