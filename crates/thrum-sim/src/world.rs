//! The simulated world: fixed timestep, scheduled stimuli, creatures, a causal trace,
//! and deterministic recording and replay.
use crate::creature::{ApplyError, ApplyReport, Creature, Frame};
use serde::{Deserialize, Serialize};
use thrum_core::def::CreatureDef;
use thrum_core::hash::{hex, StateHasher};
use thrum_core::intent::{OtherCreature, SenseEvent};
use thrum_core::trace::{Stage, TraceEvent};
use thrum_core::world::{Environment, Stimulus, StimulusKind, WorldObject};
use thrum_core::Vec3;
use thrum_mind::{MindCtx, MindState};
use thrum_motor::{MotorCtx, MotorState};

/// Fixed simulation timestep. Rendering runs at whatever rate it likes.
pub const DT: f32 = 1.0 / 60.0;
pub const TICKS_PER_SECOND: u64 = 60;
const TRACE_CAP: usize = 60_000;
const HASH_EVERY: u64 = 30;

/// One row of the per-tick behaviour history kept for outcome comparison.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub tick: u64,
    pub intent: String,
    pub fear: f32,
    pub arousal: f32,
    pub pos: Vec3,
    pub speed: f32,
    /// Distance to the attended thing, if any.
    pub focus_distance: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreatureSnapshot {
    pub def: CreatureDef,
    pub mind: MindState,
    pub motor: MotorState,
    /// What the body last reported to the mind; the next mind tick reads it.
    #[serde(default)]
    pub feedback: thrum_core::intent::BodyFeedback,
    #[serde(default)]
    pub was_moving: bool,
    /// The physical state of a creature in physics mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physics: Option<crate::physics::PhysicsSnapshot>,
    /// The state of the soft parts' secondary motion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<crate::secondary::SecondarySnapshot>,
    /// An active outside steering command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer: Option<(thrum_core::Vec3, f32)>,
}

/// Complete serializable simulation state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub format_version: u32,
    pub tick: u64,
    pub env: Environment,
    pub objects: Vec<WorldObject>,
    pub creatures: Vec<CreatureSnapshot>,
    pub pending: Vec<Stimulus>,
}

/// A definition change made while recording.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordedEdit {
    pub tick: u64,
    pub creature: String,
    pub def: CreatureDef,
}

/// Everything needed to reproduce a run: the starting state, every external
/// stimulus, every runtime definition change, and state hashes to detect divergence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    pub format_version: u32,
    pub start: WorldSnapshot,
    pub stimuli: Vec<Stimulus>,
    pub edits: Vec<RecordedEdit>,
    /// (tick, state hash) checkpoints.
    pub hashes: Vec<(u64, String)>,
    pub end_tick: u64,
}

pub struct World {
    pub tick: u64,
    pub env: Environment,
    pub objects: Vec<WorldObject>,
    pub creatures: Vec<Creature>,
    pending: Vec<Stimulus>,
    pub trace: Vec<TraceEvent>,
    /// Number of trace events dropped from the front of the ring.
    pub trace_dropped: u64,
    pub history: Vec<Vec<Sample>>,
    recording: Option<Recording>,
    /// Base directory for a generated creature's relative asset paths.
    asset_root: std::path::PathBuf,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    pub fn new() -> World {
        World {
            tick: 0,
            env: Environment::default(),
            objects: Vec::new(),
            creatures: Vec::new(),
            pending: Vec::new(),
            trace: Vec::new(),
            trace_dropped: 0,
            history: Vec::new(),
            recording: None,
            asset_root: crate::generated::default_asset_root(),
        }
    }

    /// The base directory generated creatures resolve their relative asset paths against.
    pub fn asset_root(&self) -> &std::path::Path {
        &self.asset_root
    }

    /// Set the asset root used by creatures added after this call.
    pub fn set_asset_root(&mut self, root: impl Into<std::path::PathBuf>) {
        self.asset_root = root.into();
    }

    pub fn time(&self) -> f32 {
        self.tick as f32 * DT
    }

