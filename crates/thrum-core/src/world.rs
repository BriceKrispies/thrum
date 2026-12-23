//! The environment a creature lives in and the stimuli that can reach it.
use glam::Vec3;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Ball,
    Box,
    Food,
    /// Stands in for something alive and unknown (moves on its own).
    Critter,
}

/// A thing in the world. Creatures see these only through perception.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldObject {
    pub id: String,
    pub kind: ObjectKind,
    pub pos: Vec3,
    #[serde(default)]
    pub vel: Vec3,
    pub radius: f32,
    #[serde(default = "default_color")]
    pub color: [f32; 3],
    /// Blocks movement and sight.
    #[serde(default)]
    pub solid: bool,
    /// Scripted motion: walk towards `target` at `speed` until reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Vec3>,
    #[serde(default)]
    pub speed: f32,
}

fn default_color() -> [f32; 3] {
    [0.85, 0.35, 0.25]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StimulusKind {
    /// A new object enters the world.
    ObjectAppear {
        object: WorldObject,
    },
    /// An existing object starts moving towards a point.
    ObjectMove {
        id: String,
        to: Vec3,
        speed: f32,
    },
    ObjectRemove {
        id: String,
    },
    /// A spatial sound event; `loudness` 1 is audible out to the hearing range.
    Sound {
        pos: Vec3,
        loudness: f32,
        label: String,
    },
    /// Direct interaction with a creature: `gentle` is a pat, otherwise a poke.
    Touch {
        creature: String,
        part: String,
        intensity: f32,
        gentle: bool,
    },
    /// A sudden unexpected event (bang, flash) at a position.
    Startle {
        pos: Vec3,
        intensity: f32,
    },
    /// Install a drive in a creature's mind (`Some`), or clear all its drives (`None`). The
    /// stimulus carries the resolved drive, never the words it came from, so recordings replay
    /// exactly. Higher level than `Steer`, which is a direct override of the motor target.
    Direct {
        creature: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        drive: Option<crate::directive::Drive>,
    },
    /// Ask a creature for a one-shot action (a jump). Its drives stay in force; the mind
    /// holds the request until the body can begin it.
    Act {
        creature: String,
        action: crate::directive::Action,
    },
    /// Steer a creature from outside: move towards `to` at `speed` (fraction of its top speed,
    /// 0..1), overriding where its mind wants to go and any drive; `to` absent hands control
    /// back to the mind. This is the low-level override; prefer `Direct` for goals.
    Steer {
        creature: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<Vec3>,
        #[serde(default)]
        speed: f32,
    },
    /// Change an environment condition.
    SetEnv {
        key: String,
        value: f32,
    },
}

/// A stimulus scheduled for a simulation tick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stimulus {
    pub tick: u64,
    #[serde(flatten)]
    pub kind: StimulusKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Terrain {
    Flat,
    /// Smooth rolling ground: `amplitude` metres, features about `scale` metres wide.
    Hills {
        amplitude: f32,
        scale: f32,
        seed: u32,
    },
}

impl Terrain {
    pub fn height(&self, x: f32, z: f32) -> f32 {
        match *self {
            Terrain::Flat => 0.0,
            Terrain::Hills { amplitude, scale, seed } => {
                let s = scale.max(0.05);
                let p = Vec3::new(x / s, 0.37, z / s);
                let n = crate::rng::noise3(seed, p) * 0.7 + crate::rng::noise3(seed.wrapping_add(7), p * 2.3) * 0.3;
                n * amplitude
            }
        }
    }

    pub fn normal(&self, x: f32, z: f32) -> Vec3 {
        let e = 0.02;
        let dx = self.height(x + e, z) - self.height(x - e, z);
        let dz = self.height(x, z + e) - self.height(x, z - e);
        Vec3::new(-dx, 2.0 * e, -dz).normalize_or(Vec3::Y)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub terrain: Terrain,
    /// Ambient light level in [0, 1]; low light shortens view range.
    pub light: f32,
    /// Background noise in [0, 1]; masks quiet sounds.
    pub noise: f32,
    /// Name of the lighting preset used for rendering.
    pub lighting: String,
}

impl Default for Environment {
    fn default() -> Self {
        Self { terrain: Terrain::Flat, light: 1.0, noise: 0.0, lighting: "studio".into() }
    }
}

impl Environment {
    pub fn set(&mut self, key: &str, value: f32) -> Result<(), crate::CoreError> {
        match key {
            "light" => self.light = value.clamp(0.0, 1.0),
            "noise" => self.noise = value.clamp(0.0, 1.0),
            _ => return Err(crate::CoreError::UnknownParam(format!("env.{key}"))),
        }
        Ok(())
    }
}
