//! `thrum`: the headless command line. Every subcommand goes through the same tool
//! registry as the JSON-RPC server and the studio.
mod demo;
mod dev;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use thrum_render::Gpu;
use thrum_tools::{server, Session, ToolError};

#[derive(Parser)]
#[command(name = "thrum", about = "Thrum headless tools: inspect, modify, simulate, render, compare, diagnose")]
pub struct Cli {
    /// Repository / asset root that relative input paths resolve against.
    #[arg(long, global = true, default_value = ".")]
    pub root: PathBuf,
    /// Directory for output files.
    #[arg(long, global = true, default_value = "out")]
    pub out: PathBuf,
    /// Talk to a running Thrum (studio or `thrum serve`) instead of an in-process session.
    #[arg(long, global = true)]
    pub url: Option<String>,
    /// Creature definition files to load into an in-process session before running.
    #[arg(long, global = true)]
    pub load: Vec<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Call one tool, e.g. `thrum call creature.set_param "{\"path\":\"ear.length\",\"value\":0.12}"`.
    Call { method: String, params: Option<String> },
    /// Run a script: a JSON array of `{ "method": ..., "params": ... }` calls.
    Run { script: PathBuf },
    /// Run a headless session with the JSON-RPC server.
    Serve {
        #[arg(long, default_value_t = 7878)]
        port: u16,
        /// Start with the simulation running.
        #[arg(long)]
        run: bool,
        /// Restore simulation state from a snapshot file.
        #[arg(long)]
        restore: Option<String>,
    },
    /// Print the tool catalogue, or write the API documentation files.
    Tools {
        #[arg(long)]
        family: Option<String>,
        /// Write `api.json` and `api.md` into this directory.
        #[arg(long)]
        write_docs: Option<PathBuf>,
    },
    /// Run the evaluation scenarios for a creature.
    Eval {
        #[arg(long)]
        scenario: Option<String>,
        /// compare, set or none.
        #[arg(long, default_value = "compare")]
        baseline: String,
        #[arg(long)]
        capture: bool,
    },
    /// Measure simulation and rendering performance.
    Bench {
        #[arg(long, default_value_t = 3000)]
        ticks: u64,
        #[arg(long, default_value_t = 200)]
        frames: u32,
    },
    /// Record the simulation to an MP4 (needs ffmpeg). Optionally run a script of tool calls first.
    Video {
        /// Output file, e.g. `walk.mp4` (relative to the output directory).
        path: String,
        #[arg(long, default_value_t = 10.0)]
        seconds: f32,
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// Frame size as WxH.
        #[arg(long, default_value = "960x720")]
        size: String,
        /// A JSON array of tool calls to run before recording (load, step, inject stimuli).
        #[arg(long)]
        script: Option<PathBuf>,
        /// Named view (front, side, rear, three_quarter, top) or a camera object as JSON.
        #[arg(long, default_value = "three_quarter")]
        camera: String,
        /// Overlays as JSON, e.g. `{"gaze":true}` or `true`.
        #[arg(long)]
        overlays: Option<String>,
    },
    /// Run the end-to-end integration demonstration.
    Demo {
        /// Launch the studio and drive it over JSON-RPC instead of running headless.
        #[arg(long)]
        studio: bool,
        /// Path to a Blender executable for the interoperability steps.
        #[arg(long)]
        blender: Option<PathBuf>,
        #[arg(long, default_value_t = 7878)]
        port: u16,
    },
    /// Build-and-relaunch loop for engine code changes, with state restoration.
    Dev {
        #[arg(long, default_value_t = 7878)]
        port: u16,
        /// Extra arguments passed to the studio.
        #[arg(last = true)]
        studio_args: Vec<String>,
    },
}

/// Something that can run tools: an in-process session or a remote one.
pub enum Caller {
    Local(Box<Session>),
    Remote(String),
}

impl Caller {
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ToolError> {
        match self {
            Caller::Local(s) => s.call(method, params),
            Caller::Remote(url) => server::rpc_call(url, method, params),
        }
    }
}

pub fn local_session(cli: &Cli) -> Result<Session, String> {
    let gpu = Gpu::headless().map_err(|e| e.to_string())?;
    let root = cli.root.canonicalize().unwrap_or_else(|_| cli.root.clone());
    let out = if cli.out.is_absolute() { cli.out.clone() } else { root.join(&cli.out) };
    let mut s = Session::new(&gpu, root, out).map_err(|e| e.to_string())?;
    for path in &cli.load {
        s.call("creature.create", json!({"path": path, "watch": false})).map_err(|e| format!("{path}: {e} {}", e.data))?;
    }
    Ok(s)
}