    pub fn add_creature(&mut self, def: CreatureDef, pos: Vec3, yaw: f32) -> Result<&mut Creature, ApplyError> {
        if self.creatures.iter().any(|c| c.id == def.id) {
            return Err(ApplyError { errors: vec![format!("a creature with id `{}` already exists", def.id)], issues: vec![] });
        }
        let pos = Vec3::new(pos.x, self.env.terrain.height(pos.x, pos.z), pos.z);
        let mut c = Creature::new_in(def, pos, yaw, &self.asset_root)?;
        c.set_terrain(self.env.terrain);
        self.push_event(TraceEvent::new(self.tick, &c.id, Stage::System, "creature.add", format!("creature `{}` added", c.id)));
        self.creatures.push(c);
        self.history.push(Vec::new());
        let i = self.creatures.len() - 1;
        Ok(&mut self.creatures[i])
    }

    pub fn remove_creature(&mut self, id: &str) -> bool {
        match self.creatures.iter().position(|c| c.id == id) {
            Some(i) => {
                self.creatures.remove(i);
                self.history.remove(i);
                true
            }
            None => false,
        }
    }

    pub fn creature(&self, id: &str) -> Option<&Creature> {
        self.creatures.iter().find(|c| c.id == id)
    }

    pub fn creature_mut(&mut self, id: &str) -> Option<&mut Creature> {
        self.creatures.iter_mut().find(|c| c.id == id)
    }

    pub fn push_event(&mut self, e: TraceEvent) {
        self.trace.push(e);
        if self.trace.len() > TRACE_CAP {
            let drop = TRACE_CAP / 4;
            self.trace.drain(..drop);
            self.trace_dropped += drop as u64;
        }
    }

    /// Schedule a stimulus for the next tick. Recorded when recording.
    pub fn inject(&mut self, kind: StimulusKind) {
        self.inject_at(self.tick, kind);
    }

    pub fn inject_at(&mut self, tick: u64, kind: StimulusKind) {
        let s = Stimulus { tick: tick.max(self.tick), kind };
        if let Some(r) = &mut self.recording {
            r.stimuli.push(s.clone());
        }
        self.pending.push(s);
    }

    /// Apply a definition edit at the current tick boundary. Recorded when recording.
    pub fn apply_def(&mut self, creature: &str, def: CreatureDef, message: &str, author: &str, paths: Vec<String>) -> Result<ApplyReport, ApplyError> {
        let tick = self.tick;
        let c = self.creature_mut(creature).ok_or_else(|| ApplyError { errors: vec![format!("unknown creature `{creature}`")], issues: vec![] })?;
        let result = c.apply_def(def.clone(), message, author, paths);
        match &result {
            Ok(r) if !r.unchanged => {
                let summary = format!(
                    "revision {} live: changed {:?}, rebuilt {} artifact(s) in {:.1} ms",
                    &r.revision[..8.min(r.revision.len())],
                    r.changed,
                    r.rebuilt.len(),
                    r.total_ms
                );
                let data = serde_json::to_value(r).unwrap_or_default();
                self.push_event(TraceEvent::new(tick, creature, Stage::System, "def.applied", summary).data(data));
                if let Some(rec) = &mut self.recording {
                    rec.edits.push(RecordedEdit { tick, creature: creature.to_string(), def });
                }
            }
            Err(e) => {
                self.push_event(TraceEvent::new(tick, creature, Stage::System, "def.rejected", format!("edit rejected: {}", e.errors.join("; "))));
            }
            _ => {}
        }
        result
    }

    pub fn set_param(&mut self, creature: &str, path: &str, value: f32, author: &str) -> Result<ApplyReport, ApplyError> {
        if path.starts_with("gen.") {
            let c = self.creature_mut(creature).ok_or_else(|| ApplyError { errors: vec![format!("unknown creature `{creature}`")], issues: vec![] })?;
            let def = c.gen_def_with_param(path, value)?;
            return self.apply_def(creature, def, &format!("set {path} = {value}"), author, vec![path.to_string()]);
        }
        let c = self.creature(creature).ok_or_else(|| ApplyError { errors: vec![format!("unknown creature `{creature}`")], issues: vec![] })?;
        let mut def = c.def.clone();
        if let Some(name) = path.strip_prefix("motor.") {
            def.motor.params.insert(name.to_string(), value);
        } else if let Some(name) = path.strip_prefix("perception.") {
            let p = &mut def.perception;
            match name {
                "fov_deg" => p.fov_deg = value,
                "view_range" => p.view_range = value,
                "hearing_range" => p.hearing_range = value,
                "near_sense" => p.near_sense = value,
                "memory_span" => p.memory_span = value,
                _ => return Err(ApplyError { errors: vec![format!("unknown parameter `{path}`")], issues: vec![] }),
            }
        } else {
            def.set_param(path, value).map_err(|e| ApplyError { errors: vec![e.to_string()], issues: vec![] })?;
        }
        self.apply_def(creature, def, &format!("set {path} = {value}"), author, vec![path.to_string()])
    }

