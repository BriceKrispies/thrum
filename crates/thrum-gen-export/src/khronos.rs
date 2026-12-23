//! Bridge to the Khronos `gltf_validator` command-line tool, when it is installed.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use thrum_gen_core::{Diagnostic, Severity};

/// Outcome of running the external validator. Never an error: problems are in `reason`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KhronosValidation {
    /// True when the tool ran and produced a report.
    pub available: bool,
    pub reason: Option<String>,
    pub errors: u32,
    pub warnings: u32,
    pub messages: Vec<Diagnostic>,
    /// The tool's JSON report, verbatim.
    pub raw: Option<Value>,
}

impl KhronosValidation {
    fn unavailable(reason: impl Into<String>) -> Self {
        KhronosValidation { available: false, reason: Some(reason.into()), errors: 0, warnings: 0, messages: Vec::new(), raw: None }
    }
}

const NOT_FOUND: &str = "gltf_validator not found on PATH and ONTOGEN_GLTF_VALIDATOR not set";

fn find_validator() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ONTOGEN_GLTF_VALIDATOR") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in ["gltf_validator", "gltf_validator.exe"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Run `gltf_validator -o <path>` and summarise its JSON report.
pub fn run_khronos_validator(path: &Path) -> KhronosValidation {
    let Some(exe) = find_validator() else {
        return KhronosValidation::unavailable(NOT_FOUND);
    };
    let output = match std::process::Command::new(&exe).arg("-o").arg(path).output() {
        Ok(o) => o,
        Err(e) => return KhronosValidation::unavailable(format!("could not run {}: {e}", exe.display())),
    };
    let report: Value = match serde_json::from_slice(&output.stdout) {
        Ok(v) => v,
        Err(e) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return KhronosValidation::unavailable(format!("{} did not produce a JSON report ({e}); stderr: {}", exe.display(), stderr.trim()));
        }
    };
    let issues = report.get("issues");
    let count = |key: &str| issues.and_then(|i| i.get(key)).and_then(Value::as_u64).unwrap_or(0) as u32;
    let messages = issues
        .and_then(|i| i.get("messages"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|m| {
                    let severity = match m.get("severity").and_then(Value::as_u64) {
                        Some(0) => Severity::Error,
                        Some(1) => Severity::Warning,
                        _ => Severity::Info,
                    };
                    let code = m.get("code").and_then(Value::as_str).unwrap_or("UNKNOWN");
                    let text = m.get("message").and_then(Value::as_str).unwrap_or("");
                    let mut d = Diagnostic::new(severity, &format!("khronos.{code}"), text);
                    if let Some(p) = m.get("pointer").and_then(Value::as_str) {
                        d = d.subject(p);
                    }
                    d
                })
                .collect()
        })
        .unwrap_or_default();
    KhronosValidation { available: true, reason: None, errors: count("numErrors"), warnings: count("numWarnings"), messages, raw: Some(report) }
}
