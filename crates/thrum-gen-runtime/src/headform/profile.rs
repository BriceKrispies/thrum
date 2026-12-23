//! Profile measures of a head (docs/head-sculpt.md, section 7): the relations a single
//! three-quarter reference leaves to depth, each with a target band.
//!
//! * `cranium_depth_over_head_height`: the cranium's depth (the occiput landmark, the skull's own
//!   back, to the profile's foremost point between the crown and the stop) over the head's height
//!   (crown to chin).
//! * `eye_protrusion`: how far each eyeball stands past the surface round it, as a fraction of the
//!   eye's radius, along its gaze: round the ball, the deepest point of the surface just outside it
//!   (the bottom of a trench between lid and orbit, else the orbit rim). 1 is that surface at the
//!   eye's equator (half the ball out), 0 flush with its front.
//! * `muzzle_forward_over_head_depth`: the nose tip's lead over the front of the eyeballs, over the
//!   skull's depth (the occiput, else the profile's back-most point, to the nose tip): a head that
//!   sits on its neck at the skull's base has the neck's top line behind the occiput, which is not
//!   the head's depth.
//! * `eye_diameter_over_head_width`: the eyeball's diameter over the head's width.
//! * `stop_angle_deg`: the turn of the profile across the stop (from the profile measures).
//! * `neck_attachment_over_head_depth`: the distance between where the nape and the throat leave
//!   the head on the midline (the neck zone's boundary), over the head's depth; with where the nape
//!   meets the skull relative to its back-most point.
//! * `jaw_line`: the jaw line's rise from the chin back to the throat corner (the most concave
//!   point of the profile behind the chin, degrees above the forward axis), how concave that
//!   corner is, the chin's drop below the lip front, and the jaw's length (chin to that corner) over
//!   the skull's depth.
//! * `mouth_corner_ahead_of_eye`: the mouth corner's lead over the eyeballs' front.
//!
//! The bands and their reasons are in docs/head-sculpt.md section 7.

use super::{dot, r4, sub, Curve};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Band of each measure: `[low, high]`.
pub const CRANIUM_DEPTH_OVER_HEIGHT: [f64; 2] = [0.70, 0.90];
pub const EYE_PROTRUSION: [f64; 2] = [0.25, 0.50];
pub const MUZZLE_FORWARD: [f64; 2] = [0.30, 0.42];
pub const STOP_ANGLE_DEG: [f64; 2] = [40.0, 75.0];
pub const NECK_ATTACHMENT: [f64; 2] = [0.45, 0.80];
pub const JAW_RISE_DEG: [f64; 2] = [-10.0, 25.0];
pub const THROAT_CORNER: [f64; 2] = [0.02, 0.2];
pub const CHIN_BELOW_LIP: [f64; 2] = [0.08, 0.20];
pub const JAW_LENGTH: [f64; 2] = [0.18, 0.32];
pub const CORNER_AHEAD_OF_EYE: [f64; 2] = [0.06, 0.25];
pub const MUZZLE_ROOT_WIDTH: [f64; 2] = [0.55, 0.80];
pub const MUZZLE_MID_WIDTH: [f64; 2] = [0.40, 0.62];
pub const MUZZLE_WAIST: [f64; 2] = [0.0, 0.03];
pub const EYE_DIAMETER: [f64; 2] = [0.25, 0.33];

/// Stations of the top view's muzzle widths, as fractions of the way from the stop to the nose tip.
const ROOT_STATION: f64 = 0.2;
const MID_STATION: f64 = 0.5;

/// Radii of the lines the orbit rim is read on, in eye radii from the gaze axis.
const RIM_RADII: [f64; 7] = [1.05, 1.1, 1.15, 1.2, 1.25, 1.3, 1.4];
const RIM_SAMPLES: usize = 24;