    fn apply_stimulus(&mut self, s: &Stimulus, sense: &mut Vec<(Option<String>, SenseEvent)>) {
        let tick = self.tick;
        let ev = |kind: &str, summary: String| TraceEvent::new(tick, "", Stage::Stimulus, kind, summary);
        match &s.kind {
            StimulusKind::ObjectAppear { object } => {
                self.objects.retain(|o| o.id != object.id);
                let mut o = object.clone();
                if o.pos.y == 0.0 {
                    o.pos.y = self.env.terrain.height(o.pos.x, o.pos.z) + o.radius;
                }
                self.push_event(
                    ev("stimulus.object_appear", format!("object `{}` ({:?}) appears at ({:.2}, {:.2})", o.id, o.kind, o.pos.x, o.pos.z)).cause(o.id.clone()),
                );
                self.objects.push(o);
            }
            StimulusKind::ObjectMove { id, to, speed } => {
                if let Some(o) = self.objects.iter_mut().find(|o| o.id == *id) {
                    o.target = Some(*to);
                    o.speed = *speed;
                    self.push_event(
                        ev("stimulus.object_move", format!("object `{id}` starts moving to ({:.2}, {:.2}) at {speed:.2} m/s", to.x, to.z)).cause(id.clone()),
                    );
                }
            }
            StimulusKind::ObjectRemove { id } => {
                self.objects.retain(|o| o.id != *id);
                self.push_event(ev("stimulus.object_remove", format!("object `{id}` removed")).cause(id.clone()));
            }
            StimulusKind::Sound { pos, loudness, label } => {
                sense.push((None, SenseEvent::Sound { pos: *pos, loudness: *loudness, label: label.clone() }));
                self.push_event(
                    ev("stimulus.sound", format!("sound `{label}` (loudness {loudness:.2}) at ({:.2}, {:.2})", pos.x, pos.z)).cause(format!("sound:{label}")),
                );
            }
            StimulusKind::Touch { creature, part, intensity, gentle } => {
                sense.push((Some(creature.clone()), SenseEvent::Touch { part: part.clone(), intensity: *intensity, gentle: *gentle }));
                self.push_event(
                    ev("stimulus.touch", format!("{} touch on `{creature}` ({part}), intensity {intensity:.2}", if *gentle { "gentle" } else { "sharp" }))
                        .cause("touch"),
                );
            }
            StimulusKind::Startle { pos, intensity } => {
                sense.push((None, SenseEvent::Startle { pos: *pos, intensity: *intensity }));
                self.push_event(
                    ev("stimulus.startle", format!("startling event (intensity {intensity:.2}) at ({:.2}, {:.2})", pos.x, pos.z)).cause("sound:startle"),
                );
            }
            StimulusKind::Direct { creature, drive } => {
                let mut events = Vec::new();
                let result = match self.creatures.iter_mut().find(|c| c.id == *creature) {
                    Some(c) => c.mind.direct(creature, drive.clone(), tick, &mut events),
                    None => Err(format!("unknown creature `{creature}`")),
                };
                match (&result, drive) {
                    (Ok(()), Some(d)) => {
                        self.push_event(ev("stimulus.direct", format!("`{creature}` is directed: `{}`", d.id)).cause(creature.clone()));
                    }
                    (Ok(()), None) => {
                        self.push_event(ev("stimulus.direct", format!("`{creature}`'s drives are cleared")).cause(creature.clone()));
                    }
                    (Err(e), _) => {
                        self.push_event(ev("stimulus.direct_rejected", format!("directive for `{creature}` refused: {e}")).cause(creature.clone()));
                    }
                }
                for e in events {
                    self.push_event(e);
                }
            }
            StimulusKind::Act { creature, action } => {
                let mut events = Vec::new();
                match self.creatures.iter_mut().find(|c| c.id == *creature) {
                    Some(c) => {
                        c.mind.act(creature, *action, tick, &mut events);
                        self.push_event(ev("stimulus.act", format!("`{creature}` is asked to {action:?}")).cause(creature.clone()));
                    }
                    None => self.push_event(ev("stimulus.act_rejected", format!("unknown creature `{creature}`")).cause(creature.clone())),
                }
                for e in events {
                    self.push_event(e);
                }
            }
            StimulusKind::Steer { creature, to, speed } => {
                let speed = speed.clamp(0.0, 1.0);
                if let Some(c) = self.creatures.iter_mut().find(|c| c.id == *creature) {
                    c.steer = to.map(|t| (t, speed));
                }
                let what = match to {
                    Some(t) => format!("steered to ({:.2}, {:.2}) at {:.0}% of top speed", t.x, t.z, speed * 100.0),
                    None => "steering released".into(),
                };
                self.push_event(ev("stimulus.steer", format!("`{creature}` {what}")).cause("steer"));
            }
            StimulusKind::SetEnv { key, value } => {
                let ok = self.env.set(key, *value).is_ok();
                self.push_event(ev("stimulus.env", format!("environment {key} = {value}{}", if ok { "" } else { " (unknown key, ignored)" })));
            }
        }
    }

