//! Tool family: simulation control, stimuli, environment, recording, replay, traces.
use crate::session::{NoParams, Session, StoredRun, ToolError, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_core::hash::hex;
use thrum_core::trace::Stage;
use thrum_core::world::{StimulusKind, Terrain};
use thrum_render::Lighting;
use thrum_sim::{compare, replay, summarize, Override, Recording, World, WorldSnapshot, DT, TICKS_PER_SECOND};

#[derive(Deserialize, JsonSchema)]
struct Step {
    /// Number of fixed ticks to advance (60 per second). Default 1.
    ticks: Option<u64>,
    /// Or a duration in simulated seconds.
    seconds: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
struct Inject {
    /// A stimulus object tagged by `type`: `object_appear {object:{id, kind: ball|box|food|critter, pos:[x,y,z], radius, color?, solid?}}`,
    /// `object_move {id, to:[x,y,z], speed}`, `object_remove {id}`, `sound {pos, loudness, label}`,
    /// `touch {creature, part, intensity, gentle}`, `startle {pos, intensity}`, `set_env {key: light|noise, value}`,
    /// `steer {creature, to?:[x,y,z], speed}` (move there at that fraction of top speed, overriding the mind; no `to` releases).
    /// `act {creature, action: leap}` (a one-shot action on top of the drives in force).
    stimulus: Value,
    /// Absolute tick to deliver it at (default: the next tick).
    at_tick: Option<u64>,
    /// Or a delay in simulated seconds from now.
    delay: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
struct EnvSet {
    /// Ambient light 0..1 (low light shortens sight).
    light: Option<f32>,
    /// Background noise 0..1 (masks quiet sounds).
    noise: Option<f32>,
    /// Terrain: `{"type":"flat"}` or `{"type":"hills","amplitude":0.05,"scale":0.9,"seed":7}`.
    terrain: Option<Value>,
    /// Lighting preset name (studio, sunny, overcast, dusk, neutral) or a full lighting object.
    lighting: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
struct RecordStop {
    /// Name to keep the recording under (default `last`).
    name: Option<String>,
    /// Also write it to this file.
    path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Replay {
    /// Name of a stored recording (default `last`), or use `path`.
    name: Option<String>,
    path: Option<String>,
    /// Parameter overrides applied before replaying: `[{creature, path, value}]`. With
    /// overrides the replay is a controlled experiment, not a reproduction.
    overrides: Option<Vec<OverrideIn>>,
    /// Store the resulting behaviour under this label for `sim.compare_runs`.
    label: Option<String>,
    /// Replace the live world with the replayed one when done (default false: the replay runs in isolation).
    adopt: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct OverrideIn {
    creature: String,
    path: String,
    value: f32,
}

#[derive(Deserialize, JsonSchema)]
struct StoreRun {
    /// Label to store the live world's behaviour history under.
    label: String,
}

#[derive(Deserialize, JsonSchema)]
struct CompareRuns {
    a: String,
    b: String,
    /// Creature id (default: every creature present in both runs).
    creature: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct TraceQuery {
    /// Only events at or after this tick.
    since_tick: Option<u64>,
    creature: Option<String>,
    /// Pipeline stages to include: stimulus, perception, state, intent, motor, movement, feedback, system.
    stages: Option<Vec<String>>,
    /// Only kinds starting with one of these prefixes, e.g. `intent.`.
    kinds: Option<Vec<String>>,
    /// Include per-step motor events (off by default; they are numerous).
    include_steps: Option<bool>,
    /// Maximum number of events, most recent kept (default 200).
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct PathParam {
    path: String,
}

#[derive(Deserialize, JsonSchema)]
struct Reset {
    /// Keep the loaded creatures (reset to their starting pose and a fresh mind) instead of removing them. Default true.
    keep_creatures: Option<bool>,
}

fn parse_stage(s: &str) -> Option<Stage> {
    serde_json::from_value(Value::String(s.to_string())).ok()
}

fn store_run(s: &mut Session, label: &str, world: &World) {
    let samples: BTreeMap<String, Vec<thrum_sim::Sample>> = world.creatures.iter().zip(&world.history).map(|(c, h)| (c.id.clone(), h.clone())).collect();
    s.runs.insert(label.to_string(), StoredRun { label: label.to_string(), samples, final_hash: hex(world.state_hash()) });
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!("sim.status", "simulation", "Tick, simulated time, whether the simulation is running or recording, and the state hash.", NoParams, |s, _| {
            Ok(json!({"tick": s.world.tick, "time": s.world.time(), "dt": DT, "ticks_per_second": TICKS_PER_SECOND, "running": s.running, "recording": s.world.is_recording(), "state_hash": hex(s.world.state_hash()), "creatures": s.world.creatures.len(), "objects": s.world.objects.len()}))
        }),
        tool!("sim.start", "simulation", "Let the host application advance the simulation in real time.", NoParams, |s, _| {
            s.running = true;
            Ok(json!({"running": true, "tick": s.world.tick}))
        }),
        tool!("sim.stop", "simulation", "Pause the simulation (state is kept).", NoParams, |s, _| {
            s.running = false;
            Ok(json!({"running": false, "tick": s.world.tick}))
        }),
        tool!("sim.step", "simulation", "Advance a fixed number of ticks (or seconds) immediately, regardless of the running flag.", Step, |s, p| {
            let ticks = match (p.ticks, p.seconds) {
                (Some(t), _) => t,
                (None, Some(sec)) => (sec.max(0.0) * TICKS_PER_SECOND as f32).round() as u64,
                (None, None) => 1,
            };
            if ticks > 200_000 {
                return Err(ToolError::invalid("refusing to advance more than 200000 ticks in one call"));
            }
            let from = s.world.tick;
            for _ in 0..ticks {
                s.step();
            }
            let intents: BTreeMap<String, String> = s.world.creatures.iter().map(|c| (c.id.clone(), c.intent.intent_id.clone())).collect();
            Ok(json!({"from_tick": from, "tick": s.world.tick, "time": s.world.time(), "state_hash": hex(s.world.state_hash()), "intents": intents}))
        }),
        tool!("sim.inject", "simulation", "Inject a stimulus: a new object, object motion, a sound, a touch, a startling event, an environment change or a steering command.", Inject, |s, p| {
            let kind: StimulusKind = serde_json::from_value(p.stimulus).map_err(|e| ToolError::invalid(format!("stimulus: {e}")))?;
            if let StimulusKind::Touch { creature, .. } | StimulusKind::Steer { creature, .. } | StimulusKind::Direct { creature, .. } = &kind {
                s.creature(creature)?;
            }
            let tick = match (p.at_tick, p.delay) {
                (Some(t), _) => t,
                (None, Some(d)) => s.world.tick + (d.max(0.0) * TICKS_PER_SECOND as f32).round() as u64,
                (None, None) => s.world.tick,
            };
            s.world.inject_at(tick, kind);
            Ok(json!({"scheduled_tick": tick.max(s.world.tick), "now": s.world.tick}))
        }),
        tool!("env.get", "simulation", "Current environment conditions and lighting.", NoParams, |s, _| Ok(json!({"environment": s.world.env, "lighting": s.lighting, "lighting_presets": Lighting::PRESETS}))),
        tool!("env.set", "simulation", "Change environment conditions (light, noise, terrain) and the lighting preset.", EnvSet, |s, p| {
            if let Some(v) = p.light {
                s.world.inject(StimulusKind::SetEnv { key: "light".into(), value: v });
            }
            if let Some(v) = p.noise {
                s.world.inject(StimulusKind::SetEnv { key: "noise".into(), value: v });
            }
            if let Some(t) = p.terrain {
                let terrain: Terrain = serde_json::from_value(t).map_err(|e| ToolError::invalid(format!("terrain: {e}")))?;
                if s.world.is_recording() {
                    return Err(ToolError::failed("terrain cannot change while recording; stop the recording first"));
                }
                s.world.env.terrain = terrain;
            }
            match p.lighting {
                Some(Value::String(name)) => {
                    s.lighting = Lighting::preset(&name).ok_or_else(|| ToolError::invalid(format!("unknown lighting preset `{name}`; known: {:?}", Lighting::PRESETS)))?;
                    s.world.env.lighting = name;
                }
                Some(v) => {
                    s.lighting = serde_json::from_value(v).map_err(|e| ToolError::invalid(format!("lighting: {e}")))?;
                    s.world.env.lighting = s.lighting.name.clone();
                }
                None => {}
            }
            Ok(json!({"environment": s.world.env, "lighting": s.lighting.name, "note": "light and noise take effect on the next tick"}))
        }),
        tool!("sim.record_start", "simulation", "Start recording: captures the full starting state, then every stimulus and definition edit, with state-hash checkpoints.", NoParams, |s, _| {
            s.world.start_recording();
            Ok(json!({"recording": true, "start_tick": s.world.tick}))
        }),
        tool!("sim.record_stop", "simulation", "Stop recording and keep the recording under a name (and optionally a file).", RecordStop, |s, p| {
            let rec = s.world.stop_recording().ok_or_else(|| ToolError::failed("not recording"))?;
            let name = p.name.unwrap_or_else(|| "last".into());
            let mut out = json!({"name": name, "start_tick": rec.start.tick, "end_tick": rec.end_tick, "stimuli": rec.stimuli.len(), "edits": rec.edits.len(), "checkpoints": rec.hashes.len()});
            if let Some(path) = p.path {
                let full = s.out_path(&path)?;
                std::fs::write(&full, serde_json::to_string(&rec).map_err(|e| ToolError::failed(e.to_string()))?).map_err(|e| ToolError::failed(e.to_string()))?;
                out["path"] = json!(full);
            }
            let samples: BTreeMap<String, Vec<thrum_sim::Sample>> = s
                .world
                .creatures
                .iter()
                .zip(&s.world.history)
                .map(|(c, h)| (c.id.clone(), h.iter().filter(|x| x.tick >= rec.start.tick && x.tick < rec.end_tick).cloned().collect()))
                .collect();
            s.runs.insert(name.clone(), StoredRun { label: name.clone(), samples, final_hash: rec.hashes.last().map(|h| h.1.clone()).unwrap_or_default() });
            s.recordings.insert(name, rec);
            Ok(out)
        }),
        tool!("sim.replay", "simulation", "Deterministically re-run a recording headlessly. Without overrides the state hashes must match; with overrides it becomes a same-stimulus experiment.", Replay, |s, p| {
            let rec: Recording = match (&p.path, &p.name) {
                (Some(path), _) => {
                    let text = std::fs::read_to_string(s.in_path(path)).map_err(|e| ToolError::failed(e.to_string()))?;
                    serde_json::from_str(&text).map_err(|e| ToolError::invalid(format!("recording: {e}")))?
                }
                (None, name) => {
                    let name = name.clone().unwrap_or_else(|| "last".into());
                    s.recordings.get(&name).cloned().ok_or_else(|| ToolError::invalid(format!("no recording named `{name}`")))?
                }
            };
            let overrides: Vec<Override> = p.overrides.unwrap_or_default().into_iter().map(|o| Override { creature: o.creature, path: o.path, value: o.value }).collect();
            let (world, report) = replay(&rec, &overrides).map_err(|e| ToolError::failed(e.to_string()).with(json!({"errors": e.errors})))?;
            let label = p.label.unwrap_or_else(|| if overrides.is_empty() { "replay".into() } else { "replay_override".into() });
            store_run(s, &label, &world);
            let summaries: BTreeMap<String, Value> = world.creatures.iter().zip(&world.history).map(|(c, h)| (c.id.clone(), serde_json::to_value(summarize(h)).unwrap_or(Value::Null))).collect();
            let reproduced = overrides.is_empty().then_some(report.diverged_at.is_none());
            let trace: Vec<_> = world.trace.iter().filter(|e| matches!(e.stage, Stage::Intent | Stage::Perception | Stage::State | Stage::Stimulus)).collect();
            let out = json!({"report": report, "reproduced": reproduced, "label": label, "behavior": summaries, "trace": trace});
            if p.adopt.unwrap_or(false) {
                s.world = world;
                s.uploaded.clear();
            }
            Ok(out)
        }),
        tool!("sim.store_run", "simulation", "Store the live world's behaviour history under a label for later comparison.", StoreRun, |s, p| {
            let samples: BTreeMap<String, Vec<thrum_sim::Sample>> = s.world.creatures.iter().zip(&s.world.history).map(|(c, h)| (c.id.clone(), h.clone())).collect();
            let n: usize = samples.values().map(|v| v.len()).sum();
            s.runs.insert(p.label.clone(), StoredRun { label: p.label.clone(), samples, final_hash: hex(s.world.state_hash()) });
            Ok(json!({"label": p.label, "samples": n}))
        }),
        tool!("sim.compare_runs", "simulation", "Compare the behavioural outcomes of two stored runs (for example before and after a personality change).", CompareRuns, |s, p| {
            let a = s.runs.get(&p.a).ok_or_else(|| ToolError::invalid(format!("no run `{}`; known: {:?}", p.a, s.runs.keys().collect::<Vec<_>>())))?;
            let b = s.runs.get(&p.b).ok_or_else(|| ToolError::invalid(format!("no run `{}`", p.b)))?;
            let mut out = BTreeMap::new();
            for (id, sa) in &a.samples {
                if p.creature.as_ref().map(|c| c != id).unwrap_or(false) {
                    continue;
                }
                if let Some(sb) = b.samples.get(id) {
                    out.insert(id.clone(), json!({"diff": compare(sa, sb), "a": summarize(sa), "b": summarize(sb)}));
                }
            }
            if out.is_empty() {
                return Err(ToolError::failed("the two runs share no creature"));
            }
            Ok(json!({"a": a.label, "b": b.label, "identical_state": a.final_hash == b.final_hash, "creatures": out}))
        }),
        tool!("sim.trace", "simulation", "The causal event trace: stimulus -> perception -> state -> intent -> motor -> movement -> feedback, filterable.", TraceQuery, |s, p| {
            let stages: Option<Vec<Stage>> = match p.stages {
                Some(list) => Some(list.iter().map(|x| parse_stage(x).ok_or_else(|| ToolError::invalid(format!("unknown stage `{x}`")))).collect::<Result<_, _>>()?),
                None => None,
            };
            let steps = p.include_steps.unwrap_or(false);
            let events: Vec<_> = s
                .world
                .trace
                .iter()
                .filter(|e| p.since_tick.map(|t| e.tick >= t).unwrap_or(true))
                .filter(|e| p.creature.as_ref().map(|c| e.creature.is_empty() || &e.creature == c).unwrap_or(true))
                .filter(|e| stages.as_ref().map(|st| st.contains(&e.stage)).unwrap_or(true))
                .filter(|e| p.kinds.as_ref().map(|k| k.iter().any(|x| e.kind.starts_with(x.as_str()))).unwrap_or(true))
                .filter(|e| steps || !(e.kind == "motor.step" || e.kind == "motor.plant"))
                .collect();
            let limit = p.limit.unwrap_or(200).min(5000);
            let total = events.len();
            let tail: Vec<_> = events.into_iter().rev().take(limit).rev().collect();
            Ok(json!({"total_matching": total, "returned": tail.len(), "dropped_from_ring": s.world.trace_dropped, "events": tail}))
        }),
        tool!("sim.snapshot_save", "simulation", "Write the complete simulation state to a file (used for build-and-relaunch state restoration).", PathParam, |s, p| {
            let full = s.out_path(&p.path)?;
            let snap = s.world.snapshot();
            std::fs::write(&full, serde_json::to_string(&snap).map_err(|e| ToolError::failed(e.to_string()))?).map_err(|e| ToolError::failed(e.to_string()))?;
            Ok(json!({"path": full, "tick": snap.tick, "creatures": snap.creatures.len(), "state_hash": hex(s.world.state_hash())}))
        }),
        tool!("sim.snapshot_load", "simulation", "Restore simulation state from a snapshot file. Reports anything that could not be migrated.", PathParam, |s, p| {
            let text = std::fs::read_to_string(s.in_path(&p.path)).map_err(|e| ToolError::failed(e.to_string()))?;
            let snap: WorldSnapshot = serde_json::from_str(&text).map_err(|e| ToolError::invalid(format!("snapshot is not readable by this build (state migration is not possible): {e}")))?;
            let (world, notes) = World::from_snapshot(&snap).map_err(|e| ToolError::failed(e.to_string()).with(json!({"errors": e.errors})))?;
            s.world = world;
            s.uploaded.clear();
            Ok(json!({"tick": s.world.tick, "creatures": s.world.creatures.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), "state_hash": hex(s.world.state_hash()), "migration_notes": notes, "exact": notes.is_empty()}))
        }),
        tool!("sim.reset", "simulation", "Reset the world to tick 0 with no objects; creatures are re-created from their live definitions unless told otherwise.", Reset, |s, p| {
            let defs: Vec<_> = s.world.creatures.iter().map(|c| c.def.clone()).collect();
            let env = s.world.env.clone();
            s.world = World::new();
            s.world.env = env;
            s.uploaded.clear();
            s.running = false;
            if p.keep_creatures.unwrap_or(true) {
                for (i, def) in defs.into_iter().enumerate() {
                    s.world.add_creature(def, thrum_core::Vec3::new(i as f32 * 0.9, 0.0, 0.0), 0.0).map_err(|e| ToolError::failed(e.to_string()))?;
                }
            } else {
                s.sources.clear();
            }
            Ok(json!({"tick": 0, "creatures": s.world.creatures.iter().map(|c| c.id.clone()).collect::<Vec<_>>()}))
        }),
    ]
}
