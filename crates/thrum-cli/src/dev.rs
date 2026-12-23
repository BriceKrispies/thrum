//! Build-and-relaunch development loop for engine code changes.
//!
//! Rust engine code is not hot-swapped (there is no stable dynamic-library ABI to rely
//! on). Instead: watch the sources; when one changes, ask the running studio to write a
//! snapshot of its simulation state, stop it, rebuild, and relaunch it restoring the
//! snapshot. If the build fails the previous binary is relaunched with the same state.
//! State that no longer fits the new build is reported by the studio as migration notes.
use crate::Cli;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use thrum_live::Watcher;
use thrum_tools::server::rpc_call;

fn studio_exe() -> Result<PathBuf, String> {
    Ok(std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(if cfg!(windows) { "thrum-studio.exe" } else { "thrum-studio" }))
}

fn launch(cli: &Cli, port: u16, extra: &[String], restore: Option<&Path>) -> Result<Child, String> {
    let mut cmd = Command::new(studio_exe()?);
    cmd.arg("--root").arg(&cli.root).arg("--out").arg(&cli.out).arg("--port").arg(port.to_string()).args(extra);
    if let Some(snapshot) = restore {
        cmd.arg("--restore").arg(snapshot);
    }
    cmd.spawn().map_err(|e| format!("cannot launch the studio: {e}"))
}

fn wait_ready(url: &str) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        if rpc_call(url, "sim.status", Value::Null).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

pub fn run(cli: &Cli, port: u16, studio_args: &[String]) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/rpc");
    let root = cli.root.canonicalize().unwrap_or_else(|_| cli.root.clone());
    let mut watcher = Watcher::new(Duration::from_millis(400)).map_err(|e| e.to_string())?;
    let crates = root.join("crates");
    for entry in std::fs::read_dir(&crates).map_err(|e| format!("{}: {e}", crates.display()))?.flatten() {
        let src = entry.path().join("src");
        if src.is_dir() {
            watcher.watch(&src, true).map_err(|e| e.to_string())?;
        }
    }
    if !studio_exe()?.exists() {
        println!("building the studio first");
        let ok = Command::new("cargo").args(["build", "-p", "thrum-studio"]).current_dir(&root).status().map(|s| s.success()).unwrap_or(false);
        if !ok {
            return Err("the initial build failed".into());
        }
    }
    let mut child = launch(cli, port, studio_args, None)?;
    println!("thrum dev: studio running on {url}; watching {} for Rust source changes", crates.display());
    loop {
        std::thread::sleep(Duration::from_millis(200));
        if let Ok(Some(status)) = child.try_wait() {
            println!("the studio exited ({status}); stopping");
            return Ok(());
        }
        let changes: Vec<_> = watcher.poll().into_iter().filter(|c| c.path.extension().map(|e| e == "rs").unwrap_or(false)).collect();
        if changes.is_empty() {
            continue;
        }
        let t0 = Instant::now();
        println!("changed: {}", changes.iter().map(|c| c.path.display().to_string()).collect::<Vec<_>>().join(", "));
        let snapshot = match rpc_call(&url, "sim.snapshot_save", json!({"path": "dev/snapshot.json"})) {
            Ok(v) => v["path"].as_str().map(PathBuf::from),
            Err(e) => {
                println!("could not save state ({e}); the relaunch will start fresh");
                None
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        let built = Command::new("cargo").args(["build", "-p", "thrum-studio"]).current_dir(&root).status().map(|s| s.success()).unwrap_or(false);
        if !built {
            println!("build failed; relaunching the previous binary with the saved state");
        }
        child = launch(cli, port, studio_args, snapshot.as_deref())?;
        if wait_ready(&url) {
            let status = rpc_call(&url, "sim.status", Value::Null).unwrap_or(Value::Null);
            println!(
                "relaunched in {:.1} s ({}); tick {} restored",
                t0.elapsed().as_secs_f32(),
                if built { "new build" } else { "previous build" },
                status["tick"]
            );
        } else {
            println!("the studio did not come back on {url}");
        }
        // Drop events produced by the build itself.
        let _ = watcher.poll();
    }
}
