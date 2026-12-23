//! Enclosure of each eyeball: whether the ball sits *in* sculpted ocular anatomy or is a sphere
//! placed against the skull. Definitions follow docs/sculptural-anatomy.md section 8.1 and 8.2
//! (the sculptural-anatomy specification), plus a collar detector of this harness's own.
//!
//! Directions round the eye are meridians `psi` round its gaze axis, [`MERIDIANS`] of them, with
//! 0 towards the nose and 90 degrees up. Distances are in eye radii `re`. The gaze comes from the
//! eye's opening landmarks when the head has them (else it is given, else assumed outward-forward).
//!
//! * `enclosure` (8.1): a ball direction `u(psi, theta)` at polar angle `theta` from the gaze is
//!   covered when the segment `c + s u`, `s` in `[1.0, 1.5] re`, crosses skin. The aperture
//!   `alpha(psi)` is the smallest covered `theta` (0 to 100 degrees in 0.5 degree steps; 100 when
//!   none is). `E = 1 - mean(1 - cos alpha)`: 0 a bare ball, 1 shut. `opening_height_re`,
//!   `opening_width_re`: extents of the aperture curve `sin(alpha) (cos psi, sin psi)` along the
//!   gaze frame's up and nose axes.
//! * `proud` (8.2): per meridian, `(re - s) / re` with `s` the deepest of the foremost skin
//!   crossings on lines parallel to the gaze at 1.05, 1.1, 1.15, 1.2, 1.25, 1.3 and 1.4 radii from
//!   its axis (within 2 radii behind and 3 in front of the centre); as `headform`'s
//!   `eye_protrusion`. 1 is skin at the ball's equator, 0 flush with its front, negative skin in
//!   front. Reported: mean, max (gated), and sector means over the brow (90 +- 45), the cheek
//!   (270 +- 45) and the outer side (180 +- 30).
//! * `rim_coverage` (this harness): share of meridians in which skin hugs the ball: a ray leaving
//!   the ball's surface at a polar angle of at most 80 degrees meets skin within 0.35 radii.
//! * `visible_front`, `visible_three_quarter`: share of the ball's whole surface (512 even samples)
//!   that faces the view and is not hidden by skin or the other eye, from in front and from 35
//!   degrees round towards that eye's side.
//! * `collar` (this harness): the skin's height profile outward from the ball, `h(rho)` on
//!   gaze-parallel lines at `rho` = 1.05 to 2.0 radii in steps of 0.05. A *ring* is an interior
//!   peak whose prominence (height above the higher of the lowest points either side of it) exceeds
//!   [`COLLAR_TOLERANCE`]; a *trench* the same downwards. `collar_fraction` is the share of
//!   meridians with a ring or a trench: a collar all round the eye is a disc set round the ball.
//!
//! The ball is *enclosed* (sa 8.1, as corrected in step 4; the gated rows) when:
//!
//! * the lids cover it: `enclosure` in band (above);
//! * the lid margin sits on the ball: `margin_gap_max`, per meridian the least distance (eye radii)
//!   from the ball's surface to the skin along rays leaving the ball at polar angles from the
//!   aperture to [`GAP_SPAN_DEG`] past it (cast from [`GAP_FROM`] radii, so lining lying on the ball
//!   is found), the largest round the eye outside [`CANTHUS_SECTOR_DEG`] of the inner canthus (its
//!   landmark's meridian; that sector's largest is `canthus_gap_max`, reported: the corner is a
//!   recess on every eye, the reference's tear-duct notch included). A gap is lid lining, or face
//!   standing over the ball off the margin, seen between the ball and the skin covering it; a
//!   margin on the ball reads about 0.01;
//! * the skin round the lids neither rises into a collar nor sinks into a hollow: `ring_max` and
//!   `trench_max`, the largest ring and trench prominence of the radial profile inside the
//!   periocular region (`rho` up to [`SURROUND_REACH`] radii), a peak in the first
//!   [`MARGIN_SAMPLES`] samples (the lid margin's own edge, which the profile may start inside)
//!   not counted as a ring.
//!
//! `proud_*` stay reported but are not gated: a ball standing proud of the skin 1.05-1.4 radii from
//! its axis is what an eye wrapped by its lids with the skin rising onto them as a low dome is (the
//! reference's own reads 0.4-0.7, docs/sculptural-anatomy.md section 8.2); a sunk eye reads low.
//! `dome_rise`, reported: the mean over the meridians outside the cheek sector (270 +- 45) of the
//! skin's height at 1.1 radii less its height at [`SURROUND_REACH`] radii: positive when the eye
//! region stands proud of the face round it.

