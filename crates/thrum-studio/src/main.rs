//! Thrum Studio: the interactive native creature studio.
//!
//! Layout: top toolbar, left creature/editing panel, central 3D viewport, right live
//! state and diagnostics, bottom timeline and logs. Every mutating control goes through
//! `Session::call`, so the tool history shows UI actions and remote agents see the same
//! state as the person at the keyboard.
mod app;
mod bottom;
mod gen_panels;
mod gfx;
mod left;
mod reference;
mod right;
mod state;
mod stim;
mod top;
mod viewport;
mod widgets;

use clap::Parser;
use std::path::PathBuf;

/// Command line of the studio.
#[derive(Parser, Debug, Clone)]
#[command(name = "thrum-studio", about = "Interactive Thrum creature studio")]
pub struct Args {
    /// Repository / asset root that relative input paths resolve against.
    #[arg(long, default_value = ".")]
    pub root: PathBuf,
    /// Directory relative output paths resolve against.
    #[arg(long, default_value = "out")]
    pub out: PathBuf,
    /// Creature definition files to load (repeatable).
    #[arg(long)]
    pub load: Vec<PathBuf>,
    /// JSON-RPC port (the WebSocket event stream uses port + 1).
    #[arg(long, default_value_t = 7878)]
    pub port: u16,
    /// Do not start the JSON-RPC server.
    #[arg(long)]
    pub no_server: bool,
    /// Restore a simulation snapshot after loading.
    #[arg(long)]
    pub restore: Option<PathBuf>,
    /// A JSON array of `{ "method", "params" }` calls executed after loading.
    #[arg(long)]
    pub script: Option<PathBuf>,
    /// Start with the simulation paused.
    #[arg(long)]
    pub paused: bool,
    /// Window size in pixels, `WIDTHxHEIGHT`.
    #[arg(long, default_value = "1600x950")]
    pub size: String,
    /// Automated verification: render the whole window to this PNG after `--frames` frames, then exit.
    #[arg(long)]
    pub screenshot: Option<PathBuf>,
    /// Frames rendered before the screenshot is taken.
    #[arg(long, default_value_t = 90)]
    pub frames: u32,
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s.split_once(['x', 'X']).ok_or_else(|| format!("`{s}` is not WIDTHxHEIGHT"))?;
    let w: u32 = w.trim().parse().map_err(|_| format!("bad width in `{s}`"))?;
    let h: u32 = h.trim().parse().map_err(|_| format!("bad height in `{s}`"))?;
    if w < 320 || h < 240 {
        return Err(format!("size {w}x{h} is too small (minimum 320x240)"));
    }
    Ok((w, h))
}

fn fatal(msg: &str) -> ! {
    eprintln!("thrum-studio: {msg}");
    std::process::exit(1);
}

fn main() {
    thrum_tools::init_logging();
    let args = Args::parse();
    let size = parse_size(&args.size).unwrap_or_else(|e| fatal(&e));
    let event_loop = winit::event_loop::EventLoop::new().unwrap_or_else(|e| fatal(&format!("cannot create the event loop: {e}")));
    event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
    let mut app = app::App::new(args, size);
    if let Err(e) = event_loop.run_app(&mut app) {
        fatal(&format!("event loop failed: {e}"));
    }
    std::process::exit(app.exit_code);
}
