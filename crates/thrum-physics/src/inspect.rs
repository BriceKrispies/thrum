//! Generation checks run on a physical body (docs/physics.md, section 4).
//!
//! * **Strength**: with the servos holding the rest pose on flat ground, each supporting leg
//!   joint's static need (the gravity feed-forward that holds its subtree, read one second after
//!   release) against its peak torque `tau_max`.
//! * **Settle**: the body is released a centimetre above flat ground with the servos holding the
//!   rest pose and balance on, and simulated for three seconds. Does it stay up or tip, how far
//!   does it sag, does it come to rest, which segments touch the ground, and how far is each spine
//!   segment above it.
//!
//! Both come from one run of the body. Each check reports plain numbers; [`PhysicsReport::diagnostics`]
//! turns them into the codes `physics.strength` and `physics.settle`.
use crate::body::PhysicalBody;
use crate::control::Controller;
use crate::desc::PhysicalBodyDesc;
use serde::Serialize;
use std::collections::BTreeSet;
use thrum_core::math::Xf;
use thrum_core::skeleton::{ChainKind, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::Vec3;
use thrum_gen_core::Diagnostic;

/// Height above the ground at release (m).
pub const RELEASE_HEIGHT: f32 = 0.01;
/// Simulated time of the settle run (s).
pub const SETTLE_SECONDS: f32 = 3.0;
/// Simulation ticks per second (`thrum_core::TICKS_PER_SECOND`).
const TICKS_PER_SECOND: f32 = 60.0;
/// The static need is read just after landing, over these ticks (inclusive): the body is in its
/// rest pose and on its feet, before any balance dynamics change the posture. Reading it later
/// would measure whatever the body has turned into (a crouch, a fall to one side).
const STRENGTH_WINDOW: (usize, usize) = (4, 12);
/// Trunk tilt beyond which the body counts as tipped (deg).
pub const TIP_DEG: f32 = 45.0;
/// Speed under which the body counts as at rest (m/s), for the centre of mass and every segment.
pub const REST_SPEED: f32 = 0.05;
/// A segment whose contact depth is at most this touches the ground (m).
const TOUCH_DEPTH: f32 = 0.005;

/// The static need of one supporting leg joint against its peak torque.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct JointStrength {
    pub name: String,
    /// Peak torque of the joint's muscles (N m).
    pub tau_max: f32,
    /// Torque the gravity feed-forward needs to hold the joint's subtree (N m).
    pub need: f32,
}

impl JointStrength {
    /// Need as a fraction of the peak torque (1 is the limit).
    pub fn fraction(&self) -> f32 {
        self.need / self.tau_max.max(1e-9)
    }
}

/// Strength of the supporting leg joints standing at rest. Empty for a legless body.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct StrengthReport {
    pub joints: Vec<JointStrength>,
}

/// The settle run.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SettleReport {
    /// Simulated time (s).
    pub seconds: f32,
    /// Largest trunk tilt during the run (deg).
    pub max_tilt_deg: f32,
    /// Trunk tilt at the end (deg).
    pub end_tilt_deg: f32,
    /// True when the trunk tilted beyond [`TIP_DEG`] or the state stopped being finite.
    pub tipped: bool,
    /// Centre-of-mass height above the lowest point at the end, over the rest pose's height.
    pub sag_ratio: f32,
    /// Largest segment speed at the end (m/s).
    pub end_speed: f32,
    /// True when the centre of mass and every segment are slower than [`REST_SPEED`] at the end.
    pub at_rest: bool,
    /// Names of the segments in ground contact at the end, in bone order.
    pub touching: Vec<String>,
    /// Every spine, neck and tail segment with the height of its lowest point above the ground
    /// at the end (m, negative when it sinks in).
    pub spine: Vec<(String, f32)>,
}

impl SettleReport {
    /// The highest spine, neck or tail point above the ground at the end (m), if there is one.
    pub fn max_spine_clearance(&self) -> Option<f32> {
        self.spine.iter().map(|(_, h)| *h).reduce(f32::max)
    }
}

/// Both checks of one body.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PhysicsReport {
    pub strength: StrengthReport,
    pub settle: SettleReport,
}

/// Run the strength check and the settle run on `desc`, with the rest pose of `skeleton`.
pub fn inspect(desc: &PhysicalBodyDesc, skeleton: &Skeleton) -> Result<PhysicsReport, String> {
    let mut ctl = Controller::new(desc, skeleton);
    ctl.set_balance(true);
    let pose = skeleton.rest_pose();
    let root = Xf::from_t(Vec3::new(0.0, RELEASE_HEIGHT - desc.lowest_point_y(), 0.0));
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, root);
    body.set_servos(true);
    let legs: Vec<usize> = (0..desc.joints.len()).filter(|ji| ctl.leg_of_segment(desc.joints[*ji].child).is_some()).collect();
    let spine = spine_segments(desc, skeleton);
    let ticks = (SETTLE_SECONDS * TICKS_PER_SECOND).round() as usize;

    let mut strength = StrengthReport::default();
    let mut max_tilt = 0.0f32;
    let mut finite = true;
    let mut ran = 0usize;
    for tick in 0..ticks {
        ctl.step(&mut body, &pose)?;
        ran = tick + 1;
        if !body.is_finite() {
            finite = false;
            break;
        }
        max_tilt = max_tilt.max(tilt_deg(&body));
        if ran >= STRENGTH_WINDOW.0 && ran <= STRENGTH_WINDOW.1 {
            if strength.joints.is_empty() {
                strength.joints =
                    legs.iter().map(|&ji| JointStrength { name: desc.joints[ji].name.clone(), tau_max: desc.joints[ji].muscle.tau_max, need: 0.0 }).collect();
            }
            let n = (STRENGTH_WINDOW.1 - STRENGTH_WINDOW.0 + 1) as f32;
            for (j, &ji) in strength.joints.iter_mut().zip(&legs) {
                j.need += body.static_holding_torque(ji).length() / n;
            }
        }
    }

    let rest_h = rest_height(desc).max(1e-6);
    let lowest = (0..desc.segments.len()).map(|s| segment_lowest(&body, desc, s)).fold(f32::INFINITY, f32::min);
    let com = body.center_of_mass();
    let end_speed = body.max_segment_speed();
    let com_speed = body.center_of_mass_velocity().length();
    let touching: BTreeSet<usize> = body.contacts().iter().filter(|c| c.other.is_none() && c.depth <= TOUCH_DEPTH).map(|c| c.segment).collect();
    let settle = SettleReport {
        seconds: ran as f32 / TICKS_PER_SECOND,
        max_tilt_deg: max_tilt,
        end_tilt_deg: tilt_deg(&body),
        tipped: !finite || max_tilt > TIP_DEG,
        sag_ratio: (com.y - lowest) / rest_h,
        end_speed,
        at_rest: finite && end_speed.max(com_speed) <= REST_SPEED,
        touching: touching.iter().map(|s| desc.segments[*s].name.clone()).collect(),
        spine: spine.iter().map(|&s| (desc.segments[s].name.clone(), segment_lowest(&body, desc, s))).collect(),
    };
    Ok(PhysicsReport { strength, settle })
}

