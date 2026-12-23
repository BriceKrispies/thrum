//! Lofted secondary shapes (docs/organism.md, section 12.6): ears, horns, crests,
//! plumes and tails as closed swept solids, fur clumps as tapered strips, and
//! feet as small fixed-topology cages.
//!
//! A loft is a designed profile swept along a Catmull-Rom curve through the
//! part's path, in rotation-minimising frames (double reflection), with
//! cross-section half-extents interpolated from the part's sections. The
//! profile family comes from the part's design id. The root is sunk into the
//! body and both ends are closed with rounded caps, so every loft is one closed
//! 2-manifold, smoothly shaded. A node whose loft is flagged as replacing its
//! field surface (`params[3] = 1`) is left out of the implicit field.
//!
//! All shapes are built from the left (or centre) description the anatomy
//! gives; mirrored descriptions give mirrored meshes because every step uses
//! only dot products, reflections and the part's own axes.

use crate::field::any_perpendicular;
use crate::parts::{frame, zone_or, Builder, Frame};
use glam::Vec3;
use std::f32::consts::PI;
use thrum_gen_core::{AnatomyNode, MeshQuality, Part, PartKind};
use thrum_gen_design::ear_outline::Teardrop;

/// Smallest section half-extent, in metres.
const MIN_SECTION: f32 = 1.0e-4;
/// Dense Catmull-Rom samples per path span, used for arc length.
const DENSE: usize = 12;
/// Ring ridges along a ridged horn.
const RIDGES: usize = 7;
/// The pendant profile's own cup (bow over the broad width) and rim exponent.
const PENDANT_CUP: f32 = 0.16;
const PENDANT_RIM: f32 = 0.7;
/// Extra width of a loft's root section, fading out over the first part of its length.
const ROOT_FLARE: f32 = 0.3;
const ROOT_FLARE_SPAN: f32 = 0.15;
/// Length of a pendant ear's trumpet root (`Part::profile[2]`), a fraction of its length.
const PENDANT_FLARE_SPAN: f32 = 0.25;
/// How much a pendant ear's stations crowd toward its two ends: the step there is `1 - this` of
/// the mean step (and `1 + this` at the middle).
const PENDANT_END_CROWDING: f32 = 0.6;

/// True when the node's surface is a loft part that replaces its field (anatomy sets
/// `params[3] = 1` on such lofts).
pub(crate) fn replaces_field(node: &AnatomyNode) -> bool {
    node.parts.iter().any(|p| p.kind == PartKind::Loft && p.params[3].is_finite() && p.params[3] > 0.5)
}

