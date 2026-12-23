//! What the analysis commands share: thresholds, watches and frames, the cached sample set,
//! result limits, `data_out` files and the evidence emitter.

use super::motion_compose::{evidence_id, manifest_entry, merge_evidence, save_image};
use super::motion_frame_cmds::{out_dir_of, Loaded};
use super::motion_support::write_text;
use super::{def, opt, ParamSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_observe::constants::STEP_S;
use thrum_gen_observe::{sample_set_shared, SampleRequest, SampleSet, Thresholds, TrailFrame, Watch};

// ------------------------------------------------------------------ parameters

pub(super) fn thresholds_param() -> ParamSpec {
    opt("thresholds", Ty::Json, "Overrides of observatory constants by name, e.g. `{\"slip_max_L_s\": 0.2}`; every constant used is echoed in the result.")
}

pub(super) fn span_params() -> Vec<ParamSpec> {
    vec![
        opt("from", Ty::Str, "Start of the interval (a time point); default 0."),
        opt("to", Ty::Str, "End of the interval; default the end."),
        opt("beat", Ty::Str, "A beat id: shorthand for `from = beat:<id>`, `to = beat:<id>:end`."),
    ]
}

pub(super) fn watch_params() -> Vec<ParamSpec> {
    vec![
        opt("landmarks", Ty::List, "Landmark ids or `@group`; `@default` is head, body, com, every effector and every chain tip."),
        opt("controls", Ty::List, "Control or channel ids."),
        opt("frame", Ty::Json, "The frame positions are taken in: `world` (default), `root`, `parent:<control>`, or `{\"kind\": \"parent\", \"control\": c}`."),
    ]
}

pub(super) fn detail_params() -> Vec<ParamSpec> {
    vec![
        def("detail", Ty::Enum(&["summary", "standard", "full"]), "standard", "How much of each item is returned."),
        opt("limit", Ty::U64, "Most items of each long array; the rest is counted in `truncated`."),
    ]
}

pub(super) fn data_out_param() -> ParamSpec {
    opt("data_out", Ty::Path, "Write the numeric series to this JSON file instead of returning them.")
}

// ------------------------------------------------------------------ small parsers

pub(super) fn thresholds_of(p: &Params) -> Result<Thresholds> {
    let Some(v) = p.json("thresholds") else { return Ok(Thresholds::defaults()) };
    let o = v
        .as_object()
        .ok_or_else(|| OntogenError::new("command.invalid_param", "`thresholds` must be an object of constant names to numbers").subject("thresholds"))?;
    let mut m = BTreeMap::new();
    for (k, x) in o {
        let n = x.as_f64().ok_or_else(|| OntogenError::new("observe.constant_value", format!("`{k}` must be a number")).subject(k.as_str()))?;
        m.insert(k.clone(), n as f32);
    }
    Thresholds::with_overrides(&m)
}

pub(super) fn parse_frame(v: Option<&Value>) -> Result<TrailFrame> {
    match v {
        None | Some(Value::Null) => Ok(TrailFrame::World {}),
        Some(Value::String(s)) => match s.as_str() {
            "world" => Ok(TrailFrame::World {}),
            "root" => Ok(TrailFrame::Root {}),
            other => match other.strip_prefix("parent:") {
                Some(c) => Ok(TrailFrame::Parent { control: c.to_string() }),
                None => Err(OntogenError::new("command.invalid_param", format!("`{other}` is not a frame"))
                    .subject("frame")
                    .hint("world, root, parent:<control> or {\"kind\": \"parent\", \"control\": ...}")),
            },
        },
        Some(o) => {
            serde_json::from_value(o.clone()).map_err(|e| OntogenError::new("command.invalid_param", format!("`frame` is not a frame: {e}")).subject("frame"))
        }
    }
}

pub(super) fn watch_of(p: &Params, default: &[&str]) -> Result<Watch> {
    let landmarks = p.list("landmarks").filter(|v| !v.is_empty()).unwrap_or_else(|| default.iter().map(|s| (*s).to_string()).collect());
    Ok(Watch { landmarks, controls: p.list("controls").unwrap_or_default(), region: None })
}

pub(super) fn frame_json(f: &TrailFrame) -> Value {
    serde_json::to_value(f).unwrap_or(Value::Null)
}

// ------------------------------------------------------------------ sample sets

/// The sample set of `from..=to` at `step`, kept in the session under (compile key, range, step).
pub(super) fn sample_cached(s: &mut Session, l: &Loaded, from: f32, to: f32, step: f32) -> Result<Arc<SampleSet>> {
    sample_for(s, &l.compiled.key, &l.sel.perf, &l.compiled.compiled, from, to, step)
}

/// [`sample_cached`] for any performance compiled under `key`.
pub(super) fn sample_for(
    s: &mut Session,
    key: &str,
    perf: &thrum_gen_motion::Performance,
    compiled: &crate::session::SharedCompiled,
    from: f32,
    to: f32,
    step: f32,
) -> Result<Arc<SampleSet>> {
    let k = format!("{key}|{from:.5}|{to:.5}|{step:.6}");
    if let Some(x) = s.samples_get(&k) {
        return Ok(x);
    }
    let set = Arc::new(sample_set_shared(Arc::new(perf.clone()), compiled.clone(), &SampleRequest { from, to, step, extra: Vec::new() })?);
    s.samples_put(k, set.clone());
    Ok(set)
}

/// The whole performance at the thresholds' step (1/60 s by default).
pub(super) fn whole_set(s: &mut Session, l: &Loaded, th: &Thresholds) -> Result<Arc<SampleSet>> {
    sample_cached(s, l, 0.0, l.compiled.compiled.duration(), th.get(STEP_S))
}

// ------------------------------------------------------------------ results

pub(super) fn limit_of(p: &Params, default: usize) -> usize {
    p.u64("limit").map_or(default, |n| n as usize)
}

/// Keep at most `limit` items; returns the kept ones and how many were left out.
pub(super) fn cut<T>(mut v: Vec<T>, limit: usize) -> (Vec<T>, usize) {
    let n = v.len().saturating_sub(limit);
    v.truncate(limit);
    (v, n)
}

pub(super) fn summary_only(p: &Params) -> bool {
    p.str("detail") == Some("summary")
}

/// Write `data` to `data_out` when given and return `Some(path)`; otherwise `None`.
pub(super) fn data_out(p: &Params, data: &Value) -> Result<Option<String>> {
    let Some(path) = p.str("data_out") else { return Ok(None) };
    if let Some(parent) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| OntogenError::new("io.write_failed", format!("cannot create `{}`: {e}", parent.display())))?;
    }
    write_text(path, &serde_json::to_string_pretty(data)?)?;
    Ok(Some(path.to_string()))
}