impl PhysicsReport {
    /// The `physics.strength` and `physics.settle` diagnostics, with their numbers in the message.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        vec![self.strength_diagnostic(), self.settle_diagnostic()]
    }

    fn strength_diagnostic(&self) -> Diagnostic {
        let joints = &self.strength.joints;
        if joints.is_empty() {
            return Diagnostic::info("physics.strength", "no supporting legs: the strength check does not apply to a legless body");
        }
        let over: Vec<&JointStrength> = joints.iter().filter(|j| j.fraction() > 1.0).collect();
        if !over.is_empty() {
            let text = over
                .iter()
                .map(|j| format!("`{}` needs {:.0}% of its peak torque ({:.3} of {:.3} N m)", j.name, 100.0 * j.fraction(), j.need, j.tau_max))
                .collect::<Vec<_>>()
                .join("; ");
            let mut d =
                Diagnostic::warning("physics.strength", format!("{} supporting leg joint(s) cannot hold their share of the weight: {text}", over.len()));
            for j in &over {
                d = d.subject(j.name.clone());
            }
            return d;
        }
        let worst = joints.iter().max_by(|a, b| a.fraction().total_cmp(&b.fraction())).expect("joints is not empty");
        Diagnostic::info(
            "physics.strength",
            format!(
                "every supporting leg joint holds its share standing; the worst is `{}` at {:.0}% of its peak torque ({:.3} of {:.3} N m)",
                worst.name,
                100.0 * worst.fraction(),
                worst.need,
                worst.tau_max
            ),
        )
    }

    fn settle_diagnostic(&self) -> Diagnostic {
        let s = &self.settle;
        let verdict = if s.tipped { "tips over" } else { "stays up" };
        let rest = if s.at_rest { "at rest".to_string() } else { format!("still moving at {:.3} m/s", s.end_speed) };
        let mut msg = format!(
            "{verdict} in {:.0} s: trunk tilt max {:.1} deg (end {:.1}, tipped beyond {TIP_DEG:.0}), COM height ratio {:.3}, {rest}",
            s.seconds, s.max_tilt_deg, s.end_tilt_deg, s.sag_ratio
        );
        if !s.touching.is_empty() {
            msg.push_str(&format!("; touching the ground: {}", s.touching.join(", ")));
        }
        if !s.spine.is_empty() {
            let heights: Vec<String> = s.spine.iter().map(|(n, h)| format!("{n} {:.1}", 1000.0 * h)).collect();
            msg.push_str(&format!("; spine above the ground (mm): {}", heights.join(", ")));
        }
        if s.tipped || !s.at_rest {
            Diagnostic::warning("physics.settle", msg)
        } else {
            Diagnostic::info("physics.settle", msg)
        }
    }
}

/// Segments of the spine, neck and tail chains, in segment order.
fn spine_segments(desc: &PhysicalBodyDesc, skeleton: &Skeleton) -> Vec<usize> {
    let mut segs = BTreeSet::new();
    for chain in skeleton.chains.iter().filter(|c| matches!(c.kind, ChainKind::Spine | ChainKind::Neck | ChainKind::Tail)) {
        for b in &chain.bones {
            if let Some(s) = desc.bone_segment.get(*b as usize) {
                segs.insert(*s);
            }
        }
    }
    segs.into_iter().collect()
}

/// Height of the lowest collider point of a segment in the world (m).
fn segment_lowest(body: &PhysicalBody, desc: &PhysicalBodyDesc, seg: usize) -> f32 {
    let xf = body.segment_world(seg);
    desc.segments[seg].hull.iter().map(|p| xf.point(*p).y).fold(f32::INFINITY, f32::min)
}

/// Centre-of-mass height of the rest pose above its lowest point (m).
fn rest_height(desc: &PhysicalBodyDesc) -> f32 {
    let m = desc.total_mass().max(1e-9);
    let y: f32 = desc.segments.iter().map(|s| s.mass * s.rest.point(s.com).y).sum::<f32>() / m;
    y - desc.lowest_point_y()
}

fn tilt_deg(body: &PhysicalBody) -> f32 {
    let up = body.root_transform().r * Vec3::Y;
    up.dot(Vec3::Y).clamp(-1.0, 1.0).acos().to_degrees()
}
