//! The contract between the mind (perception, state, intent selection) and the body
//! (procedural motor control). The mind emits a [`MotorIntent`] every tick; the body
//! reports [`BodyFeedback`] back. Neither side reaches into the other's internals.
use crate::def::IntentKind;
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// What the mind asks of the body this tick. Continuous values are targets; the motor
/// system approaches them smoothly and never snaps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotorIntent {
    pub kind: IntentKind,
    /// Id of the active intent definition.
    pub intent_id: String,
    /// World position the creature attends to (gaze, ears), if any.
    pub focus: Option<Vec3>,
    /// Id of the attended object or creature, if any.
    pub focus_id: Option<String>,
    /// World position to move towards, if any.
    pub move_target: Option<Vec3>,
    /// Desired speed as a fraction of the creature's top speed, in [0, 1].
    pub speed: f32,
    /// Stop when within this distance of `move_target` (m).
    pub standoff: f32,
    /// When moving, keep the body turned towards the focus (backing away) instead of
    /// towards the direction of travel.
    pub face_focus: bool,
    /// Posture targets.
    /// 0 standing tall .. 1 fully crouched.
    pub crouch: f32,
    /// -1 leaning back / recoiling .. +1 leaning in.
    pub lean: f32,
    /// -1 head low .. +1 head high.
    pub head_height: f32,
    /// -1 ears flattened back .. +1 pricked forward.
    pub ears: f32,
    /// -1 tail tucked .. +1 tail high.
    pub tail: f32,
    /// 0 still .. 1 wagging hard.
    pub tail_wag: f32,
    /// Internal state made visible to the body.
    /// 0 drowsy .. 1 highly aroused.
    pub arousal: f32,
    pub fear: f32,
    pub fatigue: f32,
    /// -1 distressed .. +1 content.
    pub mood: f32,
    /// 0 gaze drifts freely .. 1 gaze locked on the focus.
    pub attention: f32,
    /// One-tick impulse in [0, 1]: flinch this hard right now.
    pub startle: f32,
    /// How hard the creature is pushing to get there, in [0, 1]. Set from a drive's manner
    /// (`urgency`); the motor decides what it changes.
    #[serde(default = "half")]
    pub urgency: f32,
    /// How much energy the movement spends, in [0, 1] (`energy` in a drive's manner).
    #[serde(default = "half")]
    pub energy: f32,
    /// How quietly the creature moves, in [0, 1] (`stealth` in a drive's manner). 0 is ordinary.
    #[serde(default)]
    pub stealth: f32,
    /// A jump is requested. The body begins it when its feet allow and reports `leaping`.
    #[serde(default)]
    pub leap: bool,
}

fn half() -> f32 {
    0.5
}

impl Default for MotorIntent {
    fn default() -> Self {
        Self {
            kind: IntentKind::Idle,
            intent_id: "idle".into(),
            focus: None,
            focus_id: None,
            move_target: None,
            speed: 0.0,
            standoff: 0.3,
            face_focus: false,
            crouch: 0.0,
            lean: 0.0,
            head_height: 0.0,
            ears: 0.2,
            tail: 0.2,
            tail_wag: 0.0,
            arousal: 0.3,
            fear: 0.0,
            fatigue: 0.0,
            mood: 0.2,
            attention: 0.0,
            startle: 0.0,
            urgency: 0.5,
            energy: 0.5,
            stealth: 0.0,
            leap: false,
        }
    }
}

/// What the body tells the mind about itself each tick.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyFeedback {
    /// Body position on the ground (world).
    pub pos: Vec3,
    /// Heading as a yaw angle about +Y; 0 faces +Z.
    pub yaw: f32,
    /// Horizontal speed (m/s) and the creature's top speed (m/s).
    pub speed: f32,
    pub top_speed: f32,
    /// World position of the eyes and the unit direction the head faces.
    pub eye_pos: Vec3,
    pub head_dir: Vec3,
    /// True when a requested move target has been reached (within standoff).
    pub arrived: bool,
    /// True when movement is obstructed.
    pub blocked: bool,
    /// Physical effort in [0, 1] this tick.
    pub exertion: f32,
    /// Body radius for spacing decisions (m).
    pub radius: f32,
    /// True from the wind-up of a backflip until the landing has been absorbed.
    #[serde(default)]
    pub flipping: bool,
    /// True from the gather of a jump until its landing has been absorbed.
    #[serde(default)]
    pub leaping: bool,
}

impl Default for BodyFeedback {
    fn default() -> Self {
        Self {
            pos: Vec3::ZERO,
            yaw: 0.0,
            speed: 0.0,
            top_speed: 0.6,
            eye_pos: Vec3::new(0.0, 0.25, 0.1),
            head_dir: Vec3::Z,
            arrived: false,
            blocked: false,
            exertion: 0.0,
            radius: 0.15,
            flipping: false,
            leaping: false,
        }
    }
}

/// A momentary event that can be sensed (as opposed to persistent objects).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SenseEvent {
    Sound { pos: Vec3, loudness: f32, label: String },
    Touch { part: String, intensity: f32, gentle: bool },
    Startle { pos: Vec3, intensity: f32 },
}

/// Another creature as it can be perceived.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OtherCreature {
    pub id: String,
    pub pos: Vec3,
    pub vel: Vec3,
    pub radius: f32,
}
