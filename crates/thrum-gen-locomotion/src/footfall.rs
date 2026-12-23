//! Footfalls on the ground (docs/locomotion.md section 5): nominal places under the reference
//! body at mid-stance, ground projection, exits from non-walkable surfaces, the ring search on
//! steep ground, the terrain-follow height `H(t)` and the reach check.

use crate::root::{blocked_at, exit_shape};
use crate::types::{root_to_world, PlanIssue, SAMPLE_DT};
use glam::Vec3;
use thrum_gen_motion::Scene;

/// Steepest ground a foothold may stand on, degrees.
pub const STEEP_DEG: f32 = 40.0;
/// Radius of the ring searched around a steep place, in `L`.
pub const RING_LEN: f32 = 0.15;
/// Share of `reach_max` a planted support may use.
pub const REACH_USE: f32 = 0.97;
/// The attachment-to-rest-contact distance of a support over its `reach_max`, at bind.
pub(crate) fn rest_ratio(s: &thrum_gen_rig::Support) -> f32 {
    let d = Vec3::from_array(s.rest).distance(Vec3::from_array(s.attach));
    if s.reach_max > 1e-9 {
        d / s.reach_max
    } else {
        f32::INFINITY
    }
}

/// The reach bound of a support: [`REACH_USE`], or `rest_ratio + 0.01` (at most 1) when the rest
/// pose already needs more.
pub(crate) fn reach_use(ratio: f32) -> f32 {
    if ratio > REACH_USE {
        (ratio + 0.01).clamp(REACH_USE, 1.0)
    } else {
        REACH_USE
    }
}

/// Per support, the attachment-to-rest-contact distance divided by `reach_max` at bind. A value
/// above 0.97 means the leg is nearly straight at rest; the planner then uses
/// `max(0.97, ratio + 0.01)` (at most 1) as that support's reach bound and reports
/// `plan.rest_extended`.
pub fn rest_reach_report(art: &thrum_gen_rig::Articulation, rig: &thrum_gen_core::RigData) -> Vec<(String, f32)> {
    let _ = rig;
    art.supports.iter().map(|s| (s.effector.clone(), rest_ratio(s))).collect()
}

/// Half-width of the Hann window that smooths `H`, seconds (the window is 0.3 s wide).
pub const H_WINDOW_HALF: f32 = 0.15;
/// Contact weight ramps over this much of each end of a stance, seconds.
pub const CONTACT_RAMP: f32 = 0.05;

/// A foothold after projection and adjustment.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placed {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub adjusted: Option<String>,
    pub steep_failed: bool,
}

fn steep(scene: &Scene, x: f32, z: f32) -> bool {
    scene.normal(x, z)[1] < STEEP_DEG.to_radians().cos()
}

/// Project `(x, z)` to the ground, move it out of non-walkable surfaces along the shortest exit,
/// and off steep ground by the ring search (section 5, steps 2 and 3).
pub(crate) fn place(scene: &Scene, xz: [f32; 2], l: f32) -> Placed {
    let mut p = xz;
    let mut adjusted: Option<String> = None;
    let margin = 0.02 * l;
    for _ in 0..8 {
        let Some(surface) = scene.surfaces.iter().filter(|s| !s.walkable).find(|s| s.shape.top_at(p[0], p[1]).is_some()) else {
            break;
        };
        p = exit_shape(&surface.shape, p[0], p[1], margin);
        adjusted = Some(format!("surface:{}", surface.id));
    }
    let mut steep_failed = false;
    if blocked_at(scene, p[0], p[1]).is_some() || steep(scene, p[0], p[1]) {
        let reason = if blocked_at(scene, p[0], p[1]).is_some() { "surface" } else { "steep" };
        let r = RING_LEN * l;
        let found = (0..8).find_map(|k| {
            let a = (k as f32) * std::f32::consts::FRAC_PI_4;
            let q = [p[0] + r * a.sin(), p[1] + r * a.cos()];
            (!steep(scene, q[0], q[1]) && blocked_at(scene, q[0], q[1]).is_none()).then_some(q)
        });
        match found {
            Some(q) => {
                p = q;
                adjusted = Some(match adjusted {
                    Some(prev) if reason == "surface" => prev,
                    _ => "steep".to_string(),
                });
            }
            None => steep_failed = true,
        }
    }
    Placed { position: [p[0], scene.height(p[0], p[1]), p[1]], normal: scene.normal(p[0], p[1]), adjusted, steep_failed }
}