use super::{add, cross, dot, r4, scale, sub, unit, Ctx, LocalEye, Mark, Row};
use serde_json::{json, Value};

pub const MERIDIANS: usize = 64;
const PROUD_RADII: [f64; 7] = [1.05, 1.1, 1.15, 1.2, 1.25, 1.3, 1.4];
/// Prominence (eye radii) above which a ring or trench in the radial profile counts.
pub const COLLAR_TOLERANCE: f64 = 0.08;
const HUG_REACH: f64 = 0.35;
const HUG_MAX_POLAR_DEG: f64 = 80.0;
const SPHERE_SAMPLES: usize = 512;
const APERTURE_MAX_DEG: f64 = 100.0;
/// How far past the aperture (degrees of polar angle) the margin's gap to the ball is read, and
/// from how far out (eye radii from the centre) its rays are cast.
pub const GAP_SPAN_DEG: f64 = 6.0;
pub const GAP_FROM: f64 = 0.97;
/// Half the sector round the inner canthus (degrees) whose margin gap is reported apart.
pub const CANTHUS_SECTOR_DEG: f64 = 30.0;
/// The periocular region's reach from the gaze axis (eye radii) for rings and trenches.
pub const SURROUND_REACH: f64 = 1.6;
/// Leading samples of the radial profile whose peak is the lid margin's edge, not a ring.
pub const MARGIN_SAMPLES: usize = 3;

/// Basis round the gaze: `(up, nose)` perpendicular unit vectors (nose: towards the midline).
fn basis(e: &LocalEye) -> ([f64; 3], [f64; 3]) {
    let g = e.gaze;
    let up = [0.0, 1.0, 0.0];
    let tu = unit(sub(up, scale(g, dot(up, g)))).unwrap_or([1.0, 0.0, 0.0]);
    let nasal = [-e.centre[0].signum(), 0.0, 0.0];
    let n = sub(sub(nasal, scale(g, dot(nasal, g))), scale(tu, dot(nasal, tu)));
    let tn = unit(n).unwrap_or_else(|| cross(g, tu));
    (tu, tn)
}

fn dir_at(tu: [f64; 3], tn: [f64; 3], psi: f64) -> [f64; 3] {
    add(scale(tn, psi.cos()), scale(tu, psi.sin()))
}

/// Height along the gaze of the foremost skin crossing on the line `c + t*rho*re + g s`.
fn height(ctx: &Ctx, e: &LocalEye, t: [f64; 3], rho: f64) -> Option<f64> {
    let re = e.radius;
    let o = add(add(e.centre, scale(t, rho * re)), scale(e.gaze, 3.0 * re));
    ctx.skin_caster.first_hit(o, scale(e.gaze, -1.0), 5.0 * re).map(|(h, _)| 3.0 * re - h)
}

/// Fibonacci sphere directions.
fn sphere(n: usize) -> Vec<[f64; 3]> {
    let golden = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    (0..n)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f64 + 0.5) / n as f64;
            let r = (1.0 - y * y).sqrt();
            let a = golden * i as f64;
            [r * a.cos(), y, r * a.sin()]
        })
        .collect()
}

fn visible(ctx: &Ctx, e: &LocalEye, to_cam: [f64; 3]) -> f64 {
    let seen = sphere(SPHERE_SAMPLES)
        .iter()
        .filter(|n| dot(**n, to_cam) > 0.05)
        .filter(|n| ctx.face_caster.first_hit(add(e.centre, scale(**n, e.radius * 1.02)), to_cam, 4.0).is_none())
        .count();
    seen as f64 / SPHERE_SAMPLES as f64
}

