//! The shared swing arc (docs/locomotion.md section 5) and the effector tracks that carry a
//! foot through its stances and swings. Locomotion, steps and leaps all use these.

use crate::root::blocked_at;
use crate::types::{linear_track, world_to_root, Footfall, RootSample};
use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use thrum_gen_motion::{Ease, Scene, Track};
use thrum_gen_rig::Articulation;

/// Share of the stance at which the heel starts to roll up, and the roll at toe-off (radians),
/// as in the existing controller.
pub const TOE_START: f32 = 0.72;
pub const TOE_AMP: f32 = 0.32;
/// Amplitude of the toe pitch in a swing, radians.
pub const SWING_PITCH: f32 = 0.45;
/// Margin added to the clearance of a swing, in `L`.
pub const CLEARANCE_MARGIN: f32 = 0.03;
/// Share of a swing over which the sole alignment blends out (start) and in (end).
pub const SOLE_BLEND: f32 = 0.2;
/// The fastest the heel roll and the swing's toe pitch may turn the foot, rad/s. Both are shaped
/// as fractions of a stance or swing, so a short one would otherwise turn the foot without
/// bound (the first stance of a plan from a stand lasts only a tenth of a cycle).
pub const FOOT_RATE_MAX: f32 = 8.0;

/// The heel roll reached at the lift-off of a stance `[td, lo]`: `toe.heel`, reduced so the roll
/// over the last `1 - TOE_START` of the stance stays within [`FOOT_RATE_MAX`] (the smoothstep's
/// steepest slope is 1.5 over its window).
pub(crate) fn heel_amplitude(heel: f32, td: f32, lo: f32) -> f32 {
    if !lo.is_finite() || lo <= td {
        return 0.0;
    }
    let window = (1.0 - TOE_START) * (lo - td);
    heel.min(FOOT_RATE_MAX * window / 1.5)
}

/// One end of a swing: a point (a foothold, or a foot in the air), its ground normal and time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwingEnd {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub time: f32,
}

impl SwingEnd {
    /// The lift-off end of a footfall.
    pub fn lift_off(f: &Footfall) -> SwingEnd {
        SwingEnd { position: f.position, normal: f.normal, time: f.lift_off }
    }
    /// The touch-down end of a footfall.
    pub fn touch_down(f: &Footfall) -> SwingEnd {
        SwingEnd { position: f.position, normal: f.normal, time: f.touch_down }
    }
}

/// A swing between two points: horizontal progress shaped by `ease`, height
/// `lerp(a.y, b.y, q) + (lift + c) sin^2(pi q)` with the clearance `c` over the ground under the
/// chord.
#[derive(Clone, Debug, PartialEq)]
pub struct SwingArc {
    pub from: SwingEnd,
    pub to: SwingEnd,
    /// Swing height, metres.
    pub lift: f32,
    /// Clearance over the ground under the chord, margin included, metres.
    pub clearance: f32,
    pub ease: Ease,
    /// A non-walkable surface the chord crosses.
    pub blocked: Option<String>,
}

/// The swing arc of a foot from `from`'s lift-off to `to`'s touch-down. `lift` is in metres;
/// `l` is the reference length.
pub fn swing_arc(from: &Footfall, to: &Footfall, lift: f32, ease: &Ease, scene: &Scene, l: f32) -> SwingArc {
    swing_between(SwingEnd::lift_off(from), SwingEnd::touch_down(to), lift, ease, scene, l)
}

/// The swing arc between two arbitrary ends.
pub fn swing_between(from: SwingEnd, to: SwingEnd, lift: f32, ease: &Ease, scene: &Scene, l: f32) -> SwingArc {
    let (a, b) = (from.position, to.position);
    let mut above = 0.0f32;
    for k in 1..=8 {
        let q = k as f32 / 9.0;
        let x = a[0] + (b[0] - a[0]) * q;
        let z = a[2] + (b[2] - a[2]) * q;
        let chord = a[1] + (b[1] - a[1]) * q;
        above = above.max(scene.height(x, z) - chord);
    }
    let blocked = (0..=16).find_map(|k| {
        let q = k as f32 / 16.0;
        blocked_at(scene, a[0] + (b[0] - a[0]) * q, a[2] + (b[2] - a[2]) * q).map(str::to_string)
    });
    SwingArc { from, to, lift: lift.max(0.0), clearance: above.max(0.0) + CLEARANCE_MARGIN * l, ease: ease.clone(), blocked }
}

