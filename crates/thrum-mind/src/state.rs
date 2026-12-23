//! Everything a mind needs to resume exactly where it left off.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_core::hash::StateHasher;
use thrum_core::rng::Rng;
use thrum_core::Vec3;

/// Capacity of the experience ring buffer.
pub const EXPERIENCE_CAP: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerceptClass {
    Object,
    Creature,
    Sound,
}

/// One sensed (or remembered) thing, with its appraisal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Percept {
    pub id: String,
    pub class: PerceptClass,
    /// Last known position.
    pub pos: Vec3,
    /// Estimated velocity (m/s).
    pub vel: Vec3,
    pub distance: f32,
    /// Sensed this tick.
    pub visible: bool,
    pub first_seen: u64,
    pub last_seen: u64,
    /// Positive when approaching the creature (m/s).
    pub closing_speed: f32,
    pub radius: f32,
    /// Seconds since last sensed.
    pub unseen: f32,
    pub familiarity: f32,
    pub valence: f32,
    pub novelty: f32,
    pub threat: f32,
    pub interest: f32,
    pub salience: f32,
}

/// Long-term memory of one id; outlives the percept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub familiarity: f32,
    pub valence: f32,
    /// Seconds since last observed.
    pub unobserved: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Experience {
    pub tick: u64,
    pub kind: String,
    pub id: String,
}

/// A drive in force: the drive itself, when it started, and how long it has been in force
/// (time spent preempted by a reflex does not count).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActiveDrive {
    pub drive: thrum_core::directive::Drive,
    pub start_tick: u64,
    pub active_time: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MindState {
    pub rng: Rng,
    pub percepts: BTreeMap<String, Percept>,
    pub memory: BTreeMap<String, MemoryEntry>,
    pub experiences: Vec<Experience>,
    pub arousal: f32,
    pub fear: f32,
    pub fatigue: f32,
    pub mood: f32,
    pub curiosity: f32,
    pub attention: f32,
    /// Id of the active intent definition.
    pub active: String,
    /// Seconds in the active intent.
    pub intent_time: f32,
    pub focus: Option<String>,
    pub wander_origin: Option<Vec3>,
    pub wander_target: Option<Vec3>,
    pub wander_time: f32,
    pub glance: Option<Vec3>,
    pub glance_timer: f32,
    pub prev_blocked: bool,
    pub prev_arrived: bool,
    pub fear_high: bool,
    pub arousal_high: bool,
    pub fatigue_high: bool,
    /// The urge to play, in [0, 1]. Built by contentment and gentle touch, spent by a backflip.
    #[serde(default)]
    pub playfulness: f32,
    #[serde(default)]
    pub prev_flipping: bool,
    /// Drives in force, in the order they were installed.
    #[serde(default)]
    pub drives: Vec<ActiveDrive>,
    /// True while a reflex (fear, a startle or a backflip) holds the body and the drives wait.
    #[serde(default)]
    pub drive_preempted: bool,
    /// Seconds a requested jump has waited for the body to begin it; `None` when none is asked.
    #[serde(default)]
    pub leap_wait: Option<f32>,
    /// The body was leaping last tick.
    #[serde(default)]
    pub prev_leaping: bool,
}

impl MindState {
    pub fn new(mut rng: Rng, active: String) -> Self {
        let glance_timer = rng.range(1.0, 3.0);
        Self {
            rng,
            percepts: BTreeMap::new(),
            memory: BTreeMap::new(),
            experiences: Vec::new(),
            arousal: 0.3,
            fear: 0.0,
            fatigue: 0.0,
            mood: 0.2,
            curiosity: 0.2,
            attention: 0.0,
            active,
            intent_time: 0.0,
            focus: None,
            wander_origin: None,
            wander_target: None,
            wander_time: 0.0,
            glance: None,
            glance_timer,
            prev_blocked: false,
            prev_arrived: false,
            fear_high: false,
            arousal_high: false,
            fatigue_high: false,
            playfulness: 0.0,
            prev_flipping: false,
            drives: Vec::new(),
            drive_preempted: false,
            leap_wait: None,
            prev_leaping: false,
        }
    }

    pub(crate) fn note(&mut self, tick: u64, kind: &str, id: &str) {
        if self.experiences.len() >= EXPERIENCE_CAP {
            self.experiences.remove(0);
        }
        self.experiences.push(Experience { tick, kind: kind.to_string(), id: id.to_string() });
    }

    pub(crate) fn hash_into(&self, h: &mut StateHasher) {
        h.u64(self.rng.state_bits());
        h.u32(self.percepts.len() as u32);
        for (id, p) in &self.percepts {
            h.str(id).u32(p.class as u32).vec3(p.pos).vec3(p.vel).f32(p.distance);
            h.u32(p.visible as u32).u64(p.first_seen).u64(p.last_seen);
            h.f32(p.closing_speed).f32(p.radius).f32(p.unseen).f32(p.familiarity).f32(p.valence);
            h.f32(p.novelty).f32(p.threat).f32(p.interest).f32(p.salience);
        }
        h.u32(self.memory.len() as u32);
        for (id, m) in &self.memory {
            h.str(id).f32(m.familiarity).f32(m.valence).f32(m.unobserved);
        }
        h.u32(self.experiences.len() as u32);
        for e in &self.experiences {
            h.u64(e.tick).str(&e.kind).str(&e.id);
        }
        h.f32(self.arousal).f32(self.fear).f32(self.fatigue).f32(self.mood).f32(self.curiosity).f32(self.attention);
        h.str(&self.active).f32(self.intent_time);
        hash_opt_str(h, self.focus.as_deref());
        hash_opt_vec(h, self.wander_origin);
        hash_opt_vec(h, self.wander_target);
        h.f32(self.wander_time);
        hash_opt_vec(h, self.glance);
        h.f32(self.glance_timer);
        h.u32(self.prev_blocked as u32 | (self.prev_arrived as u32) << 1);
        h.u32(self.fear_high as u32 | (self.arousal_high as u32) << 1 | (self.fatigue_high as u32) << 2);
        h.f32(self.playfulness).u32(self.prev_flipping as u32);
        h.u32(self.drives.len() as u32);
        for d in &self.drives {
            h.u64(thrum_core::hash::hash_json(&d.drive)).u64(d.start_tick).f32(d.active_time);
        }
        h.u32(self.drive_preempted as u32);
        if let Some(w) = self.leap_wait {
            h.f32(w);
        }
        h.u32(self.prev_leaping as u32);
    }
}

fn hash_opt_str(h: &mut StateHasher, s: Option<&str>) {
    match s {
        Some(s) => h.u32(1).str(s),
        None => h.u32(0),
    };
}

fn hash_opt_vec(h: &mut StateHasher, v: Option<Vec3>) {
    match v {
        Some(v) => h.u32(1).vec3(v),
        None => h.u32(0),
    };
}
