//! On-disk store of scenario results.
//!
//! Layout: `<root>/<creature>/<scenario>/{result.json, trace.json, baseline.json, history.jsonl}`.
use crate::run::{RunOutput, ScenarioResult};
use crate::EvalError;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

fn check_name(kind: &str, name: &str) -> Result<(), EvalError> {
    let bad = name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']);
    if bad {
        Err(EvalError::Invalid(format!("{kind} name `{name}` is not usable as a directory name")))
    } else {
        Ok(())
    }
}

fn write_json<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), EvalError> {
    let text = serde_json::to_string_pretty(value)?;
    std::fs::write(path, text)?;
    Ok(())
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn dir(&self, creature: &str, scenario: &str) -> Result<PathBuf, EvalError> {
        check_name("creature", creature)?;
        check_name("scenario", scenario)?;
        Ok(self.root.join(creature).join(scenario))
    }

    /// Write `result.json` and `trace.json` and append one line to `history.jsonl`.
    /// Returns the path of `result.json`.
    pub fn save_result(&self, out: &RunOutput, note: &str) -> Result<PathBuf, EvalError> {
        let r = &out.result;
        let dir = self.dir(&r.creature, &r.scenario)?;
        std::fs::create_dir_all(&dir)?;
        let result_path = dir.join("result.json");
        write_json(&result_path, r)?;
        write_json(&dir.join("trace.json"), &out.trace)?;

        let unix_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let mut revisions = serde_json::Map::new();
        let mut overall = serde_json::Map::new();
        let mut key_metrics = serde_json::Map::new();
        for a in &r.actors {
            revisions.insert(a.id.clone(), json!(a.revision));
            overall.insert(a.id.clone(), json!(a.scores.overall));
            key_metrics.insert(
                a.id.clone(),
                json!({
                    "foot_slide_max": a.metrics.foot_slide_max,
                    "penetration_max": a.metrics.penetration_max,
                    "joint_accel_p99": a.metrics.joint_accel_p99,
                    "discontinuities": a.metrics.discontinuities,
                    "unbalanced_fraction": a.metrics.unbalanced_fraction,
                    "idle_repetition": a.metrics.idle_repetition,
                }),
            );
        }
        let line = json!({
            "unix_ms": unix_ms,
            "revisions": revisions,
            "final_hash": r.final_hash,
            "passed": r.passed,
            "note": note,
            "overall": overall,
            "key_metrics": key_metrics,
        });
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("history.jsonl"))?;
        writeln!(f, "{}", serde_json::to_string(&line)?)?;
        Ok(result_path)
    }

    pub fn load_result(&self, creature: &str, scenario: &str) -> Result<ScenarioResult, EvalError> {
        let text = std::fs::read_to_string(self.dir(creature, scenario)?.join("result.json"))?;
        Ok(serde_json::from_str(&text)?)
    }

    /// The stored baseline, or `None` when none has been set.
    pub fn load_baseline(&self, creature: &str, scenario: &str) -> Result<Option<ScenarioResult>, EvalError> {
        let path = self.dir(creature, scenario)?.join("baseline.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Store `result` as the baseline for its creature and scenario.
    pub fn set_baseline(&self, result: &ScenarioResult) -> Result<PathBuf, EvalError> {
        let dir = self.dir(&result.creature, &result.scenario)?;
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("baseline.json");
        write_json(&path, result)?;
        Ok(path)
    }

    /// Every history line, oldest first. Empty when nothing was saved.
    pub fn history(&self, creature: &str, scenario: &str) -> Result<Vec<serde_json::Value>, EvalError> {
        let path = self.dir(creature, scenario)?.join("history.jsonl");
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        text.lines().filter(|l| !l.trim().is_empty()).map(|l| Ok(serde_json::from_str(l)?)).collect()
    }
}