impl SwingArc {
    /// Progress `q` in `0..1` at time `t`.
    pub fn progress(&self, t: f32) -> f32 {
        let span = self.to.time - self.from.time;
        if span <= 0.0 {
            return if t < self.from.time { 0.0 } else { 1.0 };
        }
        ((t - self.from.time) / span).clamp(0.0, 1.0)
    }

    /// The foot's position at time `t`.
    pub fn position(&self, t: f32) -> [f32; 3] {
        let q = self.progress(t);
        let p = self.ease.apply(q);
        let (a, b) = (self.from.position, self.to.position);
        let s = (PI * q).sin();
        [a[0] + (b[0] - a[0]) * p, a[1] + (b[1] - a[1]) * q + (self.lift + self.clearance) * s * s, a[2] + (b[2] - a[2]) * p]
    }

    /// Toe pitch of the swing (radians, toe down positive): down after lift-off, up before
    /// touch-down.
    pub fn toe_pitch(&self, t: f32) -> f32 {
        let q = self.progress(t);
        let s = (PI * q).sin();
        SWING_PITCH * (TAU * q).sin() * s * s
    }
}

/// A swing interrupted in flight and continued from where the foot is, with the velocity it has
/// there, to a new landing: a cubic Hermite in time from `(p0, v0)` at `t0` to `(p1, 0)` at `t1`,
/// plus a lift `bump * sin^2(pi u)` (zero value and slope at both ends) that keeps it above the
/// ground. Position and velocity are continuous with the interrupted swing at `t0`.
#[derive(Clone, Debug, PartialEq)]
pub struct ResumedSwing {
    pub p0: [f32; 3],
    pub v0: [f32; 3],
    pub p1: [f32; 3],
    pub t0: f32,
    pub t1: f32,
    pub bump: f32,
}

/// Height kept over the ground under a resumed swing, in `L`.
pub const RESUME_MARGIN: f32 = 0.01;

impl ResumedSwing {
    /// Continue `interrupted` (an arc whose `from.time .. to.time` is its whole swing) from its
    /// time `at`, starting at `t0` and landing on `landing` at `t1`.
    pub fn new(interrupted: &SwingArc, at: f32, t0: f32, landing: [f32; 3], t1: f32, scene: &Scene, l: f32) -> ResumedSwing {
        let span = (interrupted.to.time - interrupted.from.time).max(1e-6);
        let e = (1e-3 * span).max(1e-5);
        let ta = (at - e).max(interrupted.from.time);
        let tb = (at + e).min(interrupted.to.time);
        let (pa, pb) = (interrupted.position(ta), interrupted.position(tb));
        let v0 = if tb > ta { [0, 1, 2].map(|k| (pb[k] - pa[k]) / (tb - ta)) } else { [0.0; 3] };
        let mut s = ResumedSwing { p0: interrupted.position(at), v0, p1: landing, t0, t1: t1.max(t0 + 1e-4), bump: 0.0 };
        let mut bump = 0.0f32;
        for k in 1..16 {
            let u = k as f32 / 16.0;
            let sin2 = (PI * u).sin().powi(2);
            if sin2 < 0.1 {
                continue;
            }
            let p = s.position(s.t0 + u * (s.t1 - s.t0));
            let need = scene.height(p[0], p[2]) + RESUME_MARGIN * l - p[1];
            bump = bump.max(need / sin2);
        }
        s.bump = bump.max(0.0);
        s
    }