/// Largest ring prominence and trench depth of a profile with gaps (NaN), and where.
fn rings(h: &[f64]) -> (f64, usize, f64, usize) {
    let (mut ring, mut ri, mut trench, mut ti) = (0.0f64, 0, 0.0f64, 0);
    for i in 1..h.len().saturating_sub(1) {
        if h[i].is_nan() {
            continue;
        }
        let left: Vec<f64> = h[..i].iter().rev().take_while(|v| !v.is_nan()).copied().collect();
        let right: Vec<f64> = h[i + 1..].iter().take_while(|v| !v.is_nan()).copied().collect();
        if left.is_empty() || right.is_empty() {
            continue;
        }
        let (lmin, rmin) = (left.iter().copied().fold(f64::MAX, f64::min), right.iter().copied().fold(f64::MAX, f64::min));
        let (lmax, rmax) = (left.iter().copied().fold(f64::MIN, f64::max), right.iter().copied().fold(f64::MIN, f64::max));
        if h[i] >= left[0] && h[i] >= right[0] {
            let p = h[i] - lmin.max(rmin);
            if p > ring {
                ring = p;
                ri = i;
            }
        }
        if h[i] <= left[0] && h[i] <= right[0] {
            let p = lmax.min(rmax) - h[i];
            if p > trench {
                trench = p;
                ti = i;
            }
        }
    }
    (ring, ri, trench, ti)
}

/// Mean of `(psi, value)` samples whose `psi` lies within `half` of `centre` (radians).
fn sector(samples: &[(f64, f64)], centre: f64, half: f64) -> Option<f64> {
    let near: Vec<f64> = samples.iter().filter(|s| (s.0 - centre).cos() >= half.cos() - 1e-9).map(|s| s.1).collect();
    (!near.is_empty()).then(|| near.iter().sum::<f64>() / near.len() as f64)
}

