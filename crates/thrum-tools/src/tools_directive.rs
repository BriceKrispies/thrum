//! Tool family: directives. A plain-language goal becomes a persistent drive in a creature's
//! mind, installed through a stimulus so that recordings and replays reproduce it.
use crate::session::{Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use thrum_core::directive::{Action, Drive, DriveGoal, SpeedProfile, Until};
use thrum_core::world::{ObjectKind, StimulusKind};
use thrum_mind::directive::translate;
use thrum_mind::ActiveDrive;

#[derive(Deserialize, JsonSchema)]
struct Direct {
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
    /// A plain-language directive, for example `pick up speed until you're in a full sprint`,
    /// `sneak up on the ball`, `wander and sniff around`, `come here`, `calm down`,
    /// `play with the ball`, `run away from the box for 5 seconds`, `jump`. A text that only
    /// asks for an action (`jump`) keeps the drives in force. Translated by the
    /// deterministic lexicon, or by the external translator named in THRUM_DIRECTIVE_CMD.
    text: Option<String>,
    /// A resolved drive object instead of text: `{id, goal, speed, manner?, until?, priority?}`.
    /// See docs/directives.md for the forms.
    drive: Option<Value>,
    /// Replace the creature's current drives (default true). False adds this drive beside them.
    replace: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct CreatureRef {
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
}

/// The words a target may be named by: an object or creature id, an object kind (`ball`,
/// `box`, `food`, `critter`), or `here` for the world origin.
fn resolve_target(s: &Session, word: &str) -> Result<String, ToolError> {
    if word == "here" {
        return Ok(word.to_string());
    }
    if s.world.objects.iter().any(|o| o.id == word) || s.world.creature(word).is_some() {
        return Ok(word.to_string());
    }
    if let Ok(kind) = serde_json::from_value::<ObjectKind>(Value::String(word.to_string())) {
        if let Some(o) = s.world.objects.iter().find(|o| o.kind == kind) {
            return Ok(o.id.clone());
        }
    }
    let objects: Vec<&str> = s.world.objects.iter().map(|o| o.id.as_str()).collect();
    let creatures: Vec<&str> = s.world.creatures.iter().map(|c| c.id.as_str()).collect();
    Err(ToolError::invalid(format!("no object or creature called `{word}` in the world; objects: {objects:?}, creatures: {creatures:?}")))
}

/// Resolve every named target in a drive's goal to an id present in the world.
fn resolve_goal(s: &Session, goal: &mut DriveGoal) -> Result<Vec<(String, String)>, ToolError> {
    let mut pairs = Vec::new();
    let mut fix = |word: &mut String| -> Result<(), ToolError> {
        let id = resolve_target(s, word)?;
        pairs.push((word.clone(), id.clone()));
        *word = id;
        Ok(())
    };
    match goal {
        DriveGoal::Travel { toward: Some(t), .. } => fix(t)?,
        DriveGoal::Approach { target } | DriveGoal::Avoid { target } | DriveGoal::Play { target } => fix(target)?,
        _ => {}
    }
    Ok(pairs)
}

/// Run the external translator named by THRUM_DIRECTIVE_CMD: the text goes to its stdin and
/// a drive JSON object comes back on stdout, validated like any drive.
fn run_external(cmd: &str, text: &str) -> Result<Drive, String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut parts = cmd.split_whitespace();
    let program = parts.next().ok_or_else(|| "THRUM_DIRECTIVE_CMD is empty".to_string())?;
    let mut child = Command::new(program)
        .args(parts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start `{program}`: {e}"))?;
    // Dropping the handle closes the pipe, which is how the translator learns the text ended.
    child.stdin.take().ok_or_else(|| "translator has no stdin".to_string())?.write_all(text.as_bytes()).map_err(|e| format!("writing the text: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("waiting for the translator: {e}"))?;
    if !out.status.success() {
        return Err(format!("translator exited with {}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    let drive: Drive = serde_json::from_slice(&out.stdout).map_err(|e| format!("translator output is not a drive: {e}"))?;
    drive.validate()?;
    Ok(drive)
}

/// What a text asks for: a drive (when it sets one), one-shot actions, and where it came from.
type FromText = (Option<Drive>, Vec<Action>, Value);

/// Turn text into a drive and actions: the external translator when configured and it
/// succeeds (drives only), else the lexicon.
fn drive_from_text(text: &str) -> Result<FromText, ToolError> {
    let mut external_error = Value::Null;
    if let Ok(cmd) = std::env::var("THRUM_DIRECTIVE_CMD") {
        if !cmd.trim().is_empty() {
            match run_external(&cmd, text) {
                Ok(d) => return Ok((Some(d), Vec::new(), json!({"translator": "external", "understood": [], "ignored": []}))),
                Err(e) => external_error = json!(e),
            }
        }
    }
    let t = translate(text).map_err(|e| ToolError::invalid(format!("directive: {e}")))?;
    let drive = t.sets_drive.then_some(t.drive);
    Ok((drive, t.actions, json!({"translator": "lexicon", "understood": t.understood, "ignored": t.ignored, "external_error": external_error})))
}

fn direct(s: &mut Session, p: Direct) -> ToolResult {
    let id = s.pick(&p.creature)?;
    let replace = p.replace.unwrap_or(true);
    let tick = s.world.tick;
    let (drive, actions, source) = match (p.drive, p.text) {
        (Some(v), _) => {
            let d: Drive = serde_json::from_value(v).map_err(|e| ToolError::invalid(format!("drive: {e}")))?;
            (Some(d), Vec::new(), json!({"translator": "drive"}))
        }
        (None, Some(text)) => drive_from_text(&text)?,
        (None, None) => return Err(ToolError::invalid("pass `text` (a plain-language directive) or `drive` (a resolved drive)")),
    };
    let Some(mut drive) = drive else {
        // Only actions: the drives in force carry on, and the action rides on top of them.
        for a in &actions {
            s.world.inject(StimulusKind::Act { creature: id.clone(), action: *a });
        }
        return Ok(json!({
            "creature": id,
            "scheduled_tick": tick,
            "applied_at": "next tick",
            "replace": false,
            "drive": null,
            "actions": actions,
            "source": source,
        }));
    };
    if drive.id.trim().is_empty() || drive.id == "drive" {
        let existing = if replace { 0 } else { s.creature(&id)?.mind.state().drives.len() };
        drive.id = format!("drive-{tick}-{existing}");
    }
    let pairs = resolve_goal(s, &mut drive.goal)?;
    drive.validate().map_err(|e| ToolError::invalid(format!("drive: {e}")))?;
    if replace {
        s.world.inject(StimulusKind::Direct { creature: id.clone(), drive: None });
    }
    s.world.inject(StimulusKind::Direct { creature: id.clone(), drive: Some(drive.clone()) });
    for a in &actions {
        s.world.inject(StimulusKind::Act { creature: id.clone(), action: *a });
    }
    let targets: Vec<Value> = pairs.iter().map(|(word, resolved)| json!({"named": word, "resolved": resolved})).collect();
    Ok(json!({
        "creature": id,
        "scheduled_tick": tick,
        "applied_at": "next tick",
        "replace": replace,
        "drive": drive,
        "actions": actions,
        "targets": targets,
        "source": source,
    }))
}

/// Progress of one drive: the fraction of its time limit used, and of its speed ramp.
fn progress(a: &ActiveDrive, fatigue: f32) -> Value {
    let until = match a.drive.until {
        Until::Seconds(s) => json!((a.active_time / s).clamp(0.0, 1.0)),
        Until::Tired(f) => json!((fatigue / f).clamp(0.0, 1.0)),
        Until::Forever | Until::Arrived => Value::Null,
    };
    let ramp = match a.drive.speed {
        SpeedProfile::Ramp { seconds, .. } if seconds > 0.0 => json!((a.active_time / seconds).clamp(0.0, 1.0)),
        _ => Value::Null,
    };
    json!({"until": until, "ramp": ramp})
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!(
            "creature.direct",
            "simulation",
            "Give a creature a goal in plain words (or a resolved drive): it pursues the drive while still reacting to the world. One-shot actions (`jump`) ride on top of the drives in force. Returns the resolved drive, the actions, and what was understood and ignored. Applied at the next tick.",
            Direct,
            direct
        ),
        tool!(
            "creature.drives",
            "inspect",
            "Drives in force for a creature: the drive, when it started, how long it has run, progress against its time limit or speed ramp, the lead drive, and whether a reflex has paused them.",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let c = s.creature(&id)?;
                let st = c.mind.state();
                let drives: Vec<Value> = st
                    .drives
                    .iter()
                    .map(|a| json!({"drive": a.drive, "start_tick": a.start_tick, "active_seconds": a.active_time, "progress": progress(a, st.fatigue)}))
                    .collect();
                Ok(json!({"creature": id, "tick": s.world.tick, "preempted": st.drive_preempted, "intent": c.intent.intent_id, "fatigue": st.fatigue, "drives": drives}))
            }
        ),
        tool!(
            "creature.clear_drives",
            "simulation",
            "Clear every drive of a creature at the next tick; the creature returns to its own mind. Steering still overrides (release it with `steer` and no `to`).",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                s.world.inject(StimulusKind::Direct { creature: id.clone(), drive: None });
                Ok(json!({"creature": id, "scheduled_tick": s.world.tick, "applied_at": "next tick"}))
            }
        ),
    ]
}