pub struct ProfileInput<'a> {
    /// The head surface in head coordinates `(lat, up, fwd)`, head widths.
    pub local: &'a [[f64; 3]],
    /// Every head triangle (the neck stub included).
    pub triangles: &'a [[u32; 3]],
    pub neck: &'a BTreeSet<u32>,
    pub lm: &'a BTreeMap<&'a str, [f64; 3]>,
    /// The midline profile, nape to throat, `(fwd, up)`.
    pub curve: &'a Curve,
    pub arc_of: &'a BTreeMap<&'a str, f64>,
    /// Eye radius in head widths.
    pub eye_radius: Option<f64>,
    pub stop_angle: Option<f64>,
    /// +1 when the profile's interior is on the left of its direction of travel, and the
    /// concavity window (head widths).
    pub inner: f64,
    pub window: f64,
}

fn banded(value: Option<f64>, band: [f64; 2], definition: &str) -> Value {
    json!({
        "value": value.map(r4),
        "band": band,
        "in_band": value.map(|v| v >= band[0] && v <= band[1]),
        "definition": definition,
    })
}

fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm(a);
    (n > 1e-12).then(|| [a[0] / n, a[1] / n, a[2] / n])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Parameters `t` where the line `o + d t` crosses the triangles.
fn line_hits(local: &[[f64; 3]], triangles: &[[u32; 3]], o: [f64; 3], d: [f64; 3]) -> Vec<f64> {
    let mut out = Vec::new();
    for t in triangles {
        let (a, b, c) = (local[t[0] as usize], local[t[1] as usize], local[t[2] as usize]);
        let e1 = sub(b, a);
        let e2 = sub(c, a);
        let p = cross(d, e2);
        let det = dot(e1, p);
        if det.abs() < 1e-14 {
            continue;
        }
        let s = sub(o, a);
        let u = dot(s, p) / det;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let q = cross(s, e1);
        let v = dot(d, q) / det;
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        out.push(dot(e2, q) / det);
    }
    out
}

/// Per angle round the gaze axis (0 towards the creature's left, a quarter turn up): how far the
/// eyeball stands past the surface round it, `(re - s) / re`, where `s` is the deepest of the
/// foremost surface crossings on lines parallel to the gaze at [`RIM_RADII`] eye radii from the
/// axis (the bottom of any trench round the ball, else the orbit rim).
fn rim_samples(inp: &ProfileInput, c: [f64; 3], g: [f64; 3], re: f64) -> Option<Vec<(f64, f64)>> {
    let up = [0.0, 1.0, 0.0];
    let tu = unit(sub(up, [g[0] * dot(up, g), g[1] * dot(up, g), g[2] * dot(up, g)]))?;
    let tl = cross(tu, g);
    let mut rims: Vec<(f64, f64)> = Vec::new();
    for k in 0..RIM_SAMPLES {
        let psi = std::f64::consts::TAU * k as f64 / RIM_SAMPLES as f64;
        let t = [tu[0] * psi.sin() + tl[0] * psi.cos(), tu[1] * psi.sin() + tl[1] * psi.cos(), tu[2] * psi.sin() + tl[2] * psi.cos()];
        let mut deepest: Option<f64> = None;
        for rho in RIM_RADII {
            let o = [c[0] + t[0] * rho * re, c[1] + t[1] * rho * re, c[2] + t[2] * rho * re];
            // The foremost crossing within reach of the eye (one far behind it is the back of the head).
            let hits = line_hits(inp.local, inp.triangles, o, g);
            if let Some(s) = hits.into_iter().filter(|s| *s > -2.0 * re && *s < 3.0 * re).fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.max(s)))) {
                deepest = Some(deepest.map_or(s, |d: f64| d.min(s)));
            }
        }
        if let Some(s) = deepest {
            rims.push((psi, (re - s) / re));
        }
    }
    (rims.len() >= RIM_SAMPLES / 2).then_some(rims)
}