    /// Progress `0..1` at `t`.
    pub fn progress(&self, t: f32) -> f32 {
        ((t - self.t0) / (self.t1 - self.t0)).clamp(0.0, 1.0)
    }

    pub fn position(&self, t: f32) -> [f32; 3] {
        let u = self.progress(t);
        let span = self.t1 - self.t0;
        let (u2, u3) = (u * u, u * u * u);
        let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
        let h10 = u3 - 2.0 * u2 + u;
        let h01 = -2.0 * u3 + 3.0 * u2;
        let mut p = [0, 1, 2].map(|k| h00 * self.p0[k] + h10 * span * self.v0[k] + h01 * self.p1[k]);
        p[1] += self.bump * (PI * u).sin().powi(2);
        p
    }

    pub fn velocity(&self, t: f32) -> [f32; 3] {
        let u = self.progress(t);
        let span = self.t1 - self.t0;
        let u2 = u * u;
        let d00 = 6.0 * u2 - 6.0 * u;
        let d10 = 3.0 * u2 - 4.0 * u + 1.0;
        let d01 = -6.0 * u2 + 6.0 * u;
        let mut v = [0, 1, 2].map(|k| (d00 * self.p0[k] + d01 * self.p1[k]) / span + d10 * self.v0[k]);
        v[1] += self.bump * PI * (TAU * u).sin() / span;
        v
    }
}

/// The ground pitch and roll (degrees) of a normal seen in a root frame with `heading`: pitch toe
/// down positive where the ground falls ahead, roll positive where it falls to the right.
pub(crate) fn sole_angles(normal: [f32; 3], heading: f32) -> (f32, f32) {
    let r = world_to_root(0.0, 0.0, heading, normal[0], normal[2]);
    let ny = normal[1].max(1e-6);
    (r[1].atan2(ny).to_degrees(), r[0].atan2(ny).to_degrees())
}

/// A piece of a foot's trajectory.
#[derive(Clone, Debug)]
pub(crate) enum Piece {
    /// Planted at `position` over `[td, lo]` (`lo` infinite for a final stance); `heel` rolls the
    /// heel up toward lift-off.
    Stance {
        td: f32,
        lo: f32,
        position: [f32; 3],
        normal: [f32; 3],
        heel: bool,
    },
    Swing {
        arc: SwingArc,
        pitch: bool,
    },
    /// Held in the air at a world point over `[t0, t1]`, without contact.
    Air {
        t0: f32,
        t1: f32,
        position: [f32; 3],
    },
    /// A swing interrupted in flight and continued to a new landing (C1 at its start).
    Resumed {
        swing: ResumedSwing,
        normal: [f32; 3],
    },
    /// Dragged along the ground from `from` to `to` over `[t0, t1]`, eased by `ease`: a contact
    /// that moves.
    /// `heights` holds the ground height at 64 even fractions of the way, sampled when the piece
    /// is made.
    Drag {
        t0: f32,
        t1: f32,
        from: [f32; 3],
        to: [f32; 3],
        ease: Ease,
        heights: Vec<f32>,
    },
    /// Carried with the root at a root-frame offset (metres) from the rest position over
    /// `[t0, t1]`, folded by `(depth, share, direction, from, to)`: `depth` metres along
    /// `direction`, ramped by `smooth` over the first and last `share` of `[from, to]`.
    Carried {
        t0: f32,
        t1: f32,
        offset: [f32; 3],
        fold: Option<(f32, f32, [f32; 3], f32, f32)>,
    },
}

/// What a foot's channels read at one time, in world space and degrees.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FootSample {
    /// World position, or `None` when the foot is carried in the root frame.
    pub world: Option<[f32; 3]>,
    /// Root-frame offset from rest, metres, when carried.
    pub carried: [f32; 3],
    pub pitch: f32,
    pub roll: f32,
    pub roll_toe: f32,
}

/// Amplitudes of the foot's pitch motions (`gait.toe` scales both).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ToeShape {
    pub heel: f32,
    pub swing: f32,
}