fn one_eye(ctx: &Ctx, e: &LocalEye, rows: &mut Vec<Row>, marks: &mut Vec<Mark>) -> Value {
    let re = e.radius;
    let (tu, tn) = basis(e);
    let mut per = Vec::new();
    let mut proud: Vec<(f64, f64)> = Vec::new();
    let mut apertures: Vec<(f64, f64)> = Vec::new();
    let mut hugged = 0usize;
    let mut collar_dirs = 0usize;
    let mut collar_points: Vec<(f64, [f64; 3], &'static str)> = Vec::new();
    let mut gaps: Vec<f64> = Vec::new();
    let mut canthus_gaps: Vec<f64> = Vec::new();
    // The inner canthus's meridian (from its landmark), round which the margin's seat is reported
    // but not gated: the corner is a recess on every eye (the caruncle, the tear duct).
    let canthus = ctx.lm.get(&format!("eye.{}.canthus.inner", e.side)).map(|p| {
        let d = sub(*p, e.centre);
        dot(d, tu).atan2(dot(d, tn))
    });
    let (mut surround_ring, mut surround_trench) = (0.0f64, 0.0f64);
    let mut rises: Vec<f64> = Vec::new();
    for k in 0..MERIDIANS {
        let psi = std::f64::consts::TAU * k as f64 / MERIDIANS as f64;
        let t = dir_at(tu, tn, psi);
        // Proud: the deepest of the foremost crossings.
        let deepest = PROUD_RADII.iter().filter_map(|&r| height(ctx, e, t, r)).fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.min(s))));
        let p = deepest.map(|s| (re - s) / re);
        if let Some(p) = p {
            proud.push((psi, p));
        }
        // Aperture: the smallest covered polar angle.
        let mut alpha = APERTURE_MAX_DEG;
        let mut theta = 0.0f64;
        while theta <= APERTURE_MAX_DEG + 1e-9 {
            let th = theta.to_radians();
            let u = add(scale(e.gaze, th.cos()), scale(t, th.sin()));
            if ctx.skin_caster.first_hit(add(e.centre, scale(u, re)), u, 0.5 * re).is_some() {
                alpha = theta;
                break;
            }
            theta += 0.5;
        }
        apertures.push((psi, alpha));
        // The margin's gap to the ball: the least skin distance from the ball's surface along rays
        // from the aperture to `GAP_SPAN_DEG` past it (cast from just inside the ball, so the lid's
        // lining lying on it is found).
        let mut gap: Option<f64> = None;
        let mut theta = alpha;
        while alpha < APERTURE_MAX_DEG && theta <= (alpha + GAP_SPAN_DEG).min(APERTURE_MAX_DEG) + 1e-9 {
            let th = theta.to_radians();
            let u = add(scale(e.gaze, th.cos()), scale(t, th.sin()));
            if let Some((s, _)) = ctx.skin_caster.first_hit(add(e.centre, scale(u, GAP_FROM * re)), u, 0.5 * re) {
                let d = (s / re + GAP_FROM - 1.0).max(0.0);
                gap = Some(gap.map_or(d, |g: f64| g.min(d)));
            }
            theta += 0.5;
        }
        if let Some(g) = gap {
            if canthus.is_some_and(|c| (psi - c).cos() >= CANTHUS_SECTOR_DEG.to_radians().cos()) {
                canthus_gaps.push(g);
            } else {
                gaps.push(g);
            }
        }
        // Hug: rays out of the ball's surface.
        let mut hug: Option<f64> = None;
        let mut theta = 10.0f64;
        while theta <= HUG_MAX_POLAR_DEG + 1e-9 {
            let th = theta.to_radians();
            let d = add(scale(e.gaze, th.cos()), scale(t, th.sin()));
            if ctx.skin_caster.first_hit(add(e.centre, scale(d, re * 1.002)), d, HUG_REACH * re).is_some() {
                hug = Some(theta);
                break;
            }
            theta += 5.0;
        }
        if hug.is_some() {
            hugged += 1;
        }
        // Radial profile and collar.
        let profile: Vec<f64> = (0..20).map(|i| height(ctx, e, t, 1.05 + 0.05 * i as f64).map_or(f64::NAN, |s| s / re)).collect();
        let (ring, ri, trench, ti) = rings(&profile);
        // Inside the periocular region, the margin's own edge not a ring.
        let near: Vec<f64> = (0..profile.len()).filter(|i| 1.05 + 0.05 * *i as f64 <= SURROUND_REACH + 1e-9).map(|i| profile[i]).collect();
        let (s_ring, s_ri, s_trench, _) = rings(&near);
        let s_ring = if s_ri < MARGIN_SAMPLES { 0.0 } else { s_ring };
        surround_ring = surround_ring.max(s_ring);
        surround_trench = surround_trench.max(s_trench);
        if (psi.to_degrees() - 270.0).abs() > 45.0 {
            if let (Some(a), Some(b)) = (near.get(1).filter(|v| !v.is_nan()), near.last().filter(|v| !v.is_nan())) {
                rises.push(a - b);
            }
        }
        let kind = if ring >= trench { "ring" } else { "trench" };
        let (prom, at) = if ring >= trench { (ring, ri) } else { (trench, ti) };
        if prom > COLLAR_TOLERANCE {
            collar_dirs += 1;
            let rho = 1.05 + 0.05 * at as f64;
            collar_points.push((prom, add(add(e.centre, scale(t, rho * re)), scale(e.gaze, profile[at] * re)), kind));
        }
        per.push(json!({
            "psi_deg": r4(psi.to_degrees()), "proud": p.map(r4), "aperture_deg": alpha, "hug_polar_deg": hug,
            "ring": r4(ring), "trench": r4(trench), "surround_ring": r4(s_ring), "surround_trench": r4(s_trench), "margin_gap": gap.map(r4),
            "profile": profile.iter().map(|v| if v.is_nan() { Value::Null } else { json!(r4(*v)) }).collect::<Vec<_>>(),
        }));
    }
    let n = proud.len().max(1) as f64;
    let mean = (!proud.is_empty()).then(|| proud.iter().map(|x| x.1).sum::<f64>() / n);
    let most = proud.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1));
    let least = proud.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1));
    let deg = |d: f64| d.to_radians();
    let (brow, cheek, outer) = (sector(&proud, deg(90.0), deg(45.0)), sector(&proud, deg(270.0), deg(45.0)), sector(&proud, deg(180.0), deg(30.0)));
    // Spread: range of the three-meridian circular moving average.
    let smooth: Vec<f64> = (0..proud.len())
        .map(|i| {
            let m = proud.len();
            (proud[(i + m - 1) % m].1 + proud[i].1 + proud[(i + 1) % m].1) / 3.0
        })
        .collect();
    let spread = (!smooth.is_empty()).then(|| smooth.iter().copied().fold(f64::MIN, f64::max) - smooth.iter().copied().fold(f64::MAX, f64::min));
    let enclosure = 1.0 - apertures.iter().map(|a| 1.0 - a.1.to_radians().cos()).sum::<f64>() / apertures.len().max(1) as f64;
    let (mut hlo, mut hhi, mut wlo, mut whi) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for (psi, a) in &apertures {
        let s = a.to_radians().sin();
        hlo = hlo.min(s * psi.sin());
        hhi = hhi.max(s * psi.sin());
        wlo = wlo.min(s * psi.cos());
        whi = whi.max(s * psi.cos());
    }
    if let Some((psi, v)) = most {
        let p = add(add(e.centre, scale(dir_at(tu, tn, psi), 1.15 * re)), scale(e.gaze, (1.0 - v) * re));
        marks.push(Mark { kind: "proud", label: format!("{} eye proud {:.2}", e.side, v), point: super::model_point(&ctx.frame, p) });
    }
    collar_points.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (prom, p, kind) in collar_points.iter().take(4) {
        marks.push(Mark { kind: "collar", label: format!("{kind} {prom:.2}"), point: super::model_point(&ctx.frame, *p) });
    }
    let coverage = hugged as f64 / MERIDIANS as f64;
    let collar_fraction = collar_dirs as f64 / MERIDIANS as f64;
    let side_sign = if e.centre[0] >= 0.0 { 1.0 } else { -1.0 };
    let tq = unit([side_sign * 35f64.to_radians().sin(), 0.0, 35f64.to_radians().cos()]).unwrap_or([0.0, 0.0, 1.0]);
    let vis_front = visible(ctx, e, [0.0, 0.0, 1.0]);
    let vis_tq = visible(ctx, e, tq);
    let gap_max = gaps.iter().copied().fold(None, |m: Option<f64>, g| Some(m.map_or(g, |m| m.max(g))));
    let canthus_gap = canthus_gaps.iter().copied().fold(None, |m: Option<f64>, g| Some(m.map_or(g, |m| m.max(g))));
    let dome_rise = (!rises.is_empty()).then(|| rises.iter().sum::<f64>() / rises.len() as f64);
    let s = &e.side;
    rows.push(Row::new(format!("eye.{s}.enclosure"), Some(enclosure)));
    rows.push(Row::new(format!("eye.{s}.margin_gap_max"), gap_max));
    rows.push(Row::new(format!("eye.{s}.canthus_gap_max"), canthus_gap));
    rows.push(Row::new(format!("eye.{s}.ring_max"), Some(surround_ring)));
    rows.push(Row::new(format!("eye.{s}.trench_max"), Some(surround_trench)));
    rows.push(Row::new(format!("eye.{s}.dome_rise"), dome_rise));
    rows.push(Row::new(format!("eye.{s}.proud_max"), most.map(|m| m.1)));
    rows.push(Row::new(format!("eye.{s}.collar_fraction"), Some(collar_fraction)));
    rows.push(Row::new(format!("eye.{s}.proud_mean"), mean));
    rows.push(Row::new(format!("eye.{s}.proud_brow"), brow));
    rows.push(Row::new(format!("eye.{s}.proud_cheek"), cheek));
    rows.push(Row::new(format!("eye.{s}.proud_outer"), outer));
    rows.push(Row::new(format!("eye.{s}.proud_spread"), spread));
    rows.push(Row::new(format!("eye.{s}.rim_coverage"), Some(coverage)));
    rows.push(Row::new(format!("eye.{s}.visible_front"), Some(vis_front)));
    rows.push(Row::new(format!("eye.{s}.visible_three_quarter"), Some(vis_tq)));
    let ring_dirs = per.iter().filter(|p| p["ring"].as_f64().unwrap_or(0.0) > COLLAR_TOLERANCE).count();
    let trench_dirs = per.iter().filter(|p| p["trench"].as_f64().unwrap_or(0.0) > COLLAR_TOLERANCE).count();
    json!({
        "side": s,
        "centre": e.centre.map(r4), "radius_hw": r4(re), "gaze": e.gaze.map(r4), "gaze_source": e.gaze_source,
        "enclosure": r4(enclosure),
        "margin_gap_max": gap_max.map(r4), "canthus_gap_max": canthus_gap.map(r4), "canthus_psi_deg": canthus.map(|c| r4(c.to_degrees())), "ring_max": r4(surround_ring), "trench_max": r4(surround_trench), "dome_rise": dome_rise.map(r4),
        "opening_height_re": r4(hhi - hlo), "opening_width_re": r4(whi - wlo),
        "proud_mean": mean.map(r4), "proud_max": most.map(|m| r4(m.1)), "proud_brow": brow.map(r4), "proud_cheek": cheek.map(r4), "proud_outer": outer.map(r4),
        "proud_spread": spread.map(r4),
        "proud_most_at_deg": most.map(|m| r4(m.0.to_degrees())), "proud_least": least.map(|m| json!({ "psi_deg": r4(m.0.to_degrees()), "value": r4(m.1) })),
        "rim_coverage": r4(coverage),
        "visible_front": r4(vis_front), "visible_three_quarter": r4(vis_tq),
        "collar_fraction": r4(collar_fraction), "ring_meridians": ring_dirs, "trench_meridians": trench_dirs,
        "per_meridian": per,
        "per_meridian_note": "psi: degrees round the gaze from the nose (0) through up (90); proud in eye radii; aperture_deg: smallest covered polar angle (100: none); hug_polar_deg: smallest polar angle at which skin lies within 0.35 radii outside the ball (null: none); profile: skin height along the gaze in eye radii at rho = 1.05, 1.10, ... 2.00 radii from the axis",
    })
}