fn caller(cli: &Cli) -> Result<Caller, String> {
    match &cli.url {
        Some(url) => Ok(Caller::Remote(url.clone())),
        None => Ok(Caller::Local(Box::new(local_session(cli)?))),
    }
}

fn print(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn fail(e: &ToolError) -> i32 {
    eprintln!("{}", serde_json::to_string_pretty(&json!({"error": e})).unwrap_or_default());
    1
}

fn markdown_docs(cat: &Value) -> String {
    let mut out = String::from("# Thrum tool API\n\nGenerated by `thrum tools --write-docs docs`. Do not edit by hand.\n\n");
    out.push_str(&format!(
        "Protocol: {}. Send `POST http://127.0.0.1:7878/rpc` with a JSON-RPC 2.0 body; subscribe to `ws://127.0.0.1:7879/` for events. The same tools are available as `thrum call <id> <params json>`.\n\n",
        cat["protocol"].as_str().unwrap_or("")
    ));
    out.push_str(&format!("Results: {}\n\n", cat["result"].as_str().unwrap_or("")));
    out.push_str("Conventions:\n\n");
    if let Some(c) = cat["conventions"].as_object() {
        for (k, v) in c {
            out.push_str(&format!("- `{k}`: {}\n", v.as_str().map(String::from).unwrap_or_else(|| v.to_string())));
        }
    }
    let mut family = String::new();
    for t in cat["tools"].as_array().into_iter().flatten() {
        let f = t["family"].as_str().unwrap_or("");
        if f != family {
            family = f.to_string();
            out.push_str(&format!("\n## {family}\n"));
        }
        out.push_str(&format!("\n### `{}`\n\n{}\n\n", t["id"].as_str().unwrap_or(""), t["summary"].as_str().unwrap_or("")));
        let props = t["params"]["properties"].as_object();
        let required: Vec<&str> = t["params"]["required"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        match props {
            Some(p) if !p.is_empty() => {
                out.push_str("| parameter | type | required | description |\n|---|---|---|---|\n");
                for (name, spec) in p {
                    let ty = match &spec["type"] {
                        Value::String(s) => s.clone(),
                        Value::Array(a) => a.iter().filter_map(|x| x.as_str()).filter(|x| *x != "null").collect::<Vec<_>>().join(" or "),
                        _ => "any".into(),
                    };
                    let doc = spec["description"].as_str().unwrap_or("").replace("\n", " ").replace("|", "\\|");
                    out.push_str(&format!("| `{name}` | {ty} | {} | {doc} |\n", if required.contains(&name.as_str()) { "yes" } else { "no" }));
                }
            }
            _ => out.push_str("No parameters.\n"),
        }
    }
    out
}

fn bench(s: &mut Session, ticks: u64, frames: u32) -> Result<Value, ToolError> {
    if s.world.creatures.is_empty() {
        s.call("creature.create", json!({"path": "creatures/tansy.json", "watch": false}))?;
    }
    let id = s.world.creatures[0].id.clone();
    // Build timings: full rebuild, a colour-only edit, a morphology edit.
    let t = Instant::now();
    let rebuilt = s.call("creature.rebuild", json!({"creature": id}))?;
    let full_ms = t.elapsed().as_secs_f32() * 1e3;
    let t = Instant::now();
    let recolor = s.call("creature.set_material", json!({"creature": id, "eye": {"iris": [0.3, 0.5, 0.2]}}))?;
    let recolor_ms = t.elapsed().as_secs_f32() * 1e3;
    s.call("revision.undo", json!({"creature": id}))?;
    let t = Instant::now();
    let morph = s.call("creature.set_param", json!({"creature": id, "path": "tail.length", "value": 0.2}))?;
    let morph_ms = t.elapsed().as_secs_f32() * 1e3;
    s.call("revision.undo", json!({"creature": id}))?;
    let t = Instant::now();
    let trait_edit = s.call("creature.set_param", json!({"creature": id, "path": "personality.caution", "value": 0.9}))?;
    let trait_ms = t.elapsed().as_secs_f32() * 1e3;
    s.call("revision.undo", json!({"creature": id}))?;
    s.call(
        "sim.inject",
        json!({"stimulus": {"type": "object_appear", "object": {"id": "bench_ball", "kind": "ball", "pos": [0.5, 0.0, 1.6], "radius": 0.06}}}),
    )?;
    let t = Instant::now();
    for _ in 0..ticks {
        s.world.step();
    }
    let sim = t.elapsed();
    let mut cam = s.camera;
    let (lo, hi) = s.creature_bounds(&id)?;
    cam.frame(lo, hi);
    let overlays = thrum_tools::Overlays::default();
    let mut renders = Vec::new();
    for (w, h) in [(640u32, 640u32), (1280, 720), (1920, 1080)] {
        s.render(cam, thrum_render::RenderMode::Lit, w, h, &overlays, None, true)?;
        let t = Instant::now();
        for i in 0..frames {
            cam.yaw = i as f32 * 0.03;
            s.render(cam, thrum_render::RenderMode::Lit, w, h, &overlays, None, true)?;
        }
        let ms = t.elapsed().as_secs_f32() * 1e3 / frames as f32;
        renders.push(json!({"width": w, "height": h, "frames": frames, "ms_per_frame_with_readback": ms}));
    }
    let c = &s.world.creatures[0];
    Ok(json!({
        "note": "measured on this machine in this run; headless render timings include the GPU-to-CPU readback of every frame",
        "adapter": s.adapter.name, "backend": s.adapter.backend,
        "creature": {"id": id, "vertices": c.assets.mesh.vertices.len(), "triangles": c.assets.mesh.indices.len() / 3, "bones": c.assets.skeleton.bones.len()},
        "simulation": {"ticks": ticks, "total_ms": sim.as_secs_f32() * 1e3, "us_per_tick": sim.as_secs_f64() * 1e6 / ticks as f64, "realtime_factor": (ticks as f64 / 60.0) / sim.as_secs_f64()},
        "build": {
            "full_rebuild_ms": full_ms, "full_rebuild_stages": rebuilt["rebuilt"],
            "colour_edit_ms": recolor_ms, "colour_edit_rebuilt": recolor["rebuilt"],
            "morphology_edit_ms": morph_ms, "morphology_edit_rebuilt": morph["rebuilt"],
            "personality_edit_ms": trait_ms, "personality_edit_rebuilt": trait_edit["rebuilt"],
        },
        "render": renders,
    }))
}

fn main() {
    thrum_tools::init_logging();
    let cli = Cli::parse();
    let code = match run(&cli) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    };
    std::process::exit(code);
}

fn run(cli: &Cli) -> Result<(), String> {
    match &cli.cmd {
        Cmd::Call { method, params } => {
            let params: Value = match params {
                Some(p) => serde_json::from_str(p).map_err(|e| format!("params are not valid JSON: {e}"))?,
                None => Value::Null,
            };
            let mut c = caller(cli)?;
            match c.call(method, params) {
                Ok(v) => print(&v),
                Err(e) => std::process::exit(fail(&e)),
            }
        }
        Cmd::Run { script } => {
            let text = std::fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
            let calls: Vec<Value> = serde_json::from_str(&text).map_err(|e| format!("script: {e}"))?;
            let mut c = caller(cli)?;
            for (i, call) in calls.iter().enumerate() {
                let method = call["method"].as_str().ok_or_else(|| format!("call {i}: `method` missing"))?;
                match c.call(method, call.get("params").cloned().unwrap_or(Value::Null)) {
                    Ok(v) => print(&json!({"call": i, "method": method, "result": v})),
                    Err(e) => {
                        if call["allow_failure"].as_bool().unwrap_or(false) {
                            print(&json!({"call": i, "method": method, "expected_failure": e}));
                        } else {
                            std::process::exit(fail(&e));
                        }
                    }
                }
            }
        }
        Cmd::Serve { port, run, restore } => {
            let mut s = local_session(cli)?;
            if let Some(path) = restore {
                let r = s.call("sim.snapshot_load", json!({"path": path})).map_err(|e| e.to_string())?;
                println!("restored: {r}");
            }
            let srv = server::start(*port)?;
            s.events = Some(srv.events.clone());
            s.running = *run;
            println!("thrum serving JSON-RPC on http://127.0.0.1:{port}/rpc (events on ws://127.0.0.1:{}/)", port + 1);
            let mut last = Instant::now();
            let mut acc = 0.0f32;
            loop {
                server::pump(&mut s, &srv, 64);
                s.poll_reload();
                let now = Instant::now();
                acc += (now - last).as_secs_f32();
                last = now;
                if s.running {
                    let mut n = 0;
                    while acc >= thrum_sim::DT && n < 8 {
                        s.step();
                        acc -= thrum_sim::DT;
                        n += 1;
                    }
                    if n == 8 {
                        acc = 0.0;
                    }
                } else {
                    acc = 0.0;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Cmd::Tools { family, write_docs } => {
            let cat = thrum_tools::catalogue(family.as_deref(), true);
            match write_docs {
                Some(dir) => {
                    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                    std::fs::write(dir.join("api.json"), serde_json::to_string_pretty(&cat).unwrap_or_default()).map_err(|e| e.to_string())?;
                    std::fs::write(dir.join("api.md"), markdown_docs(&cat)).map_err(|e| e.to_string())?;
                    println!("wrote {} tools to {}", cat["count"], dir.display());
                }
                None => {
                    for t in cat["tools"].as_array().into_iter().flatten() {
                        println!("{:28} {:12} {}", t["id"].as_str().unwrap_or(""), t["family"].as_str().unwrap_or(""), t["summary"].as_str().unwrap_or(""));
                    }
                }
            }
        }
        Cmd::Eval { scenario, baseline, capture } => {
            let mut s = local_session(cli)?;
            if s.world.creatures.is_empty() {
                s.call("creature.create", json!({"path": "creatures/tansy.json", "watch": false})).map_err(|e| e.to_string())?;
            }
            match s.call("eval.run", json!({"scenario": scenario, "baseline": baseline, "capture": capture})) {
                Ok(v) => {
                    for row in v["scenarios"].as_array().into_iter().flatten() {
                        let actors = row["actors"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .map(|x| format!("{}: overall {:.0}", x["id"].as_str().unwrap_or(""), x["scores"]["overall"].as_f64().unwrap_or(0.0)))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default();
                        println!(
                            "{:26} {} deterministic={} baseline_clean={} | {actors}",
                            row["scenario"].as_str().unwrap_or(""),
                            if row["passed"].as_bool().unwrap_or(false) { "PASS" } else { "FAIL" },
                            row["deterministic"],
                            row["baseline"].get("clean").map(|c| c.to_string()).unwrap_or_else(|| "n/a".into())
                        );
                        for e in row["expectations"].as_array().into_iter().flatten().filter(|e| !e["passed"].as_bool().unwrap_or(true)) {
                            println!("    failed: {}", e["detail"].as_str().unwrap_or(""));
                        }
                    }
                    println!(
                        "{} / {} scenarios passed, {} regression(s); report: {}",
                        v["passed"],
                        v["total"],
                        v["regressions"],
                        v["report"].as_str().unwrap_or("")
                    );
                    if v["passed"] != v["total"] || v["regressions"].as_u64().unwrap_or(0) > 0 {
                        std::process::exit(2);
                    }
                }
                Err(e) => std::process::exit(fail(&e)),
            }
        }
        Cmd::Bench { ticks, frames } => {
            let mut s = local_session(cli)?;
            match bench(&mut s, *ticks, *frames) {
                Ok(v) => {
                    let path = s.out_path("bench.json").map_err(|e| e.to_string())?;
                    std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap_or_default()).map_err(|e| e.to_string())?;
                    print(&v);
                }
                Err(e) => std::process::exit(fail(&e)),
            }
        }
        Cmd::Video { path, seconds, fps, size, script, camera, overlays } => {
            let (w, h) = size.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))).ok_or("size must look like 960x720")?;
            let mut c = caller(cli)?;
            if cli.url.is_none() && cli.load.is_empty() {
                c.call("creature.create", json!({"path": "creatures/tansy.json", "watch": false})).map_err(|e| e.to_string())?;
            }
            if let Some(script) = script {
                let text = std::fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
                let calls: Vec<Value> = serde_json::from_str(&text).map_err(|e| format!("script: {e}"))?;
                for call in &calls {
                    let method = call["method"].as_str().ok_or("script call without `method`")?;
                    c.call(method, call.get("params").cloned().unwrap_or(Value::Null)).map_err(|e| format!("{method}: {e}"))?;
                }
            }
            let camera: Value = serde_json::from_str(camera).unwrap_or_else(|_| Value::String(camera.clone()));
            let overlays: Value = match overlays {
                Some(o) => serde_json::from_str(o).map_err(|e| format!("overlays: {e}"))?,
                None => Value::Null,
            };
            match c.call("render.video", json!({"path": path, "seconds": seconds, "fps": fps, "width": w, "height": h, "camera": camera, "overlays": overlays}))
            {
                Ok(v) => print(&v),
                Err(e) => std::process::exit(fail(&e)),
            }
        }
        Cmd::Demo { studio, blender, port } => demo::run(cli, *studio, blender.clone(), *port)?,
        Cmd::Dev { port, studio_args } => dev::run(cli, *port, studio_args)?,
    }
    Ok(())
}