/// The mean of the samples within 45 degrees of the angle `a`.
fn around(rims: &[(f64, f64)], a: f64) -> Option<f64> {
    let near: Vec<f64> = rims.iter().filter(|r| (r.0 - a).cos() >= std::f64::consts::FRAC_1_SQRT_2 - 1e-9).map(|r| r.1).collect();
    (!near.is_empty()).then(|| near.iter().sum::<f64>() / near.len() as f64)
}

/// The orbit of one eye: the mean protrusion round the ball, the brow (within 45 degrees of
/// straight up) and the cheek (of straight down), and the most exposed angle.
fn eye_protrusion(inp: &ProfileInput, side: &str, re: f64) -> Option<Value> {
    let c = *inp.lm.get(format!("eye.{side}.centre").as_str())?;
    // The gaze: from the centre towards the middle of the eye's opening (corners and lid points).
    let opening: Vec<[f64; 3]> = ["canthus.inner", "canthus.outer", "lid.upper.peak", "lid.lower.low"]
        .iter()
        .filter_map(|n| inp.lm.get(format!("eye.{side}.{n}").as_str()).copied())
        .collect();
    let g = if opening.len() == 4 {
        let m = opening.iter().fold([0.0; 3], |m, p| [m[0] + p[0] / 4.0, m[1] + p[1] / 4.0, m[2] + p[2] / 4.0]);
        unit(sub(m, c))?
    } else {
        unit([c[0].signum() * 0.4, 0.0, 0.9])?
    };
    let r = rim_samples(inp, c, g, re)?;
    Some(json!({
        "value": r4(r.iter().map(|x| x.1).sum::<f64>() / r.len() as f64),
        "brow": around(&r, std::f64::consts::FRAC_PI_2).map(r4),
        "cheek": around(&r, 1.5 * std::f64::consts::PI).map(r4),
        "most": r4(r.iter().map(|x| x.1).fold(f64::MIN, f64::max)),
        "gaze": g.map(r4),
        "per_angle": r.iter().map(|x| json!([r4(x.0.to_degrees()), r4(x.1)])).collect::<Vec<_>>(),
        "per_angle_note": "[degrees round the gaze from the creature's left (0) through up (90), protrusion]",
    }))
}

/// Where the neck leaves the head on the midline: the nape (upper, back) and the throat (lower)
/// points of the neck zone's boundary, `(fwd, up)`.
fn neck_attachment(inp: &ProfileInput) -> Option<([f64; 2], [f64; 2])> {
    if inp.neck.is_empty() {
        return None;
    }
    // Boundary edges between the neck zone and the rest of the head, cut by the midline plane.
    let mut pts: Vec<[f64; 2]> = Vec::new();
    for t in inp.triangles {
        let in_neck = t.map(|v| inp.neck.contains(&v));
        if in_neck.iter().all(|b| *b) || !in_neck.iter().any(|b| *b) {
            continue;
        }
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            let (a, b) = (inp.local[t[i] as usize], inp.local[t[j] as usize]);
            if (a[0] >= 0.0) != (b[0] >= 0.0) {
                let s = a[0] / (a[0] - b[0]);
                pts.push([a[2] + s * (b[2] - a[2]), a[1] + s * (b[1] - a[1])]);
            }
        }
    }
    if pts.len() < 2 {
        return None;
    }
    // The two ends of the cut, along its longest extent.
    let (mut best, mut pair) = (-1.0, (pts[0], pts[0]));
    for a in &pts {
        for b in &pts {
            let d = (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2);
            if d > best {
                best = d;
                pair = (*a, *b);
            }
        }
    }
    let (a, b) = pair;
    Some(if a[1] >= b[1] { (a, b) } else { (b, a) })
}

/// The top view's full width of the head surface at `fwd` (both sides), from a transverse slice.
fn top_width(inp: &ProfileInput, fwd: f64) -> Option<f64> {
    let seg = super::slice(inp.local, inp.triangles, 2, fwd);
    seg.iter().flat_map(|(a, b)| [a[0], b[0]]).fold(None, |m: Option<f64>, x| Some(m.map_or(x.abs(), |m| m.max(x.abs())))).map(|h| 2.0 * h)
}