fn foot_sample(pieces: &[Piece], t: f32, heading: f32, toe: ToeShape) -> FootSample {
    let idx = pieces
        .iter()
        .position(|p| match p {
            Piece::Stance { td, lo, .. } => t >= *td && t <= *lo,
            Piece::Swing { arc, .. } => t >= arc.from.time && t <= arc.to.time,
            Piece::Carried { t0, t1, .. } | Piece::Air { t0, t1, .. } | Piece::Drag { t0, t1, .. } => t >= *t0 && t <= *t1,
            Piece::Resumed { swing, .. } => t >= swing.t0 && t <= swing.t1,
        })
        .or_else(|| {
            // Before the first piece take the first; between or after, the last that began.
            let before = pieces.iter().rposition(|p| match p {
                Piece::Stance { td, .. } => *td <= t,
                Piece::Swing { arc, .. } => arc.from.time <= t,
                Piece::Carried { t0, .. } | Piece::Air { t0, .. } | Piece::Drag { t0, .. } => *t0 <= t,
                Piece::Resumed { swing, .. } => swing.t0 <= t,
            });
            before.or(if pieces.is_empty() { None } else { Some(0) })
        });
    let Some(i) = idx else {
        return FootSample::default();
    };
    match &pieces[i] {
        Piece::Stance { td, lo, position, normal, heel } => {
            let (pa, ra) = sole_angles(*normal, heading);
            let mut roll_toe = 0.0;
            if *heel && lo.is_finite() && lo > td {
                let s = ((t - td) / (lo - td)).clamp(0.0, 1.0);
                let r = ((s - TOE_START) / (1.0 - TOE_START)).clamp(0.0, 1.0);
                roll_toe = heel_amplitude(toe.heel, *td, *lo) * r * r * (3.0 - 2.0 * r);
            }
            FootSample { world: Some(*position), carried: [0.0; 3], pitch: pa, roll: ra, roll_toe: roll_toe.to_degrees() }
        }
        Piece::Swing { arc, pitch } => {
            let q = arc.progress(t);
            let (pa0, ra0) = sole_angles(arc.from.normal, heading);
            let (pa1, ra1) = sole_angles(arc.to.normal, heading);
            let w0 = (1.0 - q / SOLE_BLEND).clamp(0.0, 1.0);
            let w1 = ((q - (1.0 - SOLE_BLEND)) / SOLE_BLEND).clamp(0.0, 1.0);
            // The heel roll fades from what the previous stance reached, over 0.3 of the swing but
            // no faster than the foot rate allows.
            let span = (arc.to.time - arc.from.time).max(1e-6);
            let start_roll = match i.checked_sub(1).map(|j| &pieces[j]) {
                Some(Piece::Stance { td, lo, heel: true, .. }) => heel_amplitude(toe.heel, *td, *lo),
                _ => 0.0,
            };
            let fade = span.min((0.3 * span).max(PI * start_roll / (2.0 * FOOT_RATE_MAX)));
            let u = (t - arc.from.time) / fade.max(1e-6);
            let hold = if u < 1.0 { 0.5 + 0.5 * (PI * u.max(0.0)).cos() } else { 0.0 };
            // The toe pitch's steepest slope is 2 pi times its amplitude per swing.
            let pitch_amp = toe.swing.min(FOOT_RATE_MAX * span / std::f32::consts::TAU);
            let swing_pitch = if *pitch { pitch_amp * arc.toe_pitch(t) / SWING_PITCH } else { 0.0 };
            FootSample {
                world: Some(arc.position(t)),
                carried: [0.0; 3],
                pitch: swing_pitch.to_degrees() + w0 * pa0 + w1 * pa1,
                roll: w0 * ra0 + w1 * ra1,
                roll_toe: if *pitch { (start_roll * hold).to_degrees() } else { 0.0 },
            }
        }
        Piece::Air { position, .. } => FootSample { world: Some(*position), ..Default::default() },
        Piece::Resumed { swing, normal } => {
            let u = swing.progress(t);
            let (pa, ra) = sole_angles(*normal, heading);
            let w1 = ((u - (1.0 - SOLE_BLEND)) / SOLE_BLEND).clamp(0.0, 1.0);
            FootSample { world: Some(swing.position(t)), carried: [0.0; 3], pitch: w1 * pa, roll: w1 * ra, roll_toe: 0.0 }
        }
        Piece::Drag { t0, t1, from, to, ease, heights } => {
            let u = if t1 > t0 { ((t - t0) / (t1 - t0)).clamp(0.0, 1.0) } else { 1.0 };
            let p = ease.apply(u).clamp(0.0, 1.0);
            let x = from[0] + (to[0] - from[0]) * p;
            let z = from[2] + (to[2] - from[2]) * p;
            let y = if heights.len() >= 2 {
                let f = p * (heights.len() - 1) as f32;
                let k = (f.floor() as usize).min(heights.len() - 2);
                heights[k] + (heights[k + 1] - heights[k]) * (f - k as f32)
            } else {
                from[1] + (to[1] - from[1]) * p
            };
            FootSample { world: Some([x, y, z]), ..Default::default() }
        }
        Piece::Carried { offset, fold, .. } => {
            let mut o = *offset;
            if let Some((depth, share, dir, from, to)) = fold {
                let span = (to - from).max(1e-6);
                let u = ((t - from) / span).clamp(0.0, 1.0);
                let ramp_in = crate::types::smooth(u / share.max(1e-6));
                let ramp_out = crate::types::smooth((1.0 - u) / share.max(1e-6));
                let k = depth * ramp_in.min(ramp_out);
                o = [o[0] + dir[0] * k, o[1] + dir[1] * k, o[2] + dir[2] * k];
            }
            FootSample { world: None, carried: o, pitch: 0.0, roll: 0.0, roll_toe: 0.0 }
        }
    }
}

