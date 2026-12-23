//! Tuning parameters with defaults, clamped to sane ranges.

use std::collections::BTreeMap;

pub type AnimParams = BTreeMap<String, f32>;

/// Every parameter name with its default value.
pub fn default_params(_locomotion: &str) -> AnimParams {
    [
        ("stride_scale", 1.0),
        ("body_drop_max", 0.2),
        ("step_height", 0.25),
        ("stance.seed", 0.0),
        ("cadence_scale", 1.0),
        ("bounce", 0.5),
        ("spine_sway", 0.5),
        ("tail_sway", 0.5),
        ("head_bob", 0.5),
        ("ear_twitch", 0.4),
        ("posture", 0.0),
        ("personality.boldness", 0.5),
        ("personality.sociability", 0.5),
        ("personality.energy", 0.5),
        ("personality.curiosity", 0.5),
        ("personality.calm", 0.5),
        ("personality.affection", 0.5),
        ("life", 1.0),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct P {
    pub stride_scale: f32,
    /// Largest share of the hip height a gait lowers the body by before it shortens the stride.
    pub body_drop_max: f32,
    pub step_height: f32,
    /// Seed of the stance asymmetry (head turn side, tail side, which foot is back).
    pub stance_seed: f32,
    pub cadence_scale: f32,
    pub bounce: f32,
    pub spine_sway: f32,
    pub tail_sway: f32,
    pub head_bob: f32,
    pub ear_twitch: f32,
    /// Posture parameter plus the personality baseline.
    pub posture: f32,
    pub boldness: f32,
    pub sociability: f32,
    pub energy: f32,
    pub curiosity: f32,
    pub calm: f32,
    pub affection: f32,
    /// `state.fatigue`, `0..1`: read by `react` only.
    pub fatigue: f32,
    /// `social.bonding`, `-1..1`: read by `react` only.
    pub bonding: f32,
    pub limp: BTreeMap<String, f32>,
    /// The life layer (attention, internal state, state-driven face) is on.
    pub life: bool,
    /// `stance.seed` as given (not rounded): the individual's seed for the life layer.
    pub seed_raw: f32,
    /// `state.growth` (`0..1`, 1 adult) and `state.elder` (`0..1`): the creature's age.
    pub growth: f32,
    pub elder: f32,
}

fn get(params: &AnimParams, name: &str, default: f32, lo: f32, hi: f32) -> f32 {
    match params.get(name) {
        Some(v) if v.is_finite() => v.clamp(lo, hi),
        _ => default,
    }
}

impl P {
    pub fn parse(params: &AnimParams) -> P {
        let limp = params.iter().filter_map(|(k, v)| k.strip_prefix("limp.").filter(|_| v.is_finite()).map(|id| (id.to_string(), v.clamp(0.0, 1.0)))).collect();
        let boldness = get(params, "personality.boldness", 0.5, 0.0, 1.0);
        P {
            stride_scale: get(params, "stride_scale", 1.0, 0.1, 3.0),
            body_drop_max: get(params, "body_drop_max", 0.2, 0.0, 0.3),
            step_height: get(params, "step_height", 0.25, 0.0, 0.8),
            stance_seed: get(params, "stance.seed", 0.0, -1.0e6, 1.0e6).round(),
            cadence_scale: get(params, "cadence_scale", 1.0, 0.2, 4.0),
            bounce: get(params, "bounce", 0.5, 0.0, 2.0),
            spine_sway: get(params, "spine_sway", 0.5, 0.0, 2.0),
            tail_sway: get(params, "tail_sway", 0.5, 0.0, 2.0),
            head_bob: get(params, "head_bob", 0.5, 0.0, 2.0),
            ear_twitch: get(params, "ear_twitch", 0.4, 0.0, 2.0),
            posture: (get(params, "posture", 0.0, -1.0, 1.0) + 0.8 * (boldness - 0.5)).clamp(-1.0, 1.0),
            boldness,
            sociability: get(params, "personality.sociability", 0.5, 0.0, 1.0),
            energy: get(params, "personality.energy", 0.5, 0.0, 1.0),
            curiosity: get(params, "personality.curiosity", 0.5, 0.0, 1.0),
            calm: get(params, "personality.calm", 0.5, 0.0, 1.0),
            affection: get(params, "personality.affection", 0.5, 0.0, 1.0),
            fatigue: get(params, "state.fatigue", 0.0, 0.0, 1.0),
            bonding: get(params, "social.bonding", 0.0, -1.0, 1.0),
            limp,
            life: get(params, "life", 1.0, 0.0, 1.0) >= 0.5,
            seed_raw: get(params, "stance.seed", 0.0, -1.0e6, 1.0e6),
            growth: get(params, "state.growth", 1.0, 0.0, 1.0),
            elder: get(params, "state.elder", 0.0, 0.0, 1.0),
        }
    }

    pub fn limp_of(&self, node_id: &str) -> f32 {
        self.limp.get(node_id).copied().unwrap_or(0.0)
    }
}
