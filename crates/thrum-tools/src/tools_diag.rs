//! Tool family: diagnostics, hot reload, shaders, evaluation, and the tool catalogue.
use crate::session::{kind_of, NoParams, Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use thrum_core::hash::hex;

// ------------------------------------------------------------------ log capture

#[derive(Clone, Debug, serde::Serialize)]
pub struct LogLine {
    pub seq: u64,
    pub level: String,
    pub target: String,
    pub message: String,
}

static LOGS: OnceLock<Mutex<(u64, VecDeque<LogLine>)>> = OnceLock::new();

fn logs() -> &'static Mutex<(u64, VecDeque<LogLine>)> {
    LOGS.get_or_init(|| Mutex::new((0, VecDeque::new())))
}

struct Capture;

struct Visitor(String);

impl tracing::field::Visit for Visitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?} {}", self.0);
        } else {
            self.0.push_str(&format!("{}={value:?} ", field.name()));
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        let mut v = Visitor(String::new());
        event.record(&mut v);
        if let Ok(mut g) = logs().lock() {
            g.0 += 1;
            let seq = g.0;
            g.1.push_back(LogLine {
                seq,
                level: event.metadata().level().to_string(),
                target: event.metadata().target().to_string(),
                message: v.0.trim().to_string(),
            });
            if g.1.len() > 2000 {
                g.1.pop_front();
            }
        }
    }
}

/// Install structured logging: human-readable lines on stderr (filtered by
/// `THRUM_LOG`, default `info`) plus an in-memory ring served by `diag.logs`.
pub fn init_logging() {
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::try_from_env("THRUM_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,wgpu_core=warn,wgpu_hal=warn,naga=warn"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_target(false).compact())
        .with(Capture)
        .try_init();
}

// ------------------------------------------------------------------ parameters

