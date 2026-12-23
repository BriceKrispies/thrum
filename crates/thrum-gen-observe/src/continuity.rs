//! Boundary continuity of a bridge (docs/relationship-observatory.md section 2): at every instant
//! at which control of the body changes hands, did the body move on from what it was doing, or
//! was it set somewhere else?
//!
//! The input is a sequence of frames sampled at a fixed step (channels and an observed pose each)
//! and the indices of the switches in it. A bridge synthesised from a state starts exactly at the
//! capture, so its `BridgeStart` is judged against the frames of what ran before when the caller
//! gives them (a splice), and has nothing to compare otherwise.
//!
//! Calibration so far: the limits sit between the measured values of eight example bridges of the
//! quadruped graph (2026-11-15: step 0.000..0.025 L for the clean ones and 0.14..0.21 L for the two
//! that flip a limb, velocity step 0.6..5.1 against 14..16 L/s, rotation step 1..11 against 15..32
//! degrees, body jerk 3.3k..16k L/s^3 with no separation) and are still **provisional** (marked `PROVISIONAL`): a starting value chosen to
//! separate the example bridges from a cross-fade that resets the pose, to be calibrated against
//! the example performances before any finding becomes blocking.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_perform::Observed;

/// PROVISIONAL: largest landmark position step across a switch, in `L` per frame step.
pub const MAX_POSITION_STEP_LEN: f32 = 0.05;
/// PROVISIONAL: largest landmark velocity step across a switch, `L/s`.
pub const MAX_VELOCITY_STEP_LEN_S: f32 = 4.0;
/// PROVISIONAL: largest bone rotation step across a switch, degrees per frame step.
pub const MAX_ROTATION_STEP_DEG: f32 = 12.0;
/// PROVISIONAL: a planted contact may move this far between two frames before it is a teleport, `L`.
pub const MAX_CONTACT_STEP_LEN: f32 = 0.03;
/// PROVISIONAL: largest body-channel jerk inside a decay window, `L/s^3`.
pub const MAX_BODY_JERK_LEN_S3: f32 = 10000.0;
/// PROVISIONAL: a joint turning more than this between two frames is an unstable solve, degrees.
pub const MAX_JOINT_STEP_DEG: f32 = 15.0;
/// PROVISIONAL: a switch is a pose reset when the body moves further toward neutral than toward
/// the destination over the window by at least this many `L` of mean landmark distance.
pub const POSE_RESET_MARGIN_LEN: f32 = 0.01;
/// Seconds of the window after a switch the progress and jerk measures read.
pub const WINDOW_S: f32 = 0.25;

/// One sampled instant.
#[derive(Clone)]
pub struct Frame {
    pub t: f32,
    pub channels: BTreeMap<String, f32>,
    pub obs: Observed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SwitchKind {
    BridgeStart { relationship: String },
    BridgeArrival { relationship: String, posture: String },
    PhaseJoin { relationship: String, from: String, to: String },
    Interruption { relationship: String, by: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Switch {
    pub kind: SwitchKind,
    /// Index of the first frame after the switch.
    pub index: usize,
}

/// What was measured at one switch (lengths in `L`, times in seconds).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Boundary {
    pub t: f32,
    pub position_step_len: f32,
    pub velocity_step_len_s: f32,
    pub rotation_step_deg: f32,
    pub contact_changes: Vec<String>,
    pub contact_teleport_len: f32,
    pub teleporting: Option<String>,
    pub body_jerk_len_s3: f32,
    /// Mean landmark distance moved toward the destination and toward neutral over the window.
    pub progress_to_destination_len: f32,
    pub progress_to_neutral_len: f32,
    pub follower_step_len_s: f32,
    pub swivel_rate_dps: f32,
    pub worst_landmark: String,
}

/// A finding of the relation validators.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelationFinding {
    pub id: String,
    /// `relation.<name>`.
    pub validator: String,
    pub severity: String,
    pub summary: String,
    pub relationship: String,
    pub phase: Option<String>,
    pub at_s: f32,
    pub value: f32,
    pub limit: f32,
    /// `<best posture>:<support states as P, R, F>:<origin>` (docs/relationship-observatory.md 1.3).
    pub start_class: String,
}

/// The stable id of a finding: `fnd-` and 16 hex digits of what makes it the same finding again
/// (validator, relationship, phase, subject, start-state class), not of its numbers.
pub fn finding_id(validator: &str, relationship: &str, phase: Option<&str>, subject: &str, start_class: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (validator, relationship, phase.unwrap_or(""), subject, start_class).hash(&mut h);
    format!("fnd-{:016x}", h.finish())
}

fn d3(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn quat_angle_deg(a: [f32; 4], b: [f32; 4]) -> f32 {
    let dot = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]).abs().min(1.0);
    (2.0 * dot.acos()).to_degrees()
}