/// Wall stations along the path, segments around and rings per rounded cap, per quality.
fn resolution(quality: MeshQuality) -> (usize, usize, usize) {
    match quality {
        MeshQuality::Low => (10, 12, 2),
        MeshQuality::Medium => (16, 16, 3),
        MeshQuality::High => (24, 24, 4),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Profile {
    /// Elliptic section with the given half-extents.
    Ellipse,
    /// A thin cupped sheet with real thickness: a bent ellipse, concave on its inner face.
    Cup,
    /// A flattened lens with thin edges that tapers faster towards the tip.
    Blade,
    /// A round horn section with ring ridges.
    Ridged,
    /// A flat-ish lens (fur clumps).
    Lens,
    /// A thick pendant ear: a soft lens with a rounded rim, slightly cupped toward the head.
    Pendant,
    /// A fur lobe: a thick lens with a blunt rounded rim, its edges curling a little toward the
    /// body it lies on.
    Lobe,
}

fn profile_of(part: &Part) -> Profile {
    if part.kind == PartKind::Clump {
        return if part.design == "lobe" { Profile::Lobe } else { Profile::Lens };
    }
    match part.design.as_str() {
        "pendant" => Profile::Pendant,
        "leaf" => Profile::Cup,
        "blade" => Profile::Blade,
        "lyre" | "spiral" => Profile::Ridged,
        // Ears of other designs are still cupped sheets, not tubes.
        _ if part.zone.starts_with("ear") => Profile::Cup,
        _ => Profile::Ellipse,
    }
}

/// One station of the sweep.
#[derive(Clone, Copy, Debug)]
struct Station {
    p: Vec3,
    t: Vec3,
    n: Vec3,
    b: Vec3,
    /// Half-extents along `n` and `b`.
    sec: [f32; 2],
    /// Fraction of the path, 0 at the root and 1 at the tip.
    u: f32,
}

fn clean_section(s: [f32; 2], fallback: [f32; 2]) -> [f32; 2] {
    let ok = |x: f32| x.is_finite() && x > 0.0;
    let s = if ok(s[0]) && ok(s[1]) { s } else { fallback };
    [s[0].max(MIN_SECTION), s[1].max(MIN_SECTION)]
}

/// Control points and sections of the sweep: the part's own path when it has one, else a
/// designed default built from the part's transform and size.
fn controls(part: &Part, f: &Frame) -> (Vec<Vec3>, Vec<[f32; 2]>) {
    let fallback = [part.size[0].max(MIN_SECTION), part.size[2].max(MIN_SECTION)];
    let mut pts: Vec<Vec3> = Vec::new();
    let mut secs: Vec<[f32; 2]> = Vec::new();
    if part.path.len() >= 2 && part.path.iter().all(|q| q.iter().all(|x| x.is_finite())) {
        let n = part.path.len();
        for (i, q) in part.path.iter().enumerate() {
            let s = if part.sections.len() == n {
                part.sections[i]
            } else if !part.sections.is_empty() {
                let m = part.sections.len();
                part.sections[((i * (m - 1)) as f32 / (n - 1) as f32).round() as usize]
            } else {
                fallback
            };
            let p = Vec3::from_array(*q);
            if pts.last().is_some_and(|l: &Vec3| (*l - p).length() < 1.0e-6) {
                continue;
            }
            pts.push(p);
            secs.push(clean_section(s, fallback));
        }
    }
    if pts.len() >= 2 {
        return (pts, secs);
    }
    // Designed default: along +Y through the part's centre, arched gently towards +Z
    // (drooping towards -Z for a clump), tapering to a third of the root section.
    let half = part.size[1].max(MIN_SECTION);
    let bend = if part.kind == PartKind::Clump { -0.35 } else { 0.2 };
    let k = 5;
    let pts: Vec<Vec3> = (0..k)
        .map(|i| {
            let t = i as f32 / (k - 1) as f32;
            f.c + f.y * (half * (2.0 * t - 1.0)) + f.z * (bend * half * t * t)
        })
        .collect();
    let secs = (0..k)
        .map(|i| {
            let t = i as f32 / (k - 1) as f32;
            let s = 1.0 - 0.7 * t;
            [fallback[0] * s, fallback[1] * s].map(|x| x.max(MIN_SECTION))
        })
        .collect();
    (pts, secs)
}

/// Uniform Catmull-Rom point on span `p1..p2`.
fn catmull_rom(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, u: f32) -> Vec3 {
    let u2 = u * u;
    let u3 = u2 * u;
    (p1 * 2.0 + (p2 - p0) * u + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * u2 + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * u3) * 0.5
}

/// Dense curve samples with their arc length and path parameter (span index + fraction).
struct Curve {
    pts: Vec<Vec3>,
    arc: Vec<f32>,
    param: Vec<f32>,
}

impl Curve {
    fn new(ctrl: &[Vec3]) -> Curve {
        let n = ctrl.len();
        let at = |i: isize| -> Vec3 {
            if i < 0 {
                ctrl[0] * 2.0 - ctrl[1]
            } else if i as usize >= n {
                ctrl[n - 1] * 2.0 - ctrl[n - 2]
            } else {
                ctrl[i as usize]
            }
        };
        let mut pts = Vec::with_capacity((n - 1) * DENSE + 1);
        let mut param = Vec::with_capacity(pts.capacity());
        for i in 0..n - 1 {
            let ii = i as isize;
            for m in 0..DENSE {
                let u = m as f32 / DENSE as f32;
                pts.push(if m == 0 { ctrl[i] } else { catmull_rom(at(ii - 1), at(ii), at(ii + 1), at(ii + 2), u) });
                param.push(i as f32 + u);
            }
        }
        pts.push(ctrl[n - 1]);
        param.push((n - 1) as f32);
        let mut arc = vec![0.0f32; pts.len()];
        for k in 1..pts.len() {
            arc[k] = arc[k - 1] + (pts[k] - pts[k - 1]).length();
        }
        Curve { pts, arc, param }
    }
    fn length(&self) -> f32 {
        self.arc.last().copied().unwrap_or(0.0)
    }
    /// Position and path parameter at arc length `s`.
    fn at(&self, s: f32) -> (Vec3, f32) {
        let s = s.clamp(0.0, self.length());
        let k = self.arc.partition_point(|a| *a < s).clamp(1, self.pts.len() - 1);
        let (a0, a1) = (self.arc[k - 1], self.arc[k]);
        let w = if a1 > a0 { (s - a0) / (a1 - a0) } else { 0.0 };
        (self.pts[k - 1].lerp(self.pts[k], w), self.param[k - 1] + (self.param[k] - self.param[k - 1]) * w)
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Reflect `v` in the plane normal to `d` (`c = d·d`).
fn reflect(v: Vec3, d: Vec3, c: f32) -> Vec3 {
    if c > 1.0e-20 {
        v - d * (2.0 * d.dot(v) / c)
    } else {
        v
    }
}

/// Stations along the path with rotation-minimising frames, the root sunk into the body.
/// Stations with the rotation-minimising frame anchored at the root (`square = false`), or at the
/// station whose tangent lies most nearly square to the part's `x` axis and transported both ways
/// from it (`square = true`). A pendant ear's path leaves the skull along its own width (the fold
/// runs out sideways before the leaf hangs), so a frame set at the root has no width direction to
/// take from the part and the leaf would turn edge-on; anchored on the hang it keeps the width the
/// anatomy gave it and carries it round the fold.
fn stations_from(part: &Part, f: &Frame, count: usize, square: bool) -> Vec<Station> {
    let (ctrl, secs) = controls(part, f);
    let curve = Curve::new(&ctrl);
    let len = curve.length().max(MIN_SECTION);
    let m = count.max(3);
    let mut out: Vec<Station> = Vec::with_capacity(m + 1);
    let section_at = |param: f32| -> [f32; 2] {
        let i = (param.floor() as usize).min(secs.len() - 1);
        let j = (i + 1).min(secs.len() - 1);
        let w = (param - i as f32).clamp(0.0, 1.0);
        [secs[i][0] + (secs[j][0] - secs[i][0]) * w, secs[i][1] + (secs[j][1] - secs[i][1]) * w]
    };
    let delta = len / (4.0 * (m - 1) as f32);
    // A pendant ear with its outline (`Part::profile[3..7]`): the stations crowd toward both ends
    // (the fold at the root, the lobe closing round at the tip) and each takes its width from the
    // outline itself at its own share of the length, so the lobe is the designed curve, not a
    // polygon through the loft's few control points.
    let outline = (part.design == "pendant").then(|| Teardrop::from_slice(part.profile.get(3..).unwrap_or(&[]))).flatten();
    for k in 0..m {
        let v = k as f32 / (m - 1) as f32;
        let along = if outline.is_some() { v - PENDANT_END_CROWDING * (2.0 * PI * v).sin() / (2.0 * PI) } else { v };
        let s = len * along;
        let (p, param) = curve.at(s);
        let (a, _) = curve.at(s - delta);
        let (b, _) = curve.at(s + delta);
        let t = (b - a).try_normalize().unwrap_or(f.y);
        let sec = match outline {
            Some(o) => {
                // As the anatomy sizes the loft's own sections from it (`pendant_loft`).
                let w = o.width(along);
                [(part.size[0] * w).max(MIN_SECTION), (part.size[2] * (0.75 + 0.25 * w)).max(MIN_SECTION)]
            }
            None => section_at(param),
        };
        out.push(Station { p, t, n: Vec3::ZERO, b: Vec3::ZERO, sec, u: along });
    }
    // Initial frame from the part's axes, transported by double reflection.
    let k0 = if square { (0..m).min_by(|&a, &b| out[a].t.dot(f.x).abs().total_cmp(&out[b].t.dot(f.x).abs())).unwrap_or(0) } else { 0 };
    let t0 = out[k0].t;
    let n0 = (f.x - t0 * f.x.dot(t0)).try_normalize().unwrap_or_else(|| any_perpendicular(t0));
    let b0 = f.z - t0 * f.z.dot(t0) - n0 * f.z.dot(n0);
    let b0 = b0.try_normalize().unwrap_or_else(|| t0.cross(n0).normalize_or_zero());
    out[k0].n = n0;
    out[k0].b = b0;
    let transport = |out: &mut Vec<Station>, k: usize, j: usize| {
        let (x0, x1) = (out[k].p, out[j].p);
        let v1 = x1 - x0;
        let c1 = v1.dot(v1);
        let (nl, bl, tl) = (reflect(out[k].n, v1, c1), reflect(out[k].b, v1, c1), reflect(out[k].t, v1, c1));
        let v2 = out[j].t - tl;
        let c2 = v2.dot(v2);
        let n = reflect(nl, v2, c2);
        let b = reflect(bl, v2, c2);
        let t = out[j].t;
        let n = (n - t * n.dot(t)).try_normalize().unwrap_or(out[k].n);
        let b = (b - t * b.dot(t) - n * b.dot(n)).try_normalize().unwrap_or(out[k].b);
        out[j].n = n;
        out[j].b = b;
    };
    for k in k0..m - 1 {
        transport(&mut out, k, k + 1);
    }
    for k in (1..=k0).rev() {
        transport(&mut out, k, k - 1);
    }
    // A short flared root: the first stations widen smoothly towards the base, so the shape
    // reads as growing out of the body rather than meeting it at a hard line.
    // A pendant ear's profile may set its own flare (`Part::profile[2]`, from `ear.base.burr`).
    // Such a root is a trumpet: longer, and thickening twice as much as it widens, so the leather
    // meets the skull at a shallow angle (a fillet) instead of standing on it as a plate.
    match part.profile.get(2) {
        Some(f) if part.design == "pendant" && f.is_finite() => {
            let flare = f.clamp(0.0, 2.0);
            for s in out.iter_mut() {
                let k = (1.0 - s.u / PENDANT_FLARE_SPAN).max(0.0).powi(3);
                s.sec = [s.sec[0] * (1.0 + flare * k), s.sec[1] * (1.0 + 2.0 * flare * k)];
            }
        }
        _ => {
            for s in out.iter_mut() {
                let k = (1.0 - s.u / ROOT_FLARE_SPAN).max(0.0);
                let f = 1.0 + ROOT_FLARE * k * k;
                s.sec = [s.sec[0] * f, s.sec[1] * f];
            }
        }
    }
    // Sink the root into the body along the path, with the flared root section.
    let root = out[0];
    let sink = (0.5 * root.sec[0].max(root.sec[1])).max(0.06 * len).min(0.3 * len);
    let mut sunk = root;
    sunk.p = root.p - root.t * sink;
    out.insert(0, sunk);
    out
}

/// Per-part constants of a profile.
struct Shape {
    profile: Profile,
    /// The broad dimension runs along the station's `n` (else along `b`).
    broad_n: bool,
    /// Sign of the thin axis that the cup's concave face looks along.
    sign: f32,
    /// Pendant profile: cup (bow over the broad width), rim exponent and edge curl.
    cup: f32,
    rim: f32,
    curl: f32,
    /// Pendant profile set from the face vocabulary (`Part::profile`): the pillow section's fullness
    /// (none: the profile's own section), the rim's roundness and the arch over the fold.
    fullness: Option<f32>,
    roundness: f32,
    arch: f32,
}

impl Shape {
    fn new(profile: Profile, st: &[Station]) -> Shape {
        let max_n = st.iter().map(|s| s.sec[0]).fold(0.0f32, f32::max);
        let max_b = st.iter().map(|s| s.sec[1]).fold(0.0f32, f32::max);
        let broad_n = max_n >= max_b;
        let thin = if broad_n { st[0].b } else { st[0].n };
        let sign = match profile {
            // A hanging ear cups toward the head: its concave face looks at the midline.
            // Judged down the hang (past the fold at the root, where the leaf lies flat).
            Profile::Pendant => {
                let mid = &st[(2 * st.len()) / 3];
                let thin = if broad_n { mid.b } else { mid.n };
                let medial = Vec3::new(-st[0].p.x, 0.0, 0.0);
                if thin.dot(medial) >= 0.0 {
                    1.0
                } else {
                    -1.0
                }
            }
            // A lobe's edges curl toward the body under it (its thin axis starts out of the surface).
            Profile::Lobe => -1.0,
            // The concave face looks forward (+Z, the creature's front), which mirroring keeps.
            _ => {
                if thin.z >= 0.0 {
                    1.0
                } else {
                    -1.0
                }
            }
        };
        Shape { profile, broad_n, sign, cup: PENDANT_CUP, rim: PENDANT_RIM, curl: 0.0, fullness: None, roundness: 0.5, arch: 0.0 }
    }

    /// The pendant profile's face-vocabulary values, carried in the loft part's parameters offset so
    /// that `0` keeps the profile's own: `params[0] = 1 + cup`, `params[1] = 1 + rim roundness`
    /// (`0 thin .. 1 round`, exponent `1.2 - roundness`), `params[2] = 2 + curl`.
    fn with_part(mut self, part: &Part) -> Shape {
        let q = |k: usize, off: f32| (part.params[k].is_finite() && part.params[k] >= 0.5).then(|| part.params[k] - off);
        if let Some(c) = q(0, 1.0) {
            self.cup = c.clamp(0.0, 1.0);
        }
        if let Some(r) = q(1, 1.0) {
            self.roundness = r.clamp(0.0, 1.0);
            self.rim = 1.2 - self.roundness;
        }
        if let Some(c) = q(2, 2.0) {
            self.curl = c.clamp(-1.0, 1.0);
        }
        if self.profile == Profile::Pendant {
            let at = |k: usize| part.profile.get(k).copied().filter(|v| v.is_finite());
            self.fullness = at(0).filter(|f| *f >= 0.0).map(|f| f.clamp(0.0, 1.0));
            self.arch = at(1).map_or(0.0, |a| a.clamp(0.0, 1.0));
        }
        self
    }

    /// Offset of profile angle `phi` along `(n, b)` at a station.
    fn offset(&self, st: &Station, phi: f32) -> (f32, f32) {
        let (c, s) = (phi.cos(), phi.sin());
        let (a, b) = (st.sec[0], st.sec[1]);
        let (broad, thin) = if self.broad_n { (a, b) } else { (b, a) };
        let place = |u: f32, v: f32| if self.broad_n { (u, self.sign * v) } else { (self.sign * v, u) };
        match self.profile {
            Profile::Ellipse => (a * c, b * s),
            Profile::Ridged => {
                let r = (RIDGES as f32 * 2.0 * PI * st.u).cos().max(0.0).powi(6) * (1.0 - st.u).max(0.0).sqrt();
                let k = 1.0 + 0.08 * r;
                (a * k * c, b * k * s)
            }
            Profile::Cup => {
                let thick = thin.max(0.14 * broad).min(0.6 * broad);
                let w = (PI * st.u).sin().max(0.0).powf(0.7);
                let bow = 0.4 * broad * w;
                place(broad * c, bow * (c * c - 0.5) + thick * s)
            }
            Profile::Blade => {
                let taper = 1.0 - 0.4 * st.u * st.u;
                let thick = thin.max(0.08 * broad);
                place(broad * taper * c, thick * taper * s * s.abs().sqrt())
            }
            Profile::Lens => {
                let thick = thin.max(0.2 * broad).min(0.45 * broad);
                place(broad * c, thick * s)
            }
            Profile::Pendant => {
                // Real volume (at least a fifth of the width), a soft rounded rim (the thickness
                // rises fast off the edge) and a gentle cup over the middle of the hang. The face
                // vocabulary may set the cup, the rim's roundness and an edge curl.
                let thick = thin.max(0.2 * broad).min(0.6 * broad);
                let w = (PI * st.u).sin().max(0.0).powf(0.7);
                let curl = self.curl * 0.25 * broad * w * c.abs().powi(6);
                match self.fullness {
                    None => {
                        let bow = self.cup * broad * w;
                        let rim = s.signum() * s.abs().powf(self.rim);
                        place(broad * c, bow * (c * c - 0.5) + curl + thick * rim)
                    }
                    // A pillow: the half-thickness across the width is `(1 - |c|^p)^(1/r)`, so the
                    // faces are convex and thin toward the rim (`p` 2: a lens, larger: fuller) and
                    // the rim rolls round (`r` 2: a round edge, larger: a blunter roll, smaller: a
                    // sharper lens edge). The mid-surface bows by the cup down the hang and by the
                    // arch over the fold, where it turns the leather down either side: the top of
                    // the ear reads as an oval arch rather than the flat top of a bent board.
                    Some(f) => {
                        let p = 2.0 + 3.0 * f;
                        let r = 1.4 + 1.6 * self.roundness;
                        let h = (1.0 - c.abs().powf(p)).max(0.0).powf(1.0 / r);
                        let arch_w = 1.0 - smoothstep(0.1, 0.5, st.u);
                        let bow = broad * (self.cup * w + self.arch * arch_w);
                        place(broad * c, bow * (c * c - 0.5) + curl + thick * s.signum() * h)
                    }
                }
            }
            Profile::Lobe => {
                let thick = thin.max(0.2 * broad).min(0.6 * broad);
                let curl = 0.12 * broad * (PI * st.u).sin().max(0.0);
                place(broad * c, curl * (c * c - 0.5) + thick * s.signum() * s.abs().powf(0.75))
            }
        }
    }
}

fn ring(b: &mut Builder, shape: &Shape, st: &Station, center: Vec3, scale: f32, segs: usize) -> Vec<u32> {
    let mut row: Vec<u32> = (0..segs)
        .map(|j| {
            let phi = 2.0 * PI * j as f32 / segs as f32;
            let (du, dv) = shape.offset(st, phi);
            b.point(center + st.n * (du * scale) + st.b * (dv * scale))
        })
        .collect();
    row.push(row[0]);
    row
}

/// The surface a part grows out of, as a signed distance in model space (negative inside).
pub(crate) type Host<'a> = &'a dyn Fn(Vec3) -> f32;

/// A swept solid (loft or clump) as patch rows: root pole, root cap, wall, tip cap, tip pole.
fn sweep(part: &Part, quality: MeshQuality, host: Option<Host>) -> Builder {
    let f = frame(part);
    let profile = profile_of(part);
    let (mut count, mut segs, caps) = resolution(quality);
    if profile == Profile::Ridged {
        count = count.max(RIDGES * (count / 4).max(3) + 1);
    }
    // A pendant ear turns through its fold and is the head's largest shape: twice the stations
    // along it, so the fold's roll and the lobe's outline stay round,
    // and twice the segments round it, so its rim rolls round instead of reading as a cut band.
    if profile == Profile::Pendant {
        count *= 2;
        segs *= 2;
    }
    let st = stations_from(part, &f, count, profile == Profile::Pendant);
    let shape = Shape::new(profile, &st).with_part(part);
    let mut b = Builder::default();
    let mut rows: Vec<Vec<u32>> = Vec::new();
    let cap_len = |s: &Station| 0.6 * (s.sec[0] * s.sec[1]).sqrt();
    // Root cap (pole first).
    let first = st[0];
    let e0 = cap_len(&first);
    rows.push(vec![b.point(first.p - first.t * e0); segs + 1]);
    for j in (1..caps).rev() {
        let th = 0.5 * PI * j as f32 / caps as f32;
        rows.push(ring(&mut b, &shape, &first, first.p - first.t * (e0 * th.sin()), th.cos(), segs));
    }
    for s in &st {
        rows.push(ring(&mut b, &shape, s, s.p, 1.0, segs));
    }
    let last = st[st.len() - 1];
    let e1 = cap_len(&last);
    for j in 1..caps {
        let th = 0.5 * PI * j as f32 / caps as f32;
        rows.push(ring(&mut b, &shape, &last, last.p + last.t * (e1 * th.sin()), th.cos(), segs));
    }
    rows.push(vec![b.point(last.p + last.t * e1); segs + 1]);
    if let (Some(host), Profile::Pendant) = (host, profile) {
        fillet_root(&mut b, &rows, &st, caps, host);
    }

    let zone = zone_or(part, if part.kind == PartKind::Clump { "mane" } else { "feature" });
    if matches!(profile, Profile::Cup | Profile::Pendant) && zone.starts_with("ear") {
        // The concave face (profile angles 0..π) is the inner ear.
        let half = segs / 2;
        let inner: Vec<Vec<u32>> = rows.iter().map(|r| r[..=half].to_vec()).collect();
        let outer: Vec<Vec<u32>> = rows.iter().map(|r| r[half..].to_vec()).collect();
        b.patch(inner, 0, "ear_inner");
        b.patch(outer, 0, &zone);
    } else {
        b.patch(rows, 0, &zone);
    }
    b
}

/// The pendant ear's fillet radius over the root station's broad half-width.
const PENDANT_FILLET: f32 = 0.45;
/// Share of the ear's length, from its root, that the fillet may reach.
const PENDANT_FILLET_REACH: f32 = 0.45;

/// Blends a pendant ear's root into the surface it grows from: every wall vertex near the root is
/// moved out along its normal by the deficit of the polynomial smooth minimum of the ear and the
/// host (radius `k`, `PENDANT_FILLET` of the root's half-width) at the host's distance there, to
/// first order the smooth union's surface. The ear stays its own closed surface, but where it meets
/// the head its wall now turns into the head's surface through a concave fillet tangent to it,
/// instead of standing on it in a crease. Nothing beyond the root's share of the length moves (a lobe lying near the cheek is not glued to it).
fn fillet_root(b: &mut Builder, rows: &[Vec<u32>], st: &[Station], caps: usize, host: Host) {
    let root = st[1];
    let k = PENDANT_FILLET * root.sec[0].max(root.sec[1]).max(MIN_SECTION);
    // The root cap and the sunk ring go under the host's surface along its inward normal: sunk
    // along the path alone, a root leaving the skull nearly along its surface (the fold runs out
    // sideways) left the cap's pole standing out of the head as a spike.
    let margin = k;
    let e = 0.05 * k;
    for row in &rows[..=caps.min(rows.len() - 1)] {
        for &j in row {
            let p = b.pts[j as usize];
            let d = host(p);
            if d > -margin {
                let g = Vec3::new(
                    host(p + Vec3::X * e) - host(p - Vec3::X * e),
                    host(p + Vec3::Y * e) - host(p - Vec3::Y * e),
                    host(p + Vec3::Z * e) - host(p - Vec3::Z * e),
                );
                if let Some(g) = g.try_normalize() {
                    b.pts[j as usize] = p - g * (d + margin);
                }
            }
        }
    }
    let len: f32 = st.windows(2).map(|w| (w[1].p - w[0].p).length()).sum();
    let reach = PENDANT_FILLET_REACH * len;
    let pts = b.pts.clone();
    let n_rows = rows.len();
    let mut moved: Vec<Option<Vec3>> = vec![None; pts.len()];
    for r in (caps + 1)..n_rows - 1 {
        let segs = rows[r].len() - 1;
        for c in 0..segs {
            let i = rows[r][c] as usize;
            let p = pts[i];
            if moved[i].is_some() || (p - root.p).length() > reach {
                continue;
            }
            // The wall's normal from its neighbours along and round, turned away from the axis.
            let along = pts[rows[r + 1][c] as usize] - pts[rows[r - 1][c] as usize];
            let round = pts[rows[r][(c + 1) % segs] as usize] - pts[rows[r][(c + segs - 1) % segs] as usize];
            let Some(mut n) = along.cross(round).try_normalize() else { continue };
            let centre = rows[r][..segs].iter().map(|&j| pts[j as usize]).sum::<Vec3>() / segs as f32;
            if n.dot(p - centre) < 0.0 {
                n = -n;
            }
            // The smooth minimum's deficit at the host's distance `d`: `k/4 h^2` with
            // `h = (k - d)/k`, held at `k/4` inside the host (where the wall is hidden) so the move
            // is continuous across the junction and ends tangent to the host at `d = k`.
            let h = ((k - host(p)) / k).clamp(0.0, 1.0);
            let up = 0.25 * k * h * h;
            // Fade the move out toward the edge of the reach, so the fillet has no edge of its own.
            let fade = 1.0 - smoothstep(0.7 * reach, reach, (p - root.p).length());
            moved[i] = Some(p + n * (up * fade));
        }
    }
    for (i, m) in moved.into_iter().enumerate() {
        if let Some(q) = m {
            b.pts[i] = q;
        }
    }
    // The trumpet's rings crowd on the inside of the fold's turn and can cross there, which folds
    // the wall into a small spike where the root leaves the head: relax the root's wall (each
    // vertex toward the mean of its four neighbours, fading out over the reach) until it lies
    // smooth. Taubin's pair of steps keeps the root's volume.
    for _ in 0..PENDANT_ROOT_RELAX {
        for factor in [0.5f32, -0.53] {
            let pts = b.pts.clone();
            for r in (caps + 1)..n_rows - 1 {
                let segs = rows[r].len() - 1;
                for c in 0..segs {
                    let i = rows[r][c] as usize;
                    let p = pts[i];
                    let w = 1.0 - smoothstep(0.7 * reach, reach, (p - root.p).length());
                    if w <= 0.0 {
                        continue;
                    }
                    let mean = (pts[rows[r - 1][c] as usize]
                        + pts[rows[r + 1][c] as usize]
                        + pts[rows[r][(c + 1) % segs] as usize]
                        + pts[rows[r][(c + segs - 1) % segs] as usize])
                        * 0.25;
                    b.pts[i] = p + (mean - p) * (factor * w);
                }
            }
        }
    }
}

/// Rounds of relaxation of a pendant ear's root wall.
const PENDANT_ROOT_RELAX: usize = 24;

/// A lofted ear, horn, crest, plume or tail.
pub(crate) fn loft(part: &Part, quality: MeshQuality) -> Builder {
    sweep(part, quality, None)
}

/// A lofted part growing out of `host`: a pendant ear's root is filleted into it.
pub(crate) fn loft_on(part: &Part, quality: MeshQuality, host: Option<Host>) -> Builder {
    sweep(part, quality, host)
}

/// A fur clump: a tapered, slightly curved lens-section strip along the path.
pub(crate) fn clump(part: &Part, quality: MeshQuality) -> Builder {
    sweep(part, quality, None)
}

/// Foot design families.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Foot {
    Paw,
    Hoof,
    Paddle,
}

/// Rings between the poles and segments around a foot cage, per quality.
fn foot_resolution(quality: MeshQuality) -> (usize, usize) {
    match quality {
        MeshQuality::Low => (6, 24),
        MeshQuality::Medium => (8, 32),
        MeshQuality::High => (10, 48),
    }
}

fn wrap_angle(a: f32) -> f32 {
    let mut a = a % (2.0 * PI);
    if a > PI {
        a -= 2.0 * PI;
    } else if a < -PI {
        a += 2.0 * PI;
    }
    a
}

/// A small fixed-topology foot: stacked rings from a sole pole to a top pole around the part's
/// +Z, the outline shaped by the design (`paw`: rounded pad with toe lobes; `hoof`: a wall with
/// a cloven front and a coronet band; `paddle`: a wide webbed flat paddle). `params[0]` is the
/// toe count (default 4 for paws, 5 for paddles), `params[1]` the toe splay `0..1`. The whole
/// foot is lifted or lowered so that its lowest point is at `y = 0`.
pub(crate) fn foot_cage(part: &Part, quality: MeshQuality) -> Builder {
    if part.design == "toe" {
        return rounded_lobe(part, quality, 0.0, "foot");
    }
    let f = frame(part);
    let design = match part.design.as_str() {
        "hoof" | "cloven" => Foot::Hoof,
        "paddle" | "web" | "webbed" => Foot::Paddle,
        _ => Foot::Paw,
    };
    let (rings, segs) = foot_resolution(quality);
    // Anatomy sizes every cage for its own foot (a paddle is already a wide flat fan).
    let (sx, sy, sz) = (part.size[0].max(MIN_SECTION), part.size[1].max(MIN_SECTION), part.size[2].max(MIN_SECTION));
    let default_toes = if design == Foot::Paddle { 5.0 } else { 4.0 };
    let toes = if part.params[0].is_finite() && part.params[0] >= 2.0 { part.params[0].round().min(6.0) } else { default_toes } as usize;
    let splay = if part.params[1].is_finite() { part.params[1].clamp(0.0, 1.0) } else { 0.5 };
    let spread = 0.5 * PI * (0.45 + 0.25 * splay);
    let lobe_w = (2.0 * spread / toes as f32) * 0.45;
    let lobes = |th: f32| -> f32 {
        (0..toes)
            .map(|i| {
                let c = -spread + 2.0 * spread * i as f32 / (toes - 1).max(1) as f32;
                let d = wrap_angle(th - c) / lobe_w;
                (-d * d).exp()
            })
            .sum::<f32>()
            .min(1.2)
    };
    // Outline radius at angle `th` from the front (+Y towards +X) and height fraction `h`.
    let outline = |th: f32, h: f32| -> f32 {
        let (s, c) = (th.sin(), th.cos());
        let ell = sx * sy / ((sy * s).powi(2) + (sx * c).powi(2)).sqrt().max(1.0e-12);
        match design {
            Foot::Paw => ell * (1.0 + 0.16 * lobes(th) * (1.0 - h)),
            Foot::Paddle => ell * (1.0 + 0.1 * lobes(th)),
            Foot::Hoof => {
                let d = wrap_angle(th) / 0.2;
                let cleft = 0.3 * (-d * d).exp() * (1.0 - ((h - 0.55) / 0.3).clamp(0.0, 1.0));
                let coronet = 0.07 * (-((h - 0.78) / 0.08).powi(2)).exp();
                ell * (1.0 - 0.22 * h) * (1.0 - cleft + coronet)
            }
        }
    };
    // Profile of the stack: flat sole, rounded top.
    let radial = |h: f32| -> f32 {
        let q = (2.0 * h - 1.0).abs();
        let p = if h < 0.5 {
            if design == Foot::Hoof {
                8.0
            } else {
                4.0
            }
        } else if design == Foot::Paddle {
            4.0
        } else {
            2.2
        };
        (1.0 - q.powf(p)).max(0.0).powf(1.0 / p)
    };
    let mut b = Builder::default();
    let bottom = b.point(f.c - f.z * sz);
    let mut rows: Vec<Vec<u32>> = vec![vec![bottom; segs + 1]];
    let mut heights = vec![0.0f32];
    for k in 1..rings {
        let h = k as f32 / rings as f32;
        let zc = f.c + f.z * (sz * (2.0 * h - 1.0));
        let s = radial(h);
        let mut row: Vec<u32> = (0..segs)
            .map(|j| {
                let th = 2.0 * PI * j as f32 / segs as f32;
                let dir = f.y * th.cos() + f.x * th.sin();
                b.point(zc + dir * (outline(th, h) * s))
            })
            .collect();
        row.push(row[0]);
        rows.push(row);
        heights.push(h);
    }
    let top = b.point(f.c + f.z * sz);
    rows.push(vec![top; segs + 1]);
    heights.push(1.0);
    // Lowest point on the ground.
    let low = b.pts.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    if low.is_finite() {
        for p in b.pts.iter_mut() {
            p.y -= low;
        }
        // Points exactly at the minimum land exactly on 0.
        for p in b.pts.iter_mut() {
            if p.y < 0.0 {
                p.y = 0.0;
            }
        }
    }
    let split = heights.iter().position(|h| *h >= 0.3).unwrap_or(1).max(1);
    match design {
        Foot::Paw => {
            b.patch(rows[..=split].to_vec(), 0, "pad");
            b.patch(rows[split..].to_vec(), 0, &zone_or(part, "foot"));
        }
        Foot::Hoof => {
            let sole = 1.min(rows.len() - 1);
            let zone = zone_or(part, "hoof");
            b.patch(rows[..=sole].to_vec(), 1, &zone);
            b.patch(rows[sole..].to_vec(), 0, &zone);
        }
        Foot::Paddle => b.patch(rows, 0, &zone_or(part, "web")),
    }
    b
}

/// A rounded lobe: a closed ellipsoid with semi-axes `size` along the part's X, Y and Z, its
/// underside flattened by `flat` (0 a full ellipsoid, toward 1 a flatter sole). Toe lobes stand on
/// a paw (left where anatomy put them, not grounded); oval nails are small ones.
pub(crate) fn rounded_lobe(part: &Part, quality: MeshQuality, flat: f32, zone: &str) -> Builder {
    let f = frame(part);
    let (rings, segs) = foot_resolution(quality);
    let (sx, sy, sz) = (part.size[0].max(MIN_SECTION), part.size[1].max(MIN_SECTION), part.size[2].max(MIN_SECTION));
    let mut b = Builder::default();
    let bottom = b.point(f.c - f.z * (sz * (1.0 - 0.5 * flat)));
    let mut rows: Vec<Vec<u32>> = vec![vec![bottom; segs + 1]];
    for k in 1..rings {
        // Polar angle from the bottom pole to the top pole.
        let th = PI * k as f32 / rings as f32;
        let (r, h) = (th.sin(), -th.cos());
        let h = if h < 0.0 { h * (1.0 - 0.5 * flat) } else { h };
        let mut row: Vec<u32> = (0..segs)
            .map(|j| {
                let a = 2.0 * PI * j as f32 / segs as f32;
                b.point(f.c + f.y * (sy * r * a.cos()) + f.x * (sx * r * a.sin()) + f.z * (sz * h))
            })
            .collect();
        row.push(row[0]);
        rows.push(row);
    }
    let top = b.point(f.c + f.z * sz);
    rows.push(vec![top; segs + 1]);
    b.patch(rows, 0, &zone_or(part, zone));
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pendant(profile: Vec<f32>) -> Part {
        Part {
            name: "loft".into(),
            kind: PartKind::Loft,
            segment: 0,
            center: [0.1, 0.4, 0.0],
            axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            size: [0.05, 0.1, 0.01],
            tissue: thrum_gen_core::Tissue::Cartilage,
            zone: "ear_outer".into(),
            params: [1.3, 1.5, 0.0, 1.0],
            design: "pendant".into(),
            path: vec![[0.05, 0.5, 0.0], [0.1, 0.52, 0.0], [0.12, 0.45, 0.0], [0.13, 0.35, 0.0], [0.13, 0.28, 0.0]],
            sections: vec![[0.02, 0.012], [0.035, 0.012], [0.05, 0.012], [0.05, 0.011], [0.0001, 0.009]],
            profile,
        }
    }

    /// Half-thickness of a station's ring (around its mid-surface) at the broad offsets `c`.
    fn half_thickness(shape: &Shape, st: &Station, segs: usize) -> Vec<(f32, f32)> {
        (0..segs / 2)
            .map(|j| {
                let phi = 2.0 * PI * j as f32 / segs as f32;
                let (a, b) = shape.offset(st, phi);
                let (c, d) = shape.offset(st, -phi);
                let (u, v, w) = if shape.broad_n { (a, b, d) } else { (b, a, c) };
                (u, 0.5 * (v - w).abs())
            })
            .collect()
    }

    #[test]
    fn the_pillow_ear_thins_from_its_middle_to_a_closed_round_rim_and_the_lens_more_than_the_pillow() {
        let rim_share = |fullness: f32| {
            let part = pendant(vec![fullness, 0.0, 0.3]);
            let st = stations_from(&part, &frame(&part), 16, true);
            let shape = Shape::new(Profile::Pendant, &st).with_part(&part);
            assert_eq!(shape.fullness, Some(fullness));
            let mid = st[st.len() / 2];
            let ht = half_thickness(&shape, &mid, 64);
            // From the rim (j = 0) to the middle (j = segs/4) the half-thickness only grows.
            for w in ht[..=16].windows(2) {
                assert!(w[1].1 >= w[0].1 - 1e-6, "the leather thins toward the rim: {ht:?}");
            }
            assert!(ht[0].1 < 1e-6, "the rim closes: {}", ht[0].1);
            // The thickness 85 % of the way to the rim, over the middle's.
            let broad = ht[0].0.abs();
            let near = ht[..=16].iter().min_by(|a, b| (a.0.abs() - 0.85 * broad).abs().total_cmp(&(b.0.abs() - 0.85 * broad).abs())).unwrap();
            near.1 / ht[16].1
        };
        let (lens, pillow) = (rim_share(0.0), rim_share(1.0));
        assert!(lens < pillow, "a fuller section keeps more thickness toward the rim: {lens} vs {pillow}");
        assert!(pillow < 0.95, "even a full pillow thins at its rim: {pillow}");
    }

    #[test]
    fn a_pendant_ear_without_profile_values_keeps_its_own_section() {
        let part = pendant(Vec::new());
        let st = stations_from(&part, &frame(&part), 16, true);
        let shape = Shape::new(Profile::Pendant, &st).with_part(&part);
        assert_eq!(shape.fullness, None);
        assert_eq!(shape.arch, 0.0);
    }

    #[test]
    fn the_arch_turns_the_leather_down_either_side_of_the_fold_and_fades_down_the_hang() {
        let bow_at = |arch: f32, k: usize| {
            let part = pendant(vec![0.3, arch, 0.3]);
            let st = stations_from(&part, &frame(&part), 16, true);
            let shape = Shape { cup: 0.0, ..Shape::new(Profile::Pendant, &st).with_part(&part) };
            let s = st[k];
            // Mid-surface offset of the rim against the middle, along the thin axis.
            let thin = |phi: f32| {
                let (a, b) = shape.offset(&s, phi);
                if shape.broad_n {
                    b
                } else {
                    a
                }
            };
            (thin(0.0) - 0.5 * (thin(0.5 * PI) + thin(-0.5 * PI))).abs()
        };
        assert!(bow_at(0.0, 3) < 1e-6);
        assert!(bow_at(0.5, 3) > 1e-4, "the arch bows the fold");
        assert!(bow_at(0.5, 14) < 1e-6, "and is gone down the hang");
    }

    #[test]
    fn catmull_rom_passes_through_its_control_points() {
        let (a, b, c, d) = (Vec3::ZERO, Vec3::X, Vec3::new(2.0, 1.0, 0.0), Vec3::new(3.0, 1.0, 1.0));
        assert!((catmull_rom(a, b, c, d, 0.0) - b).length() < 1.0e-6);
        assert!((catmull_rom(a, b, c, d, 1.0) - c).length() < 1.0e-6);
    }

    #[test]
    fn transported_frames_stay_orthonormal() {
        let part = Part {
            name: "loft".into(),
            kind: PartKind::Loft,
            segment: 0,
            center: [0.0, 0.5, 0.0],
            axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            size: [0.02, 0.05, 0.01],
            tissue: thrum_gen_core::Tissue::Keratin,
            zone: "horn".into(),
            params: [0.0; 4],
            design: "spiral".into(),
            path: vec![[0.0, 0.45, 0.0], [0.02, 0.5, 0.01], [0.03, 0.55, 0.04], [0.02, 0.58, 0.08]],
            sections: vec![[0.02, 0.02], [0.016, 0.016], [0.01, 0.01], [0.004, 0.004]],
            profile: Vec::new(),
        };
        let st = stations_from(&part, &frame(&part), 12, false);
        for s in &st {
            assert!((s.t.length() - 1.0).abs() < 1.0e-4 && (s.n.length() - 1.0).abs() < 1.0e-4 && (s.b.length() - 1.0).abs() < 1.0e-4);
            assert!(s.t.dot(s.n).abs() < 1.0e-3 && s.t.dot(s.b).abs() < 1.0e-3 && s.n.dot(s.b).abs() < 1.0e-3);
            assert!(s.p.is_finite());
        }
        // The root is sunk behind the first path point.
        assert!((st[0].p - Vec3::new(0.0, 0.45, 0.0)).dot(st[1].t) < 0.0);
    }
}