    /// Advance the simulation by exactly one fixed tick.
    pub fn step(&mut self) {
        let tick = self.tick;
        // 1. Stimuli due now.
        let mut sense: Vec<(Option<String>, SenseEvent)> = Vec::new();
        let due: Vec<Stimulus> = {
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending).into_iter().partition(|s| s.tick <= tick);
            self.pending = later;
            due
        };
        for s in &due {
            self.apply_stimulus(s, &mut sense);
        }
        // 2. Scripted object motion.
        for o in &mut self.objects {
            match o.target {
                Some(t) => {
                    let d = t - o.pos;
                    let dist = Vec3::new(d.x, 0.0, d.z).length();
                    let step = o.speed * DT;
                    if dist <= step || o.speed <= 0.0 {
                        o.pos = Vec3::new(t.x, o.pos.y, t.z);
                        o.vel = Vec3::ZERO;
                        o.target = None;
                    } else {
                        let dir = Vec3::new(d.x, 0.0, d.z) / dist;
                        o.vel = dir * o.speed;
                        o.pos += o.vel * DT;
                    }
                    o.pos.y = self.env.terrain.height(o.pos.x, o.pos.z) + o.radius;
                }
                None => o.vel = Vec3::ZERO,
            }
        }
        // 3. Creatures: mind, then body.
        let others_all: Vec<OtherCreature> = self
            .creatures
            .iter()
            .map(|c| OtherCreature { id: c.id.clone(), pos: c.feedback.pos, vel: c.motor.state().vel, radius: c.feedback.radius })
            .collect();
        let solids: Vec<(Vec3, f32)> = self.objects.iter().filter(|o| o.solid).map(|o| (o.pos, o.radius)).collect();
        let mut new_events: Vec<TraceEvent> = Vec::new();
        for ci in 0..self.creatures.len() {
            let c = &mut self.creatures[ci];
            let others: Vec<OtherCreature> = others_all.iter().filter(|o| o.id != c.id).cloned().collect();
            let events: Vec<SenseEvent> = sense.iter().filter(|(who, _)| who.as_deref().map(|w| w == c.id).unwrap_or(true)).map(|(_, e)| e.clone()).collect();
            let ctx = MindCtx { tick, dt: DT, creature_id: &c.id, body: &c.feedback, objects: &self.objects, others: &others, events: &events, env: &self.env };
            let mut intent = c.mind.tick(&ctx, &mut new_events);
            if let Some((to, speed)) = c.steer {
                if intent.kind != thrum_core::def::IntentKind::Backflip {
                    intent.move_target = Some(to);
                    intent.speed = speed;
                    intent.standoff = 0.2;
                    intent.face_focus = false;
                }
            }
            let mut obstacles = solids.clone();
            obstacles.extend(others.iter().map(|o| (o.pos, o.radius * 0.8)));
            let mut out = c
                .motor
                .tick(&c.assets.skeleton, &MotorCtx { dt: DT, intent: &intent, terrain: &self.env.terrain, obstacles: &obstacles, light: self.env.light });
            // Physics mode: the motor's pose is the target; the body's readback is the frame.
            if let Some(ph) = c.physics.as_mut() {
                let vel = c.motor.state().vel;
                match ph.tick(tick, &c.id, &intent, &out.pose, vel, &out.feedback) {
                    Ok(p) => {
                        new_events.extend(p.events);
                        out.root = p.root;
                        out.pose = p.pose;
                        out.feedback = p.feedback;
                    }
                    Err(e) => {
                        new_events.push(TraceEvent::new(
                            tick,
                            &c.id,
                            Stage::System,
                            "physics.error",
                            format!("physics stopped, the creature is kinematic again: {e}"),
                        ));
                        c.physics = None;
                    }
                }
            }
            // Animated mode: soft parts follow the kinematic pose with spring lag and droop.
            if c.physics.is_none() {
                c.secondary.apply(&c.assets.skeleton, &out.root, &mut out.pose, &self.env.terrain);
            }
            for e in &out.diag.events {
                let (kind, detail) = e.split_once(':').unwrap_or((e.as_str(), ""));
                let summary = match kind {
                    "step" => format!("{detail} lifts to step"),
                    "settle_step" => format!("{detail} steps to square up the stance"),
                    "plant" => format!("{detail} plants"),
                    "blink" => "blinks".to_string(),
                    "ear_flick" => "ear flicks".to_string(),
                    "turn_to_focus" => "turns its body towards the focus".to_string(),
                    other => other.to_string(),
                };
                new_events.push(TraceEvent::new(tick, &c.id, Stage::Motor, &format!("motor.{kind}"), summary).cause(intent.intent_id.clone()));
            }
            let moving = out.diag.speed_frac > 0.06;
            if moving != c.was_moving {
                let (kind, summary) = if moving {
                    ("movement.start", format!("starts moving ({} at {:.2} m/s)", intent.intent_id, out.diag.speed))
                } else {
                    ("movement.stop", format!("comes to a stop during `{}`", intent.intent_id))
                };
                new_events.push(TraceEvent::new(tick, &c.id, Stage::Movement, kind, summary).cause(intent.intent_id.clone()));
                c.was_moving = moving;
            }
            let focus_distance = intent.focus.filter(|_| intent.focus_id.is_some()).map(|f| (f - out.feedback.pos).length());
            self.history[ci].push(Sample {
                tick,
                intent: intent.intent_id.clone(),
                fear: intent.fear,
                arousal: intent.arousal,
                pos: out.feedback.pos,
                speed: out.diag.speed,
                focus_distance,
            });
            c.feedback = out.feedback;
            c.frame = Frame { root: out.root, pose: out.pose, eyes: out.eyes, diag: out.diag };
            c.intent = intent;
        }
        for e in new_events {
            self.push_event(e);
        }
        self.tick += 1;
        if self.tick % HASH_EVERY == 0 {
            let h = hex(self.state_hash());
            if let Some(r) = &mut self.recording {
                r.hashes.push((self.tick, h));
                r.end_tick = self.tick;
            }
        } else if let Some(r) = &mut self.recording {
            r.end_tick = self.tick;
        }
    }

    pub fn advance(&mut self, ticks: u64) {
        for _ in 0..ticks {
            self.step();
        }
    }

    /// Hash of the complete simulation state (bit-exact floats).
    pub fn state_hash(&self) -> u64 {
        let mut h = StateHasher::new();
        h.u64(self.tick);
        for o in &self.objects {
            h.str(&o.id).vec3(o.pos).vec3(o.vel);
        }
        for c in &self.creatures {
            h.str(&c.id);
            c.mind.hash(&mut h);
            c.motor.hash(&mut h);
            if let Some(p) = &c.physics {
                p.hash(&mut h);
            }
            c.secondary.hash(&mut h);
            if let Some((to, speed)) = c.steer {
                h.vec3(to).f32(speed);
            }
        }
        h.finish()
    }

    pub fn snapshot(&self) -> WorldSnapshot {
        WorldSnapshot {
            format_version: thrum_core::FORMAT_VERSION,
            tick: self.tick,
            env: self.env.clone(),
            objects: self.objects.clone(),
            creatures: self
                .creatures
                .iter()
                .map(|c| CreatureSnapshot {
                    def: c.def.clone(),
                    mind: c.mind.state().clone(),
                    motor: c.motor.state().clone(),
                    feedback: c.feedback,
                    was_moving: c.was_moving,
                    physics: c.physics.as_ref().map(|p| p.snapshot()),
                    secondary: c.secondary.snapshot(),
                    steer: c.steer,
                })
                .collect(),
            pending: self.pending.clone(),
        }
    }

    /// Rebuild a world from a snapshot. Returns notes about any state that could not
    /// be carried over (and was reset) because it no longer fits the creature.
    pub fn from_snapshot(snap: &WorldSnapshot) -> Result<(World, Vec<String>), ApplyError> {
        Self::from_snapshot_in(snap, &crate::generated::default_asset_root())
    }

    /// Like [`World::from_snapshot`], resolving generated creatures' asset paths against `asset_root`.
    pub fn from_snapshot_in(snap: &WorldSnapshot, asset_root: &std::path::Path) -> Result<(World, Vec<String>), ApplyError> {
        let mut notes = Vec::new();
        if snap.format_version > thrum_core::FORMAT_VERSION {
            return Err(ApplyError {
                errors: vec![format!(
                    "snapshot format_version {} is newer than supported {}; migration is not possible",
                    snap.format_version,
                    thrum_core::FORMAT_VERSION
                )],
                issues: vec![],
            });
        }
        let mut w = World::new();
        w.asset_root = asset_root.to_path_buf();
        w.tick = snap.tick;
        w.env = snap.env.clone();
        w.objects = snap.objects.clone();
        w.pending = snap.pending.clone();
        for cs in &snap.creatures {
            let mut c = Creature::new_in(cs.def.clone(), cs.motor.pos, cs.motor.yaw, asset_root)?;
            c.mind.restore(cs.mind.clone());
            let fits = cs.motor.prev_local.len() == c.assets.skeleton.bones.len()
                && cs.motor.legs.len() == c.motor.rig.legs.len()
                && cs.motor.ears.len() == c.motor.rig.ears.len()
                && cs.motor.eye_gaze.len() == c.motor.rig.eyes.len()
                && cs.motor.arms.len() == c.motor.rig.arms.len();
            if fits {
                c.motor.restore(cs.motor.clone());
            } else {
                notes.push(format!(
                    "creature `{}`: saved motor state does not fit the current rig (bone or limb count changed); motor state was reset at the saved position",
                    c.id
                ));
            }
            c.feedback = cs.feedback;
            c.was_moving = cs.was_moving;
            c.set_terrain(w.env.terrain);
            match (c.physics.as_mut(), &cs.physics) {
                (Some(p), Some(snap)) => {
                    if let Err(e) = p.restore(snap) {
                        notes.push(format!("creature `{}`: saved physical state does not fit the current body ({e}); the body restarts at rest", c.id));
                    }
                }
                (Some(_), None) => notes.push(format!("creature `{}`: the snapshot has no physical state; the body starts at rest", c.id)),
                (None, Some(_)) => notes.push(format!("creature `{}`: the snapshot's physical state was dropped (physics is off or unavailable)", c.id)),
                (None, None) => {}
            }
            c.steer = cs.steer;
            if !c.secondary.restore(cs.secondary.as_ref()) {
                notes.push(format!("creature `{}`: saved secondary-motion state does not fit the current rig; the soft parts restart at rest", c.id));
            }
            if c.physics.is_none() {
                c.feedback.pos = cs.motor.pos;
                c.feedback.yaw = cs.motor.yaw;
            }
            w.creatures.push(c);
            w.history.push(Vec::new());
        }
        Ok((w, notes))
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn start_recording(&mut self) {
        self.recording = Some(Recording {
            format_version: thrum_core::FORMAT_VERSION,
            start: self.snapshot(),
            stimuli: Vec::new(),
            edits: Vec::new(),
            hashes: vec![(self.tick, hex(self.state_hash()))],
            end_tick: self.tick,
        });
        self.push_event(TraceEvent::new(self.tick, "", Stage::System, "record.start", "recording started"));
    }

    pub fn stop_recording(&mut self) -> Option<Recording> {
        let r = self.recording.take();
        if r.is_some() {
            self.push_event(TraceEvent::new(self.tick, "", Stage::System, "record.stop", "recording stopped"));
        }
        r
    }

    /// Recording so far, without stopping.
    pub fn recording(&self) -> Option<&Recording> {
        self.recording.as_ref()
    }
}