#[derive(Deserialize, JsonSchema)]
struct LogQuery {
    /// Maximum lines, newest kept (default 100).
    limit: Option<usize>,
    /// Minimum level: error, warn, info, debug.
    level: Option<String>,
    /// Only lines with a sequence number greater than this.
    since: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct Limit {
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct CreatureRef {
    creature: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Bundle {
    /// Output directory for the bundle (default `bundle`).
    dir: Option<String>,
    /// Include multiview renders of each creature (default true).
    renders: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct WatchAdd {
    /// File or directory to watch.
    path: String,
    /// creature, shader, lighting or reference. Guessed from the path when omitted.
    kind: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ShaderReload {
    /// Path of a WGSL file to load as the scene shader.
    scene_path: Option<String>,
    /// Path of a WGSL file to load as the post shader.
    post_path: Option<String>,
    /// Or WGSL source text directly.
    scene_source: Option<String>,
    post_source: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ToolsList {
    /// Only tools of this family: inspect, modify, simulation, render, reference, asset, diagnostics.
    family: Option<String>,
    /// Include each tool's JSON Schema for its parameters (default true).
    schemas: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct EvalRun {
    creature: Option<String>,
    /// Scenario id, or omit to run the whole library.
    scenario: Option<String>,
    /// `compare` (default) compares against the stored baseline; `set` stores this run as the baseline; `none` skips baselines.
    baseline: Option<String>,
    /// Directory for stored results (default `eval`).
    dir: Option<String>,
    /// Run each scenario twice to verify determinism (default true).
    check_determinism: Option<bool>,
    /// Capture a contact sheet of each scenario (default false).
    capture: Option<bool>,
}

fn level_rank(l: &str) -> u8 {
    match l.to_ascii_lowercase().as_str() {
        "error" => 0,
        "warn" => 1,
        "info" => 2,
        "debug" => 3,
        _ => 4,
    }
}

fn write_json(path: &std::path::Path, v: &Value) -> Result<(), ToolError> {
    std::fs::write(path, serde_json::to_string_pretty(v).map_err(|e| ToolError::failed(e.to_string()))?)
        .map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))
}

/// The machine-readable API description.
pub fn catalogue(family: Option<&str>, schemas: bool) -> Value {
    let tools: Vec<Value> = crate::registry()
        .iter()
        .filter(|t| family.map(|f| f == t.family).unwrap_or(true))
        .map(|t| {
            let mut v = json!({"id": t.id, "family": t.family, "summary": t.summary});
            if schemas {
                v["params"] = (t.schema)();
            }
            v
        })
        .collect();
    json!({
        "protocol": "JSON-RPC 2.0",
        "transport": {"http": "POST http://127.0.0.1:<port>/rpc", "events": "ws://127.0.0.1:<port + 1>/ (JSON messages tagged by `type`: trace, tool, reload)", "default_port": 7878},
        "result": "On success the JSON-RPC `result` is the tool's structured result. On failure the `error` object carries `code` (-32601 unknown tool, -32602 invalid parameters, -32000 tool failure), `message`, and often `data.errors`.",
        "conventions": {"up": "+Y", "forward": "+Z (a creature at yaw 0 faces +Z)", "left": "+X", "units": "metres, seconds, radians (degrees only where a name ends in _deg)", "ticks_per_second": thrum_sim::TICKS_PER_SECOND, "colors": "sRGB triples in 0..1 in definitions"},
        "count": tools.len(),
        "tools": tools,
    })
}

fn eval_run(s: &mut Session, p: EvalRun) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let def = s.creature(&id)?.def.clone();
    let scenarios = match &p.scenario {
        Some(sid) => vec![thrum_eval::by_id(sid).ok_or_else(|| {
            ToolError::invalid(format!("unknown scenario `{sid}`; known: {:?}", thrum_eval::library().iter().map(|x| x.id.clone()).collect::<Vec<_>>()))
        })?],
        None => thrum_eval::library(),
    };
    let store = thrum_eval::Store::new(
        s.out_path(&format!("{}/.keep", p.dir.clone().unwrap_or_else(|| "eval".into())))?.parent().map(|d| d.to_path_buf()).unwrap_or_default(),
    );
    let mode = p.baseline.unwrap_or_else(|| "compare".into());
    let mut results = Vec::new();
    let mut comparisons = Vec::new();
    let mut rows = Vec::new();
    for sc in &scenarios {
        let out = if p.check_determinism.unwrap_or(true) { thrum_eval::run_checked(sc, &def) } else { thrum_eval::run(sc, &def, &mut |_| {}) }
            .map_err(|e| ToolError::failed(format!("{}: {e}", sc.id)))?;
        let saved = store.save_result(&out, &format!("revision {}", s.creature(&id)?.revisions.head().id)).map_err(|e| ToolError::failed(e.to_string()))?;
        let mut row = json!({"scenario": sc.id, "passed": out.result.passed, "deterministic": out.result.deterministic, "final_hash": out.result.final_hash, "result_file": saved,
            "expectations": out.result.expectations.iter().map(|e| json!({"passed": e.passed, "detail": e.detail})).collect::<Vec<_>>(),
            "actors": out.result.actors.iter().map(|a| json!({"id": a.id, "scores": a.scores, "metrics": a.metrics, "timeline": a.behavior["timeline"]})).collect::<Vec<_>>(),
            "differences": out.result.differences});
        match mode.as_str() {
            "set" => {
                let path = store.set_baseline(&out.result).map_err(|e| ToolError::failed(e.to_string()))?;
                row["baseline"] = json!({"set": path});
            }
            "compare" => match store.load_baseline(&def.id, &sc.id).map_err(|e| ToolError::failed(e.to_string()))? {
                Some(base) => {
                    let cmp = thrum_eval::compare_to_baseline(&base, &out.result, &thrum_eval::Tolerances::default());
                    row["baseline"] = json!({"clean": cmp.clean, "regressions": cmp.regressions, "improvements": cmp.improvements, "expectation_regressions": cmp.expectation_regressions, "hash_changed": cmp.hash_changed});
                    comparisons.push(cmp);
                }
                None => row["baseline"] = json!({"missing": true, "hint": "run with baseline: \"set\" to record one"}),
            },
            _ => {}
        }
        if p.capture.unwrap_or(false) {
            // Re-run on a private world, capturing frames for a contact sheet.
            let mut world = thrum_eval::setup(sc, &def).map_err(|e| ToolError::failed(e.to_string()))?;
            std::mem::swap(&mut s.world, &mut world);
            s.uploaded.clear();
            let dir = format!("{}/{}/{}/frames", p.dir.clone().unwrap_or_else(|| "eval".into()), def.id, sc.id);
            let captured =
                s.call("render.sequence", json!({"dir": dir, "seconds": sc.duration, "every": 30, "size": 320, "contact_frames": 16, "save_frames": false}));
            std::mem::swap(&mut s.world, &mut world);
            s.uploaded.clear();
            row["contact_sheet"] = captured.map(|v| v["contact_sheet"].clone()).unwrap_or(Value::Null);
        }
        rows.push(row);
        results.push(out.result);
    }
    let report = thrum_eval::markdown(&results, &comparisons);
    let report_path = s.out_path(&format!("{}/{}/report.md", p.dir.unwrap_or_else(|| "eval".into()), def.id))?;
    std::fs::write(&report_path, report).map_err(|e| ToolError::failed(e.to_string()))?;
    let regressions: usize = comparisons.iter().map(|c| c.regressions.len() + c.expectation_regressions.len()).sum();
    Ok(
        json!({"creature": def.id, "scenarios": rows, "passed": results.iter().filter(|r| r.passed).count(), "total": results.len(), "regressions": regressions, "report": report_path,
        "disclaimer": "Automated scores measure specific defects; they do not establish that the motion looks alive. Use the report's human review section."}),
    )
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!("tools.list", "diagnostics", "The machine-readable catalogue of every tool with its parameter schema.", ToolsList, |_, p| Ok(catalogue(p.family.as_deref(), p.schemas.unwrap_or(true)))),
        tool!("diag.logs", "diagnostics", "Recent structured log lines.", LogQuery, |_, p| {
            let max = level_rank(p.level.as_deref().unwrap_or("debug"));
            let g = logs().lock().map_err(|_| ToolError::failed("log buffer poisoned"))?;
            let lines: Vec<&LogLine> = g.1.iter().filter(|l| level_rank(&l.level) <= max && p.since.map(|s| l.seq > s).unwrap_or(true)).collect();
            let tail: Vec<_> = lines.into_iter().rev().take(p.limit.unwrap_or(100).min(2000)).rev().collect();
            Ok(json!({"lines": tail, "last_seq": g.0}))
        }),
        tool!("diag.perf", "diagnostics", "Measured performance: simulation tick time, render time, studio frame time, last build timings per artifact.", NoParams, |s, _| {
            let builds: Vec<Value> = s.world.creatures.iter().map(|c| json!({"creature": c.id, "artifacts": c.deps.describe()["nodes"], "mesh": c.assets.stats})).collect();
            Ok(json!({"timings": s.perf.report(), "builds": builds, "uptime_s": s.started.elapsed().as_secs_f32(), "note": "all values are measured on this machine in this session"}))
        }),
        tool!("diag.validation", "diagnostics", "Recent validation failures: rejected edits, files and shaders, with their errors.", Limit, |s, p| {
            let v: Vec<_> = s.validation.iter().rev().take(p.limit.unwrap_or(50)).rev().collect();
            Ok(json!({"failures": v, "anatomy_issues": s.world.creatures.iter().map(|c| json!({"creature": c.id, "issues": c.assets.blueprint.issues})).collect::<Vec<_>>()}))
        }),
        tool!("diag.dependencies", "diagnostics", "The artifact dependency graph of a creature and its invalidation log: what each edit caused to be rebuilt.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            let c = s.creature(&id)?;
            Ok(json!({"generated": c.def.generator.is_some(), "graph": c.deps.describe(), "invalidations": c.deps.log()}))
        }),
        tool!("diag.hot_reload", "diagnostics", "Hot-reload events with status, errors, latency from file save to live, and what was rebuilt.", Limit, |s, p| {
            Ok(json!({"events": s.reload_log.recent(p.limit.unwrap_or(50)), "last_error": s.reload_log.last_error(), "watched": s.watched.iter().map(|w| json!({"path": w.path, "kind": w.kind})).collect::<Vec<_>>()}))
        }),
        tool!("diag.shader_errors", "diagnostics", "The most recent shader compilation error, if the last shader reload was rejected.", NoParams, |s, _| {
            Ok(json!({"error": s.renderer.last_shader_error, "status": if s.renderer.last_shader_error.is_some() { "last reload rejected; previous pipelines are live" } else { "ok" }}))
        }),
        tool!("diag.adapter", "diagnostics", "The GPU adapter and backend actually in use.", NoParams, |s, _| Ok(serde_json::to_value(&s.adapter).unwrap_or(Value::Null))),
        tool!("diag.tool_history", "diagnostics", "Recent tool calls with parameters, outcome and duration.", Limit, |s, p| {
            let v: Vec<_> = s.tool_log.iter().rev().take(p.limit.unwrap_or(50)).rev().collect();
            Ok(json!({"calls": v, "total": s.tool_seq}))
        }),
        tool!("diag.bundle", "diagnostics", "Export a complete reproducible diagnostic bundle: definitions, revisions, snapshot, recordings, trace, logs, performance, adapter, shaders, renders.", Bundle, |s, p| {
            let dir_name = p.dir.unwrap_or_else(|| "bundle".into());
            let dir = s.out_path(&format!("{dir_name}/manifest.json"))?.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            let mut files = Vec::new();
            let put = |name: &str, v: Value, files: &mut Vec<String>| -> Result<(), ToolError> {
                write_json(&dir.join(name), &v)?;
                files.push(name.to_string());
                Ok(())
            };
            for c in &s.world.creatures {
                put(&format!("creature.{}.json", c.id), serde_json::to_value(&c.def).unwrap_or(Value::Null), &mut files)?;
                put(&format!("creature.{}.revisions.json", c.id), json!({"history": c.revisions.history(), "rejected": c.revisions.rejected().collect::<Vec<_>>()}), &mut files)?;
                put(&format!("creature.{}.state.json", c.id), json!({"mind": c.mind.explain(), "intent": c.intent, "body": c.feedback, "motor": c.frame.diag, "issues": c.assets.blueprint.issues, "dependencies": c.deps.describe(), "invalidations": c.deps.log()}), &mut files)?;
            }
            put("snapshot.json", serde_json::to_value(s.world.snapshot()).unwrap_or(Value::Null), &mut files)?;
            for (name, rec) in &s.recordings {
                put(&format!("recording.{name}.json"), serde_json::to_value(rec).unwrap_or(Value::Null), &mut files)?;
            }
            put("trace.json", serde_json::to_value(&s.world.trace).unwrap_or(Value::Null), &mut files)?;
            let log_lines: Vec<LogLine> = logs().lock().map(|g| g.1.iter().cloned().collect()).unwrap_or_default();
            put("logs.json", json!(log_lines), &mut files)?;
            put("perf.json", s.perf.report(), &mut files)?;
            put("adapter.json", serde_json::to_value(&s.adapter).unwrap_or(Value::Null), &mut files)?;
            put("tool_history.json", json!(s.tool_log), &mut files)?;
            put("hot_reload.json", json!(s.reload_log.recent(256)), &mut files)?;
            put("validation.json", json!(s.validation), &mut files)?;
            std::fs::write(dir.join("scene.wgsl"), &s.renderer.scene_src).map_err(|e| ToolError::failed(e.to_string()))?;
            std::fs::write(dir.join("post.wgsl"), &s.renderer.post_src).map_err(|e| ToolError::failed(e.to_string()))?;
            files.push("scene.wgsl".into());
            files.push("post.wgsl".into());
            if p.renders.unwrap_or(true) {
                let ids: Vec<String> = s.world.creatures.iter().map(|c| c.id.clone()).collect();
                for id in ids {
                    let r = s.call("render.views", json!({"creature": id, "dir": format!("{dir_name}/views.{id}"), "size": 480}))?;
                    files.push(format!("views.{id}/ ({} views)", r["views"].as_array().map(|a| a.len()).unwrap_or(0)));
                }
            }
            let manifest = json!({
                "thrum_format_version": thrum_core::FORMAT_VERSION, "tick": s.world.tick, "state_hash": hex(s.world.state_hash()),
                "environment": s.world.env, "lighting": s.lighting, "camera": s.camera, "files": files,
                "reproduce": "Load snapshot.json with `sim.snapshot_load`, or replay any recording.*.json with `sim.replay {path}`; state hashes in the recording verify the reproduction. Rendered pixels are not guaranteed identical across GPUs or drivers.",
            });
            write_json(&dir.join("manifest.json"), &manifest)?;
            Ok(json!({"dir": dir, "files": manifest["files"]}))
        }),
        tool!("watch.add", "diagnostics", "Watch a file or directory for hot reload (creature definitions, shaders, lighting, reference sets).", WatchAdd, |s, p| {
            let full = s.in_path(&p.path);
            if !full.exists() {
                return Err(ToolError::invalid(format!("{} does not exist", full.display())));
            }
            let kind = p.kind.unwrap_or_else(|| if full.is_dir() { "directory".to_string() } else { kind_of(&full).to_string() });
            s.watch(&full, &kind)?;
            Ok(json!({"watching": full, "kind": kind}))
        }),
        tool!("shader.reload", "diagnostics", "Compile and swap in WGSL shaders. An invalid shader is rejected with the compiler error and the previous pipelines keep running.", ShaderReload, |s, p| {
            let read = |s: &Session, path: &Option<String>| -> Result<Option<String>, ToolError> {
                match path {
                    Some(p) => std::fs::read_to_string(s.in_path(p)).map(Some).map_err(|e| ToolError::failed(e.to_string())),
                    None => Ok(None),
                }
            };
            let scene = p.scene_source.or(read(s, &p.scene_path)?);
            let post = p.post_source.or(read(s, &p.post_path)?);
            let t = std::time::Instant::now();
            match s.renderer.set_shaders(scene.as_deref(), post.as_deref()) {
                Ok(()) => Ok(json!({"applied": true, "ms": t.elapsed().as_secs_f32() * 1e3})),
                Err(e) => {
                    s.fail_validation("shader.reload", vec![e.to_string()]);
                    Err(ToolError::failed("shader rejected; the previous pipelines keep running").with(json!({"errors": [e.to_string()]})))
                }
            }
        }),
        tool!("eval.list", "diagnostics", "The built-in evaluation scenarios.", NoParams, |_, _| {
            Ok(json!(thrum_eval::library().iter().map(|s| json!({"id": s.id, "title": s.title, "description": s.description, "duration": s.duration, "expectations": s.expect.len()})).collect::<Vec<_>>()))
        }),
        tool!("eval.run", "diagnostics", "Run evaluation scenarios headlessly: motion-quality metrics, expectations, scores, stored results and baseline comparison.", EvalRun, eval_run),
    ]
}