/// Round for output: finite numbers to 6 significant decimals.
pub(super) fn num(x: f32) -> Value {
    if x.is_finite() {
        json!((f64::from(x) * 1e6).round() / 1e6)
    } else {
        Value::Null
    }
}

pub(super) fn nums(v: &[f32]) -> Value {
    Value::Array(v.iter().map(|x| num(*x)).collect())
}

// ------------------------------------------------------------------ evidence

/// Writes images, keeps their manifest entries and merges them into `evidence.json`.
pub(super) struct Emitter {
    pub dir: Option<PathBuf>,
    pub manifest: Vec<Value>,
    pub files: Vec<Value>,
}

impl Emitter {
    pub fn new(p: &Params) -> Emitter {
        Emitter { dir: out_dir_of(p), manifest: Vec::new(), files: Vec::new() }
    }

    /// The path for an image named `default_name` unless `explicit` is given.
    pub fn path(&self, explicit: Option<&str>, default_name: &str) -> PathBuf {
        match explicit {
            Some(o) => PathBuf::from(o),
            None => self.dir.clone().unwrap_or_default().join(default_name),
        }
    }

    /// Save `img` to `path` and record it; returns the evidence id.
    #[allow(clippy::too_many_arguments)]
    pub fn write(
        &mut self,
        img: &TextureImage,
        path: &Path,
        command: &str,
        args: &Value,
        compile_key: &str,
        pass: &str,
        overlays: &[String],
        times: &[f32],
        camera: Value,
        numbers: Value,
    ) -> Result<String> {
        let hash = save_image(img, path)?;
        let id = evidence_id(command, args, compile_key, pass);
        self.manifest.push(manifest_entry(&id, &path.display().to_string(), &hash, camera, times, pass, overlays, numbers));
        self.files.push(json!({ "path": path.display().to_string(), "kind": "png", "hash": hash, "width": img.width, "height": img.height }));
        if self.dir.is_none() {
            self.dir = path.parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf);
        }
        Ok(id)
    }

    /// Put `images` and `files` into `out` and merge the manifest into the directory's `evidence.json`.
    pub fn finish(self, out: &mut Map<String, Value>) -> Result<()> {
        if let Some(d) = &self.dir {
            if !self.manifest.is_empty() {
                merge_evidence(d, &self.manifest)?;
            }
        }
        out.insert("images".into(), json!(self.manifest));
        if !self.files.is_empty() {
            out.insert("files".into(), json!(self.files));
        }
        Ok(())
    }
}

/// The overridden constants by name (the defaults are not echoed).
pub(super) fn overrides_json(th: &Thresholds) -> Value {
    json!(th.overrides().iter().map(|k| (k.clone(), th.get(k))).collect::<BTreeMap<_, _>>())
}

/// `[performance]`, `[creature]`, `[layers]` and the mesh quality of the body the analysis binds to.
pub(super) fn analysis_base() -> Vec<ParamSpec> {
    let mut v = super::motion_support::performance_params();
    v.extend(super::motion_support::creature_params(true));
    v.push(super::motion_support::layers_param());
    v.push(def(
        "quality",
        Ty::Enum(super::handlers::QUALITIES),
        "low",
        "Mesh quality of the creature the performance is compiled against (an analysis never draws).",
    ));
    v
}

/// Run a registered command with `params` against the session, as a composite does: the compile
/// and sample caches of the session make the repeated loads cheap.
pub(super) fn call(s: &mut Session, name: &str, params: Value) -> Result<Value> {
    let specs = super::registry();
    let spec = specs.iter().find(|c| c.name == name).ok_or_else(|| OntogenError::new("command.unknown", format!("unknown command `{name}`")).subject(name))?;
    let map: Map<String, Value> = params.as_object().cloned().unwrap_or_default().into_iter().filter(|(_, v)| !v.is_null()).collect();
    let p = Params::build(spec, &map)?;
    (spec.handler)(s, &p)
}
