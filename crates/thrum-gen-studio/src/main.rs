//! `thrum-gen-studio`: an interactive desktop inspector for Ontogen creatures.
//!
//! The studio is a window onto the existing libraries: every change goes through
//! `thrum_gen_runtime::run` or a `Session` method, and every picture comes from `thrum_gen_render`.
//! See `docs/studio.md`.

mod args;
mod camera;
mod editor_state;
mod eventform;
mod gfx;
mod host;
mod png;
mod scrub;
mod state;
mod supervisor;
mod ui;

use std::process::ExitCode;

fn exit_status(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn main() -> ExitCode {
    thrum_gen_core::trace::start();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let opts = match args::parse(raw.clone()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("thrum-gen-studio: {}", e.message);
            if let Some(hint) = &e.hint {
                eprintln!("{hint}");
            }
            return ExitCode::from(2);
        }
    };
    if opts.help {
        println!("{}", args::HELP);
        return ExitCode::SUCCESS;
    }
    if opts.supervise {
        let forward: Vec<String> = raw.iter().filter(|a| a.as_str() != "--supervise").cloned().collect();
        return exit_status(supervisor::run(&forward, &raw));
    }
    exit_status(host::run(opts))
}