/// The top view of the muzzle: its width at its root and halfway along (stations between the stop
/// and the nose tip) over the head's widest, and the waist where the muzzle meets the face: the
/// deepest the top-view outline falls inside its convex hull between the widest station and the
/// nose tip, in head widths (the outline's own scale).
pub fn top_view(inp: &ProfileInput) -> Value {
    let (Some(stop), Some(tip)) = (inp.lm.get("stop"), inp.lm.get("nose.tip")) else {
        return json!({ "missing": "stop or nose.tip" });
    };
    let back = inp.curve.points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    if !back.is_finite() || tip[2] <= back {
        return json!({ "missing": "profile" });
    }
    const N: usize = 160;
    let samples: Vec<(f64, f64)> = (0..=N)
        .filter_map(|k| {
            let f = back + (tip[2] - back) * k as f64 / N as f64;
            top_width(inp, f).map(|w| (f, w))
        })
        .collect();
    let Some(&(f_wide, head)) = samples.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
        return json!({ "missing": "outline" });
    };
    let at = |t: f64| top_width(inp, stop[2] + (tip[2] - stop[2]) * t);
    let root = at(ROOT_STATION).map(|w| w / head);
    let mid = at(MID_STATION).map(|w| w / head);
    // Upper convex hull of the half-outline forward of its widest point (to 0.9 of the way from the
    // stop to the tip, short of the nose's own rounding).
    let end = stop[2] + 0.9 * (tip[2] - stop[2]);
    let front: Vec<(f64, f64)> = samples.iter().copied().filter(|s| s.0 >= f_wide && s.0 <= end).collect();
    let mut hull: Vec<(f64, f64)> = Vec::new();
    for &p in &front {
        while hull.len() >= 2 {
            let (a, b) = (hull[hull.len() - 2], hull[hull.len() - 1]);
            if (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= 0.0 {
                hull.pop();
            } else {
                break;
            }
        }
        hull.push(p);
    }
    let mut waist = (0.0f64, f_wide);
    for &(f, w) in &front {
        if let Some(i) = hull.windows(2).position(|h| f >= h[0].0 && f <= h[1].0) {
            let (a, b) = (hull[i], hull[i + 1]);
            let hw = if b.0 > a.0 { a.1 + (b.1 - a.1) * (f - a.0) / (b.0 - a.0) } else { a.1 };
            // Half the full width's shortfall: the depth of the waist on one side.
            let d = 0.5 * (hw - w);
            if d > waist.0 {
                waist = (d, f);
            }
        }
    }
    let mut out = json!({
        "note": "the head seen from above (docs/head-sculpt.md section 7): full widths of the surface at stations from the stop (0) to the nose tip (1), over the head's widest",
        "muzzle_root_width_over_head_width": banded(root, MUZZLE_ROOT_WIDTH, "full top-view width 0.2 of the way from the stop to the nose tip, over the head's widest"),
        "muzzle_mid_width_over_head_width": banded(mid, MUZZLE_MID_WIDTH, "full top-view width halfway from the stop to the nose tip, over the head's widest"),
        "muzzle_waist": banded(Some(waist.0), MUZZLE_WAIST, "deepest the top-view outline lies inside its convex hull (one side, head widths) between the widest station and 0.9 of the way from the stop to the nose tip: a waist where the muzzle meets the face"),
        "head_width": r4(head),
        "widest_at_fwd": r4(f_wide),
    });
    out["muzzle_waist"]["at_fwd"] = json!(r4(waist.1));
    out["outline"] = json!(samples.iter().step_by(8).map(|s| [r4(s.0), r4(s.1)]).collect::<Vec<_>>());
    out
}