/// Landmark positions relative to the `body` landmark (the root's own motion removed).
fn relative(o: &Observed, name: &str) -> Option<[f32; 3]> {
    let b = o.landmarks.get("body")?;
    let p = o.landmarks.get(name)?;
    Some([p[0] - b[0], p[1] - b[1], p[2] - b[2]])
}

fn mean_landmark_distance(a: &Observed, b: &Observed, l: f32) -> f32 {
    let (mut s, mut n) = (0.0f32, 0u32);
    for (k, pa) in &a.landmarks {
        if let Some(pb) = b.landmarks.get(k) {
            s += d3(*pa, *pb);
            n += 1;
        }
    }
    if n == 0 {
        0.0
    } else {
        s / n as f32 / l
    }
}

fn sign_state(s: &thrum_gen_perform::SupportObserved) -> &'static str {
    // The state names of the observation, as letters of the start-state class.
    match (s.state, s.resting) {
        (thrum_gen_perform::ContactPhase::Planted, false) => "P",
        (thrum_gen_perform::ContactPhase::Planted, true) => "R",
        _ => "F",
    }
}

/// Measure one switch. `frames[index]` is the first frame after it; `destination` and `neutral`
/// are the poses the progress measure compares against; `dt` is the frame step.
pub fn boundary(frames: &[Frame], index: usize, destination: &Observed, neutral: &Observed, l: f32, dt: f32) -> Option<Boundary> {
    if frames.len() < 3 || index == 0 || index >= frames.len() {
        return None;
    }
    let k = index;
    let (before2, before, after) = (&frames[k.saturating_sub(2).min(k - 1)], &frames[k - 1], &frames[k]);
    let next = frames.get(k + 1).unwrap_or(after);
    let mut out = Boundary { t: after.t, ..Boundary::default() };
    // Landmark position and velocity steps (the root's own motion included: a switch must not
    // move any landmark).
    for (name, pa) in &after.obs.landmarks {
        let (Some(pb), Some(p0)) = (before.obs.landmarks.get(name), before2.obs.landmarks.get(name)) else { continue };
        let step = d3(*pa, *pb) / l;
        let pn = next.obs.landmarks.get(name).copied().unwrap_or(*pa);
        let v_before = [(pb[0] - p0[0]) / dt, (pb[1] - p0[1]) / dt, (pb[2] - p0[2]) / dt];
        let v_after = [(pn[0] - pa[0]) / dt, (pn[1] - pa[1]) / dt, (pn[2] - pa[2]) / dt];
        let vs = d3(v_after, v_before) / l;
        // The step is judged against the motion that was already happening: the excess over the
        // previous step.
        let expected = d3(*pb, *p0) / l;
        let excess = (step - expected).max(0.0);
        if excess > out.position_step_len {
            out.position_step_len = excess;
            out.worst_landmark = name.clone();
        }
        out.velocity_step_len_s = out.velocity_step_len_s.max(vs);
    }
    for (a, b) in after.obs.bones.iter().zip(before.obs.bones.iter()) {
        out.rotation_step_deg = out.rotation_step_deg.max(quat_angle_deg(a.rotation, b.rotation));
    }
    // Contacts.
    for (sa, sb) in after.obs.supports.iter().zip(before.obs.supports.iter()) {
        if sign_state(sa) != sign_state(sb) {
            out.contact_changes.push(format!("{}: {} to {}", sa.effector, sign_state(sb), sign_state(sa)));
        }
        if sign_state(sa) != "F" && sign_state(sb) != "F" {
            let jump = d3(sa.contact, sb.contact) / l;
            if jump > out.contact_teleport_len {
                out.contact_teleport_len = jump;
                out.teleporting = Some(sa.effector.clone());
            }
        }
    }
    // Followers (tail and ears) relative to the body.
    for name in after.obs.landmarks.keys().filter(|n| n.contains("tail") || n.contains("ear")) {
        let (Some(a), Some(b), Some(b2)) = (relative(&after.obs, name), relative(&before.obs, name), relative(&before2.obs, name)) else {
            continue;
        };
        let (va, vb) = ([(a[0] - b[0]) / dt, (a[1] - b[1]) / dt, (a[2] - b[2]) / dt], [(b[0] - b2[0]) / dt, (b[1] - b2[1]) / dt, (b[2] - b2[2]) / dt]);
        out.follower_step_len_s = out.follower_step_len_s.max(d3(va, vb) / l);
    }
    // Jerk of the body channels over the window after the switch (third difference).
    let n_win = ((WINDOW_S / dt) as usize).max(4);
    let end = (k + n_win).min(frames.len().saturating_sub(1));
    let from = k.saturating_sub(3);
    for ch in frames[k].channels.keys().filter(|c| c.starts_with("body:move")) {
        let v: Vec<f32> = (from..=end).map(|i| frames[i].channels.get(ch).copied().unwrap_or(0.0)).collect();
        for w in v.windows(4) {
            let j = (w[3] - 3.0 * w[2] + 3.0 * w[1] - w[0]).abs() / dt.powi(3);
            out.body_jerk_len_s3 = out.body_jerk_len_s3.max(j);
        }
    }
    // Swivel rate.
    for ch in frames[k].channels.keys().filter(|c| c.ends_with(":swivel")) {
        for i in k.saturating_sub(1)..end {
            let (a, b) = (frames[i].channels.get(ch).copied().unwrap_or(0.0), frames[i + 1].channels.get(ch).copied().unwrap_or(0.0));
            out.swivel_rate_dps = out.swivel_rate_dps.max((b - a).abs() / dt);
        }
    }
    // Progress toward the destination and toward neutral over the window.
    let at = &frames[end];
    out.progress_to_destination_len = mean_landmark_distance(&after.obs, destination, l) - mean_landmark_distance(&at.obs, destination, l);
    out.progress_to_neutral_len = mean_landmark_distance(&after.obs, neutral, l) - mean_landmark_distance(&at.obs, neutral, l);
    Some(out)
}