/// One stance with its foothold, as the later stages see it.
#[derive(Clone, Debug)]
pub(crate) struct Hold {
    pub support: usize,
    pub index: u32,
    pub td: f32,
    /// Infinite for a final stance.
    pub lo: f32,
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub pinned: bool,
    pub adjusted: Option<String>,
    /// The stance began before the plan (the initial stance of a planted support).
    pub initial: bool,
    pub pinned_time: bool,
    /// A pin holds the stance; its lift-off is not moved.
    pub held: bool,
    /// The contact bears weight (false for a resting start).
    pub bearing: bool,
}

impl Hold {
    /// Contact weight at `t`: ramps over the first and last [`CONTACT_RAMP`] of the stance; the
    /// initial and final stances do not ramp at the plan's ends.
    pub fn weight(&self, t: f32) -> f32 {
        if t < self.td || t > self.lo {
            return 0.0;
        }
        let a = if self.initial { 1.0 } else { (t - self.td) / CONTACT_RAMP };
        let b = if self.lo.is_finite() { (self.lo - t) / CONTACT_RAMP } else { 1.0 };
        a.min(b).clamp(0.0, 1.0)
    }
}

/// `H` at each sample time: the contact-weighted mean of foothold heights, filled across
/// flight, held at the ends, then low-passed by the symmetric 0.3 s Hann window.
pub(crate) fn terrain_height(times: &[f32], holds: &[Hold], fallback: f32) -> Vec<f32> {
    let n = times.len();
    let mut raw: Vec<Option<f32>> = times
        .iter()
        .map(|&t| {
            let (mut sw, mut sy) = (0.0f32, 0.0f32);
            for h in holds {
                let w = h.weight(t);
                if w > 0.0 {
                    sw += w;
                    sy += w * h.position[1];
                }
            }
            (sw > 1e-6).then(|| sy / sw)
        })
        .collect();
    // Fill gaps linearly; hold the ends.
    let known: Vec<usize> = (0..n).filter(|&k| raw[k].is_some()).collect();
    if known.is_empty() {
        raw.iter_mut().for_each(|v| *v = Some(fallback));
    } else {
        let first = known[0];
        let last = known[known.len() - 1];
        let (vf, vl) = (raw[first].unwrap_or(fallback), raw[last].unwrap_or(fallback));
        for v in raw.iter_mut().take(first) {
            *v = Some(vf);
        }
        for v in raw.iter_mut().skip(last + 1) {
            *v = Some(vl);
        }
        for w in known.windows(2) {
            let (a, b) = (w[0], w[1]);
            if b > a + 1 {
                let (va, vb) = (raw[a].unwrap_or(fallback), raw[b].unwrap_or(fallback));
                for (j, v) in raw.iter_mut().enumerate().take(b).skip(a + 1) {
                    let f = (j - a) as f32 / (b - a) as f32;
                    *v = Some(va + (vb - va) * f);
                }
            }
        }
    }
    let raw: Vec<f32> = raw.into_iter().map(|v| v.unwrap_or(fallback)).collect();
    let half = (H_WINDOW_HALF / SAMPLE_DT).round() as i64;
    let weights: Vec<f32> = (-half..=half).map(|j| 1.0 + (std::f32::consts::PI * j as f32 / half as f32).cos()).collect();
    let total: f32 = weights.iter().sum();
    (0..n as i64)
        .map(|k| {
            let mut acc = 0.0f32;
            for (wi, j) in (-half..=half).enumerate() {
                let idx = (k + j).clamp(0, n as i64 - 1) as usize;
                acc += weights[wi] * raw[idx];
            }
            acc / total
        })
        .collect()
}