/// A change applied to a recording's starting state before replaying it: the basis
/// of "same stimulus, different creature" comparisons.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Override {
    pub creature: String,
    pub path: String,
    pub value: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReplayReport {
    pub ticks: u64,
    pub checkpoints: usize,
    /// First checkpoint tick whose state hash differs from the recording, if any.
    /// Always `None`-meaningful only for replays without overrides.
    pub diverged_at: Option<u64>,
    pub overrides: Vec<Override>,
    pub notes: Vec<String>,
    pub final_hash: String,
}

/// Re-run a recording headlessly. Without overrides the state hashes must match the
/// recording exactly; with overrides the run is a controlled experiment and
/// divergence is expected.
pub fn replay(rec: &Recording, overrides: &[Override]) -> Result<(World, ReplayReport), ApplyError> {
    replay_in(rec, overrides, &crate::generated::default_asset_root())
}

/// Like [`replay`], resolving generated creatures' asset paths against `asset_root`.
pub fn replay_in(rec: &Recording, overrides: &[Override], asset_root: &std::path::Path) -> Result<(World, ReplayReport), ApplyError> {
    let (mut w, notes) = World::from_snapshot_in(&rec.start, asset_root)?;
    for o in overrides {
        w.set_param(&o.creature, &o.path, o.value, "replay-override")?;
    }
    let mut stimuli = rec.stimuli.clone();
    stimuli.sort_by_key(|s| s.tick);
    let mut si = 0;
    let mut ei = 0;
    let mut hi = 0;
    let mut diverged_at = None;
    let check = |w: &World, hi: &mut usize, diverged: &mut Option<u64>| {
        while *hi < rec.hashes.len() && rec.hashes[*hi].0 <= w.tick {
            if rec.hashes[*hi].0 == w.tick && rec.hashes[*hi].1 != hex(w.state_hash()) && diverged.is_none() {
                *diverged = Some(w.tick);
            }
            *hi += 1;
        }
    };
    check(&w, &mut hi, &mut diverged_at);
    while w.tick < rec.end_tick {
        while ei < rec.edits.len() && rec.edits[ei].tick <= w.tick {
            let e = &rec.edits[ei];
            // Overridden parameters stay overridden across recorded edits.
            let mut def = e.def.clone();
            for o in overrides.iter().filter(|o| o.creature == e.creature) {
                match (o.path.strip_prefix("gen."), def.generator.as_mut()) {
                    (Some(key), Some(g)) => {
                        g.overrides.insert(key.to_string(), f64::from(o.value));
                    }
                    _ => {
                        let _ = def.set_param(&o.path, o.value);
                    }
                }
            }
            w.apply_def(&e.creature, def, "replayed edit", "replay", vec![])?;
            ei += 1;
        }
        while si < stimuli.len() && stimuli[si].tick <= w.tick {
            w.pending.push(stimuli[si].clone());
            si += 1;
        }
        w.step();
        check(&w, &mut hi, &mut diverged_at);
    }
    let report = ReplayReport {
        ticks: rec.end_tick - rec.start.tick,
        checkpoints: rec.hashes.len(),
        diverged_at,
        overrides: overrides.to_vec(),
        notes,
        final_hash: hex(w.state_hash()),
    };
    Ok((w, report))
}
