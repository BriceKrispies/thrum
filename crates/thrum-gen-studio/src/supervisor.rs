//! The supervised development-restart workflow: `--supervise` runs the studio as a child process and
//! starts it again when it asks for a restart (exit status 75) or when it ended after the executable
//! was rebuilt.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Exit status the studio uses to ask the supervisor for a restart (BSD `EX_TEMPFAIL`).
pub const RESTART_STATUS: i32 = 75;

/// Set in a supervisor that was relaunched from a copy; holds the path of the original executable.
const ORIGINAL_ENV: &str = "ONTOGEN_STUDIO_ORIGINAL";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Restart,
    Exit(i32),
}

/// What the supervisor does when the child ended with `status` (`None` when it was killed by a
/// signal) and the executable file was (or was not) modified since the child started.
///
/// * 75 always restarts: it is an explicit request.
/// * 0 always ends: the window was closed on purpose, even if a build finished meanwhile.
/// * any other status ends too, unless the executable changed, in which case the new build is tried.
pub fn decide(status: Option<i32>, binary_changed: bool) -> Decision {
    match status {
        Some(RESTART_STATUS) => Decision::Restart,
        Some(0) => Decision::Exit(0),
        Some(code) if !binary_changed => Decision::Exit(code),
        None if !binary_changed => Decision::Exit(1),
        _ => Decision::Restart,
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Copy `original` into the run directory so that building can replace the original file while a
/// copy of it runs (Windows refuses to overwrite a running executable).
fn shadow_copy(original: &Path, tag: &str, unique: bool) -> std::io::Result<PathBuf> {
    let dir = Path::new(".ontogen-cache").join("studio-run");
    std::fs::create_dir_all(&dir)?;
    let name = if unique {
        format!("thrum-gen-studio-{tag}-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX)
    } else {
        format!("thrum-gen-studio-{tag}{}", std::env::consts::EXE_SUFFIX)
    };
    let target = dir.join(name);
    std::fs::copy(original, &target)?;
    Ok(target)
}

/// Remove copies left behind by earlier supervisors; copies still running cannot be removed and stay.
fn remove_stale_supervisor_copies() {
    let Ok(entries) = std::fs::read_dir(Path::new(".ontogen-cache").join("studio-run")) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with("thrum-gen-studio-supervisor-") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Run the supervisor loop. `forward` are the studio's arguments (without `--supervise`); `all` are
/// the supervisor's own arguments. Returns the process exit status.
pub fn run(forward: &[String], all: &[String]) -> i32 {
    let in_copy = std::env::var_os(ORIGINAL_ENV);
    let original = match &in_copy {
        Some(p) => PathBuf::from(p),
        None => match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("thrum-gen-studio: cannot locate the running executable: {e}");
                return 1;
            }
        },
    };
    if in_copy.is_none() {
        remove_stale_supervisor_copies();
        match shadow_copy(&original, "supervisor", true) {
            Ok(copy) => {
                return match Command::new(&copy).args(all).env(ORIGINAL_ENV, &original).status() {
                    Ok(status) => status.code().unwrap_or(1),
                    Err(e) => {
                        eprintln!("thrum-gen-studio: cannot start the supervisor copy `{}`: {e}", copy.display());
                        1
                    }
                };
            }
            Err(e) => eprintln!("thrum-gen-studio: running the supervisor in place (copy failed: {e}); rebuilds need the studio closed"),
        }
    }
    loop {
        let started = modified(&original);
        let exe = shadow_copy(&original, "child", false).unwrap_or_else(|_| original.clone());
        let status = match Command::new(&exe).args(forward).status() {
            Ok(s) => s.code(),
            Err(e) => {
                eprintln!("thrum-gen-studio: cannot start `{}`: {e}", exe.display());
                return 1;
            }
        };
        let changed = started != modified(&original);
        match decide(status, changed) {
            Decision::Restart => eprintln!("thrum-gen-studio: restarting (status {status:?}, executable changed: {changed})"),
            Decision::Exit(code) => return code,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_ends_unless_the_executable_was_rebuilt() {
        assert_eq!(decide(Some(1), false), Decision::Exit(1));
        assert_eq!(decide(Some(1), true), Decision::Restart);
        assert_eq!(decide(None, false), Decision::Exit(1));
    }
}