/// The findings of a measured switch.
#[allow(clippy::too_many_arguments)]
pub fn judge(b: &Boundary, relationship: &str, phase: Option<&str>, start_class: &str, intended: bool, check_reset: bool) -> Vec<RelationFinding> {
    let mut out = Vec::new();
    let mut add = |validator: &str, summary: String, value: f32, limit: f32, subject: &str| {
        out.push(RelationFinding {
            id: finding_id(validator, relationship, phase, subject, start_class),
            validator: validator.into(),
            severity: if intended { "info".into() } else { "warning".into() },
            summary,
            relationship: relationship.into(),
            phase: phase.map(str::to_string),
            at_s: b.t,
            value,
            limit,
            start_class: start_class.into(),
        });
    };
    if b.position_step_len > MAX_POSITION_STEP_LEN {
        add(
            "relation.boundary_jump",
            format!("`{}` jumps {:.3} L beyond its motion across the switch", b.worst_landmark, b.position_step_len),
            b.position_step_len,
            MAX_POSITION_STEP_LEN,
            &b.worst_landmark,
        );
    }
    if b.velocity_step_len_s > MAX_VELOCITY_STEP_LEN_S {
        add(
            "relation.velocity_step",
            format!("a landmark's velocity steps by {:.2} L/s across the switch", b.velocity_step_len_s),
            b.velocity_step_len_s,
            MAX_VELOCITY_STEP_LEN_S,
            "velocity",
        );
    }
    if b.rotation_step_deg > MAX_ROTATION_STEP_DEG {
        add(
            "relation.rotation_step",
            format!("a bone turns {:.1} degrees across the switch", b.rotation_step_deg),
            b.rotation_step_deg,
            MAX_ROTATION_STEP_DEG,
            "rotation",
        );
    }
    if b.contact_teleport_len > MAX_CONTACT_STEP_LEN {
        let who = b.teleporting.clone().unwrap_or_default();
        add(
            "relation.contact_teleport",
            format!("planted contact {who} moves {:.3} L between two frames", b.contact_teleport_len),
            b.contact_teleport_len,
            MAX_CONTACT_STEP_LEN,
            &who,
        );
    }
    if b.body_jerk_len_s3 > MAX_BODY_JERK_LEN_S3 {
        add(
            "relation.jerk",
            format!("body channels reach a jerk of {:.0} L/s^3 in the window after the switch", b.body_jerk_len_s3),
            b.body_jerk_len_s3,
            MAX_BODY_JERK_LEN_S3,
            "body",
        );
    }
    if check_reset && b.progress_to_neutral_len > b.progress_to_destination_len + POSE_RESET_MARGIN_LEN {
        add(
            "relation.pose_reset",
            format!(
                "over the next {WINDOW_S} s the body moves {:.3} L toward neutral and {:.3} L toward the destination: the switch resets the pose",
                b.progress_to_neutral_len, b.progress_to_destination_len
            ),
            b.progress_to_neutral_len - b.progress_to_destination_len,
            POSE_RESET_MARGIN_LEN,
            "pose",
        );
    }
    if b.follower_step_len_s > MAX_VELOCITY_STEP_LEN_S * 2.0 {
        add(
            "relation.follower_reset",
            format!("the tail or ears change velocity by {:.2} L/s across the switch", b.follower_step_len_s),
            b.follower_step_len_s,
            MAX_VELOCITY_STEP_LEN_S * 2.0,
            "followers",
        );
    }
    out
}