pub fn profile_measures(inp: &ProfileInput) -> Value {
    let curve = inp.curve;
    let back = curve.points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let brow = match (inp.arc_of.get("crown"), inp.arc_of.get("stop")) {
        (Some(&c), Some(&s)) => Some(curve.between(c, s).iter().map(|p| p[0]).fold(f64::MIN, f64::max)),
        _ => None,
    };
    let crown = inp.lm.get("crown").copied();
    let chin = inp.lm.get("chin").copied();
    let tip = inp.lm.get("nose.tip").copied();
    let height = match (crown, chin) {
        (Some(c), Some(h)) => Some(c[1] - h[1]),
        _ => None,
    };
    // The cranium's back: the occiput landmark (the skull's own back), else the profile's.
    let skull_back = inp.lm.get("occiput").map_or(back, |o| o[2]);
    let cranium = match (brow, height) {
        (Some(b), Some(h)) if skull_back.is_finite() && h > 1e-9 => Some((b - skull_back) / h),
        _ => None,
    };
    let depth = tip.filter(|_| back.is_finite()).map(|t| t[2] - back);
    // Eyes.
    let mut eyes = serde_json::Map::new();
    let mut prot_mean: Vec<f64> = Vec::new();
    let mut eye_front: Option<f64> = None;
    if let Some(re) = inp.eye_radius {
        for side in ["left", "right"] {
            if let Some(v) = eye_protrusion(inp, side, re) {
                if let Some(m) = v["value"].as_f64() {
                    prot_mean.push(m);
                }
                eyes.insert(side.into(), v);
            }
            if let Some(c) = inp.lm.get(format!("eye.{side}.centre").as_str()) {
                eye_front = Some(eye_front.map_or(c[2] + re, |f: f64| f.max(c[2] + re)));
            }
        }
    }
    let prot = (!prot_mean.is_empty()).then(|| prot_mean.iter().sum::<f64>() / prot_mean.len() as f64);
    // The skull's depth: occiput to nose tip (the neck behind the occiput is not the head).
    let skull_depth = tip.filter(|_| skull_back.is_finite()).map(|t| t[2] - skull_back);
    let muzzle = match (tip, eye_front, skull_depth) {
        (Some(t), Some(f), Some(d)) if d > 1e-9 => Some((t[2] - f) / d),
        _ => None,
    };
    // Neck.
    let neck = neck_attachment(inp);
    let span = match (neck, depth) {
        (Some((a, b)), Some(d)) if d > 1e-9 => Some(((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() / d),
        _ => None,
    };
    // Jaw line: the throat corner is the most concave point of the profile behind the chin (where
    // the jaw's underside turns into the throat); the line runs from the chin to it.
    let corner = inp.arc_of.get("chin").and_then(|&c| {
        let (l, w) = (curve.length(), inp.window);
        let mut best: Option<(f64, f64)> = None;
        let mut sk = c + w;
        while sk <= l - w {
            if let Some(d) = super::concavity_at(curve, sk, w, inp.inner) {
                if best.is_none_or(|(bd, _)| d > bd) {
                    best = Some((d, sk));
                }
            }
            sk += w / 8.0;
        }
        best
    });
    let rise = match (chin, corner) {
        (Some(c), Some((_, s))) => {
            let t = curve.at(s);
            let (df, du) = (c[2] - t[0], t[1] - c[1]);
            (df > 1e-9).then(|| du.atan2(df).to_degrees())
        }
        _ => None,
    };
    // The jaw's length: chin back to the throat corner along the head's forward axis, over the
    // skull's depth (a short rounded jaw turns into the throat soon behind the chin).
    let jaw_len = match (chin, corner, skull_depth) {
        (Some(c), Some((_, s)), Some(d)) if d > 1e-9 => Some((c[2] - curve.at(s)[0]) / d),
        _ => None,
    };
    // The mouth corner's lead over the eyeballs' front, head widths.
    let corner_lead = match (inp.lm.get("mouth_corner.left").or_else(|| inp.lm.get("mouth.corner.left")), eye_front) {
        (Some(c), Some(f)) => Some(c[2] - f),
        _ => None,
    };
    let chin_drop = match (chin, inp.lm.get("lip.front")) {
        (Some(c), Some(l)) => Some(l[1] - c[1]),
        _ => None,
    };
    let mut out = json!({
        "note": "relations of the head's depth a three-quarter reference does not show directly; bands and their reasons in docs/head-sculpt.md section 7",
        "cranium_depth_over_head_height": banded(cranium, CRANIUM_DEPTH_OVER_HEIGHT,
            "the occiput (else the profile's back-most point) to the profile's foremost point between crown and stop (fwd), over crown to chin (up)"),
        "eye_protrusion": banded(prot, EYE_PROTRUSION,
            "eyeball's front past the surface round it, in eye radii, along the gaze: per angle round the gaze axis the deepest of the foremost surface crossings on lines parallel to the gaze 1.05 to 1.4 eye radii from it (a trench round the ball, else the orbit rim); mean of 24 angles and both eyes. 1: half the ball out (the surface at its equator), 0: flush with its front"),
        "muzzle_forward_over_head_depth": banded(muzzle, MUZZLE_FORWARD,
            "nose.tip forward of the eyeballs' front, over the occiput (else the back-most profile point) to nose.tip"),
        "eye_diameter_over_head_width": banded(inp.eye_radius.map(|r| 2.0 * r), EYE_DIAMETER, "the eyeball's diameter, head widths"),
        "stop_angle_deg": banded(inp.stop_angle, STOP_ANGLE_DEG, "profile.stop_angle_deg: the profile's turn across the stop"),
        "neck_attachment_over_head_depth": banded(span, NECK_ATTACHMENT,
            "distance between the nape and the throat points where the midline leaves the neck zone, over the head's depth"),
        "jaw_line": {
            "rise_deg": banded(rise, JAW_RISE_DEG, "the jaw line: the chord from the chin back to the throat corner (the most concave profile point behind the chin), degrees above the forward axis"),
            "throat_corner": banded(corner.map(|c| c.0), THROAT_CORNER, "concavity of the profile at the throat corner (window as profile.concavity), head widths: the jaw's underside turning into the throat"),
            "chin_below_lip": banded(chin_drop, CHIN_BELOW_LIP, "lip.front above chin, head widths"),
            "length_over_head_depth": banded(jaw_len, JAW_LENGTH, "chin to the throat corner along the forward axis, over the skull's depth (occiput to nose.tip)"),
        },
        "mouth_corner_ahead_of_eye": banded(corner_lead, CORNER_AHEAD_OF_EYE, "the left mouth corner forward of the eyeballs' front, head widths"),
    });
    out["eye_protrusion"]["eyes"] = Value::Object(eyes);
    out["top_view"] = top_view(inp);
    if let Some((_, sc)) = corner {
        let t = curve.at(sc);
        out["jaw_line"]["throat_corner"]["at"] = json!({ "fwd": r4(t[0]), "up": r4(t[1]) });
    }
    if let Some((a, b)) = neck {
        out["neck_attachment_over_head_depth"]["nape"] = json!({ "fwd": r4(a[0]), "up": r4(a[1]), "ahead_of_back": r4(a[0] - back) });
        out["neck_attachment_over_head_depth"]["throat"] = json!({ "fwd": r4(b[0]), "up": r4(b[1]) });
    }
    if let (Some(b), Some(h), Some(d)) = (brow, height, depth) {
        out["parts"] = json!({ "back_fwd": r4(back), "occiput_fwd": r4(skull_back), "brow_fwd": r4(b), "head_height": r4(h), "head_depth": r4(d), "eye_front_fwd": eye_front.map(r4) });
    }
    out
}