pub(crate) fn measure(ctx: &Ctx, rows: &mut Vec<Row>, marks: &mut Vec<Mark>, not_present: &mut Vec<String>) -> Value {
    if ctx.eyes.is_empty() {
        not_present.push("eyes: the head has no eyeballs, so enclosure is not measured".into());
        return json!({ "eyes": [], "note": "not present: no eyeballs" });
    }
    let eyes: Vec<Value> = ctx.eyes.iter().filter(|e| e.radius > 1e-6).map(|e| one_eye(ctx, e, rows, marks)).collect();
    json!({
        "definition": "per eye, 64 meridians round the gaze (0 towards the nose, 90 up), eye radii: enclosure E = 1 - mean(1 - cos alpha), alpha the smallest polar angle (0-100 deg, 0.5 deg steps) whose segment at 1.0-1.5 radii from the centre crosses skin; opening height and width = extents of sin(alpha)(cos psi, sin psi); proud = (re - s)/re for the deepest of the foremost skin crossings on gaze-parallel lines 1.05-1.4 radii out (mean, max, brow 90+-45, cheek 270+-45, outer 180+-30); rim_coverage = share of meridians where skin lies within 0.35 radii outside the ball at a polar angle of at most 80 deg; visible_* = share of the ball's surface seen from the front / 35 deg round towards the eye; collar_fraction = share of meridians whose radial skin profile (1.05-2.0 radii) has a ring or trench of prominence over 0.08 radii; enclosed (gated) = enclosure in band, margin_gap_max = largest over meridians of the least skin distance from the ball's surface along rays at the aperture to 6 deg past it, ring_max / trench_max = largest ring / trench prominence of the radial profile out to 1.6 radii (a peak in the first three samples, the margin's edge, not a ring); dome_rise = mean outside the cheek sector of the profile at 1.1 less at 1.6 radii; proud_* reported, not gated",
        "eyes": eyes,
    })
}