/// The reference attachment of support `attach` (model space) in the world at a root
/// `(x, h_root, z, heading)`.
pub(crate) fn reference_attachment(x: f32, h_root: f32, z: f32, heading: f32, attach: [f32; 3]) -> Vec3 {
    let p = root_to_world(x, z, heading, attach[0], attach[2]);
    Vec3::new(p[0], h_root + attach[1], p[1])
}

/// The reach check (section 5, step 5): shorten a stance from the end that is out of reach in
/// steps of 5 % until it fits, keeping at least 60 %. If that fails, lower the body over the
/// stance by the smallest extra drop up to `extra_max` that lets it fit (shortening again if
/// needed) and return it; only then keep the stance and report it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_reach(
    hold: &mut Hold,
    effector: &str,
    reach_max: f32,
    reach_use: f32,
    end: f32,
    attach_at: &dyn Fn(f32, f32) -> Vec3,
    extra_max: f32,
    issues: &mut Vec<PlanIssue>,
) -> Option<f32> {
    let limit = reach_use * reach_max;
    let foot = Vec3::from_array(hold.position);
    let dist = |t: f32, e: f32| (attach_at(t, e) - foot).length();
    let lo_end = if hold.lo.is_finite() { hold.lo } else { end };
    let samples = |td: f32, lo: f32| -> Vec<f32> {
        let mut out = Vec::new();
        let mut t = (td / SAMPLE_DT).ceil() * SAMPLE_DT;
        while t < lo {
            out.push(t);
            t += SAMPLE_DT;
        }
        out.push(td);
        out.push(lo);
        out
    };
    let worst = |td: f32, lo: f32, e: f32| samples(td, lo).into_iter().map(|t| dist(t, e)).fold(0.0f32, f32::max);
    let w = worst(hold.td, lo_end, 0.0);
    if w <= limit {
        return None;
    }
    // The stance interval that fits with extra drop `e`: the whole stance or a shortened one.
    let fit = |e: f32| -> Option<(f32, f32)> {
        if worst(hold.td, lo_end, e) <= limit {
            return Some((hold.td, lo_end));
        }
        let can_td = !hold.initial && !hold.pinned_time && dist(hold.td, e) > limit;
        let can_lo = hold.lo.is_finite() && !hold.held && dist(lo_end, e) > limit;
        if !(can_td || can_lo) {
            return None;
        }
        let span = lo_end - hold.td;
        let ends = (can_td as u32 + can_lo as u32) as f32;
        for step in 1..=8 {
            let r = 0.05 * step as f32;
            if 1.0 - r < 0.6 - 1e-6 {
                break;
            }
            let cut = r * span / ends;
            let td = if can_td { hold.td + cut } else { hold.td };
            let lo = if can_lo { lo_end - cut } else { lo_end };
            if lo - td < crate::types::MIN_PHASE {
                break;
            }
            if worst(td, lo, e) <= limit {
                return Some((td, lo));
            }
        }
        None
    };
    let apply = |hold: &mut Hold, (td, lo): (f32, f32)| {
        hold.td = td;
        if hold.lo.is_finite() {
            hold.lo = lo;
        }
    };
    if let Some(iv) = fit(0.0) {
        apply(hold, iv);
        return None;
    }
    if extra_max > 0.0 {
        if worst(hold.td, lo_end, extra_max) <= limit {
            let (mut a, mut b) = (0.0f32, extra_max);
            for _ in 0..14 {
                let m = 0.5 * (a + b);
                if worst(hold.td, lo_end, m) <= limit {
                    b = m;
                } else {
                    a = m;
                }
            }
            let _ = a;
            return Some(b);
        }
        if let Some(iv) = fit(extra_max) {
            apply(hold, iv);
            return Some(extra_max);
        }
    }
    let code = if hold.pinned || hold.pinned_time || hold.held { "plan.pin_unreachable" } else { "plan.unreachable_step" };
    issues.push(
        PlanIssue::new(code, format!("footfall {} of `{effector}` is {:.4} m beyond reach", hold.index, w - limit))
            .subject(effector.to_string())
            .at(hold.td)
            .value(w - limit),
    );
    None
}