/// The effector tracks (`pos.x`, `pos.y`, `pos.z` in len from the rest position in the root
/// frame; `pitch`, `roll`, `roll.toe` in degrees) of `support` following `pieces`, keyed at every
/// root sample.
pub(crate) fn effector_tracks(
    art: &Articulation,
    support: &str,
    pieces: &[Piece],
    root: &[RootSample],
    toe: ToeShape,
    ground: Option<&thrum_gen_motion::Scene>,
) -> BTreeMap<String, Track> {
    let mut out = BTreeMap::new();
    let Some(sup) = art.support(support) else {
        return out;
    };
    let l = art.reference_length.max(1e-6);
    let times: Vec<f32> = root.iter().map(|r| r.t).collect();
    let mut cols: [Vec<f32>; 6] = Default::default();
    for r in root {
        let s = foot_sample(pieces, r.t, r.heading, toe);
        let mut local = match s.world {
            Some(p) => {
                let xz = world_to_root(r.position[0], r.position[2], r.heading, p[0], p[2]);
                [xz[0] - sup.rest[0], p[1] - r.position[1] - sup.rest[1], xz[1] - sup.rest[2]]
            }
            None => s.carried,
        };
        // A foot in the air never goes below the ground.
        if let Some(scene) = ground {
            let w = crate::types::root_to_world(r.position[0], r.position[2], r.heading, sup.rest[0] + local[0], sup.rest[2] + local[2]);
            let y = r.position[1] + sup.rest[1] + local[1];
            let h = scene.height(w[0], w[1]);
            if y < h {
                local[1] += h - y;
            }
        }
        cols[0].push(local[0] / l);
        cols[1].push(local[1] / l);
        cols[2].push(local[2] / l);
        cols[3].push(s.pitch);
        cols[4].push(s.roll);
        cols[5].push(s.roll_toe);
    }
    for (name, vals) in ["pos.x", "pos.y", "pos.z", "pitch", "roll", "roll.toe"].iter().zip(cols.iter()) {
        out.insert(format!("{support}:{name}"), linear_track(&times, vals));
    }
    out
}