/// IK stability over a whole sequence: the largest joint step between two frames and when, and
/// the largest swivel rate.
pub fn ik_stability(frames: &[Frame]) -> (f32, f32, f32) {
    let (mut worst, mut at, mut swivel) = (0.0f32, 0.0f32, 0.0f32);
    for w in frames.windows(2) {
        let dt = (w[1].t - w[0].t).max(1e-6);
        for (a, b) in w[0].obs.bones.iter().zip(w[1].obs.bones.iter()) {
            let d = quat_angle_deg(a.rotation, b.rotation);
            if d > worst {
                worst = d;
                at = w[1].t;
            }
        }
        for (ch, va) in &w[0].channels {
            if ch.ends_with(":swivel") {
                if let Some(vb) = w[1].channels.get(ch) {
                    swivel = swivel.max((vb - va).abs() / dt);
                }
            }
        }
    }
    (worst, at, swivel)
}

/// The findings of the IK stability of a sequence.
pub fn judge_ik(frames: &[Frame], relationship: &str, start_class: &str) -> Vec<RelationFinding> {
    let (worst, at, _) = ik_stability(frames);
    if worst > MAX_JOINT_STEP_DEG {
        vec![RelationFinding {
            id: finding_id("relation.ik_unstable", relationship, None, "joints", start_class),
            validator: "relation.ik_unstable".into(),
            severity: "warning".into(),
            summary: format!("a bone turns {worst:.1} degrees between two frames at {at:.2} s"),
            relationship: relationship.into(),
            phase: None,
            at_s: at,
            value: worst,
            limit: MAX_JOINT_STEP_DEG,
            start_class: start_class.into(),
        }]
    } else {
        Vec::new()
    }
}

/// The start-state class of an observation: `<posture>:<P/R/F per support>:<origin>`.
pub fn start_class(posture: &str, obs: &Observed, origin: &str) -> String {
    format!("{posture}:{}:{origin}", obs.supports.iter().map(sign_state).collect::<String>())
}
