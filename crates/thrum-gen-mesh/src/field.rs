//! The implicit field: one smooth swept volume per anatomy node plus the
//! masses bound to it, composed along the anatomy hierarchy.
//!
//! * A node's chain is resampled as one centripetal Catmull-Rom spine through
//!   its joints. Radii and section shapes are keyed at the joints and
//!   interpolated in arc length, so the silhouette flows through joints and
//!   never overshoots between them.
//! * Each spine piece has a shaped cross-section in the bone frame (separate
//!   dorsal and ventral half-heights, superellipse squareness, pinched edges)
//!   measured with a first-order gauge distance `(g - 1) / |∇g|`, which is
//!   exact on the surface and stays well-behaved for flat, square and pinched
//!   sections. Chain ends get rounded caps; a truncated chain ends in a stump.
//! * Masses are smooth-unioned into the node that owns them and, when they
//!   carry a second binding, into that node as well. Their blend radius depends
//!   on their tissue and on the art direction. Subtractive masses carve.
//! * A node is smooth-unioned only with its parent (radius = the node's
//!   `blend` scaled for its tissue, faded out away from the attachment point).
//!   Every other pair of nodes meets with a plain union, so siblings never web.

use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, MeshQuality, NodeCategory, SectionShape, Side, StructureKind, Tissue};

/// Spine pieces per anatomy segment.
pub(crate) const SUBSTEPS: usize = 6;
/// Smallest radius any primitive is allowed to have, in metres.
pub(crate) const MIN_RADIUS: f32 = 1.0e-4;
/// Minimum section thickness, in grid cells, enforced by thin-feature stabilisation.
pub const THIN_FEATURE_CELLS: f32 = 1.6;
/// Cap length of a truncated chain relative to its section size.
const STUMP_CAP: f32 = 0.35;
/// Grid vertex budget used when choosing the cell size.
const CELL_BUDGET: f32 = 6.0e6;
/// Largest accepted pinch: the narrowed width never drops below 15% of the section width.
const MAX_PINCH: f32 = 0.85;

/// Polynomial smooth minimum with blend radius `k`. Equals `min(a, b)` when
/// `|a - b| >= k`; otherwise it is lower by at most `k / 4`.
pub fn smooth_min(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 || !k.is_finite() {
        return a.min(b);
    }
    let d = (a - b).abs();
    if d.is_nan() || d >= k {
        return a.min(b);
    }
    let h = (k - d) / k;
    a.min(b) - h * h * k * 0.25
}

/// First-order distance to an axis-aligned ellipsoid with semi-axes `r`
/// (exact on the surface and along the axes, negative inside).
pub(crate) fn ellipsoid_distance(q: Vec3, r: Vec3) -> f32 {
    let k0 = (q / r).length();
    let k1 = (q / (r * r)).length();
    if k1 < 1.0e-20 {
        return -r.min_element();
    }
    k0 * (k0 - 1.0) / k1
}

pub(crate) fn aabb_distance(p: Vec3, lo: Vec3, hi: Vec3) -> f32 {
    (lo - p).max(p - hi).max(Vec3::ZERO).length()
}

pub(crate) fn any_perpendicular(d: Vec3) -> Vec3 {
    let a = if d.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    d.cross(a).try_normalize().unwrap_or(Vec3::Z)
}

fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

fn finite3(a: [f32; 3]) -> bool {
    a.iter().all(|v| v.is_finite())
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Sanitised cross-section shape (docs/organism.md, section 3.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shape {
    pub dorsal: f32,
    pub ventral: f32,
    pub square: f32,
    pub pinch_top: f32,
    pub pinch_bottom: f32,
}

impl Shape {
    pub const DEFAULT: Shape = Shape { dorsal: 1.0, ventral: 1.0, square: 0.0, pinch_top: 0.0, pinch_bottom: 0.0 };

    pub fn from_section(s: &SectionShape) -> Shape {
        let f = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Shape {
            dorsal: f(s.dorsal, 0.05, 4.0, 1.0),
            ventral: f(s.ventral, 0.05, 4.0, 1.0),
            square: f(s.square, 0.0, 1.0, 0.0),
            pinch_top: f(s.pinch_top, 0.0, MAX_PINCH, 0.0),
            pinch_bottom: f(s.pinch_bottom, 0.0, MAX_PINCH, 0.0),
        }
    }

    pub fn lerp(a: Shape, b: Shape, t: f32) -> Shape {
        if a == b {
            return a;
        }
        Shape {
            dorsal: lerp(a.dorsal, b.dorsal, t),
            ventral: lerp(a.ventral, b.ventral, t),
            square: lerp(a.square, b.square, t),
            pinch_top: lerp(a.pinch_top, b.pinch_top, t),
            pinch_bottom: lerp(a.pinch_bottom, b.pinch_bottom, t),
        }
    }

    fn is_default(&self) -> bool {
        *self == Shape::DEFAULT
    }

    /// Largest multiplier of the half-height.
    fn height_scale(&self) -> f32 {
        self.dorsal.max(self.ventral)
    }

    /// Mean multiplier of the half-height.
    fn mean_height(&self) -> f32 {
        if self.dorsal == self.ventral {
            self.dorsal
        } else {
            0.5 * (self.dorsal + self.ventral)
        }
    }
}

/// First-order distance to a shaped section swept along local Y and capped by
/// a half-ellipsoid of semi-axis `cap` (local coordinates: `x` across, `y`
/// beyond the end of the piece, `z` up).
///
/// The shape is the unit level set of a gauge `g` that is homogeneous of
/// degree one, so every ray from the axis meets the surface exactly once and
/// `(g - 1) / |∇g|` is exact on the surface. `|∇g|` never vanishes away from
/// the axis because `∇g · q = g` (Euler), which keeps the gradient usable for
/// projection and normals for every combination of parameters. The pinch
/// factor depends only on the direction from the axis; its own derivative is
/// left out of `|∇g|`, which changes the magnitude slightly near pinched edges
/// but never the zero set.
fn shaped_distance(x: f32, y: f32, z: f32, rx: f32, rz: f32, cap: f32, shape: &Shape, floor: f32) -> f32 {
    let (rzs, pinch) = if z >= 0.0 { ((rz * shape.dorsal).max(floor), shape.pinch_top) } else { ((rz * shape.ventral).max(floor), shape.pinch_bottom) };
    let rx = rx.max(floor);
    let xn = x / rx;
    let zn = z / rzs;
    let yn = y / cap;
    let s2 = xn * xn + zn * zn;
    let w = if pinch > 0.0 && s2 > 1.0e-30 { 1.0 - pinch * zn * zn / s2 } else { 1.0 };
    let xw = xn / w;
    let (gs, dgx, dgz) = if shape.square <= 0.0 {
        let g = (xw * xw + zn * zn).sqrt();
        if g > 0.0 {
            (g, xw.abs() / g, zn.abs() / g)
        } else {
            (0.0, 0.0, 0.0)
        }
    } else {
        let n = 2.0 + 6.0 * shape.square;
        let ax = xw.abs();
        let az = zn.abs();
        let m = ax.max(az);
        if m > 0.0 {
            let s = (ax / m).powf(n) + (az / m).powf(n);
            let g = m * s.powf(1.0 / n);
            (g, (ax / g).min(1.0).powf(n - 1.0), (az / g).min(1.0).powf(n - 1.0))
        } else {
            (0.0, 0.0, 0.0)
        }
    };
    let g = (gs * gs + yn * yn).sqrt();
    if !(g > 1.0e-12) {
        return -(rx * w).min(rzs).min(cap);
    }
    let gx = gs / g * dgx / (rx * w);
    let gz = gs / g * dgz / rzs;
    let gy = yn.abs() / (g * cap);
    let gl = (gx * gx + gy * gy + gz * gz).sqrt();
    if !(gl > 1.0e-20) {
        return -(rx * w).min(rzs).min(cap);
    }
    (g - 1.0) / gl
}

/// One straight piece of a resampled spine.
#[derive(Clone, Debug)]
pub(crate) struct SubSeg {
    pub a: Vec3,
    pub dir: Vec3,
    pub len: f32,
    /// Arc length of `a` along the node's spine.
    pub s0: f32,
    pub r0: [f32; 2],
    pub r1: [f32; 2],
    pub sh0: Shape,
    pub sh1: Shape,
    /// True when either end has a non-default shape.
    pub shaped: bool,
    /// Thin-feature minimum for shaped half-heights.
    pub floor: f32,
    /// Cap semi-axis along the spine used beyond the start / end of the piece.
    pub cap0: f32,
    pub cap1: f32,
    /// Section frame: `x` carries `radii[0]`, `z` carries `radii[1]`.
    pub x: Vec3,
    pub z: Vec3,
    /// UV frame: angle 0 along `seam_a`, the seam (angle ±π) on the hidden side.
    pub seam_a: Vec3,
    pub seam_b: Vec3,
    pub lo: Vec3,
    pub hi: Vec3,
}

impl SubSeg {
    fn distance(&self, p: Vec3) -> f32 {
        let q = p - self.a;
        let y = q.dot(self.dir);
        let (t, over, cap) = if self.len <= 1.0e-9 || y <= 0.0 {
            (0.0, y, self.cap0)
        } else if y >= self.len {
            (1.0, y - self.len, self.cap1)
        } else {
            (y / self.len, 0.0, self.cap0)
        };
        let rx = self.r0[0] + (self.r1[0] - self.r0[0]) * t;
        let rz = self.r0[1] + (self.r1[1] - self.r0[1]) * t;
        let w = q - self.dir * (t * self.len);
        if !self.shaped {
            let local = Vec3::new(w.dot(self.x), over, w.dot(self.z));
            return ellipsoid_distance(local, Vec3::new(rx, cap, rz));
        }
        let shape = Shape::lerp(self.sh0, self.sh1, t);
        shaped_distance(w.dot(self.x), over, w.dot(self.z), rx, rz, cap, &shape, self.floor)
    }

    pub(crate) fn radii_at(&self, t: f32) -> [f32; 2] {
        [self.r0[0] + (self.r1[0] - self.r0[0]) * t, self.r0[1] + (self.r1[1] - self.r0[1]) * t]
    }

    fn mean_height_at(&self, t: f32) -> f32 {
        Shape::lerp(self.sh0, self.sh1, t).mean_height()
    }
}

/// An ellipsoidal mass (docs/organism.md, section 3.2).
#[derive(Clone, Debug)]
pub(crate) struct MassField {
    pub c: Vec3,
    pub axes: [Vec3; 3],
    pub r: Vec3,
    /// Effective smooth-union radius (tissue and art direction applied).
    pub blend: f32,
    pub subtract: bool,
    pub lo: Vec3,
    pub hi: Vec3,
    /// Node owning the mass.
    pub owner: usize,
    /// Node of the second binding, when the mass is a bridge.
    pub other: Option<usize>,
    pub tissue: Tissue,
    pub zone: String,
}

impl MassField {
    fn distance(&self, p: Vec3) -> f32 {
        let q = p - self.c;
        let local = Vec3::new(q.dot(self.axes[0]), q.dot(self.axes[1]), q.dot(self.axes[2]));
        ellipsoid_distance(local, self.r)
    }
}

/// Short capsule that roots a child node inside its parent so the junction is
/// always connected.
#[derive(Clone, Debug)]
struct Stem {
    a: Vec3,
    b: Vec3,
    r: f32,
}

impl Stem {
    fn distance(&self, p: Vec3) -> f32 {
        let pa = p - self.a;
        let ba = self.b - self.a;
        let bb = ba.length_squared();
        let t = if bb > 0.0 { (pa.dot(ba) / bb).clamp(0.0, 1.0) } else { 0.0 };
        (pa - ba * t).length() - self.r
    }
}

/// Closest point on a node's spine.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AxisPoint {
    pub sub: usize,
    pub t: f32,
    /// Arc length along the spine.
    pub s: f32,
    /// The point lies beyond the spine's root or tip.
    pub beyond_end: bool,
}

/// Cylindrical coordinates of a point about a node's spine.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CylCoord {
    pub phi: f32,
    pub s: f32,
    pub rho: f32,
    pub r_local: f32,
    pub beyond_end: bool,
}

/// The primitive that dominates a point: a node's swept volume or one of its masses.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Dominant {
    pub node: usize,
    /// Index into `MeshField::masses` when a mass dominates.
    pub mass: Option<usize>,
    /// Arc-length fraction of the closest point on the node's spine.
    pub t: f32,
    /// Unit spine tangent (root to tip) at the closest point.
    pub tangent: Vec3,
    /// Section up direction at the closest point, used where the tangent is normal to the surface.
    pub up: Vec3,
}

#[derive(Clone, Debug)]
pub(crate) struct NodeField {
    pub subs: Vec<SubSeg>,
    pub length: f32,
    pub mean_radius: f32,
    stem: Option<Stem>,
    /// Masses blended into this node, as indices into `MeshField::masses`: its own masses in
    /// declaration order, then bridges owned by other nodes in graph order.
    pub masses: Vec<usize>,
    pub parent: Option<usize>,
    /// Effective smooth-union radius with the parent.
    pub blend: f32,
    root: Vec3,
    root_radius: f32,
    reach: f32,
    pub lo: Vec3,
    pub hi: Vec3,
    pub thickened: bool,
    pub tissue: Tissue,
    pub zone: String,
    pub kind: StructureKind,
}

impl NodeField {
    /// Distance to the swept volume and stem alone.
    fn spine(&self, p: Vec3) -> f32 {
        let mut best = f32::INFINITY;
        for s in &self.subs {
            if aabb_distance(p, s.lo, s.hi) > best.max(0.0) {
                continue;
            }
            let d = s.distance(p);
            if d < best {
                best = d;
            }
        }
        if let Some(st) = &self.stem {
            best = best.min(st.distance(p));
        }
        best
    }

    /// Weight of the parent blend at `p`: 1 near the attachment point, fading to 0.
    fn blend_weight(&self, p: Vec3) -> f32 {
        let d = (p - self.root).length();
        if d <= self.reach {
            1.0
        } else if d >= 2.0 * self.reach {
            0.0
        } else {
            let x = (d - self.reach) / self.reach;
            1.0 - x * x * (3.0 - 2.0 * x)
        }
    }

    pub(crate) fn axis_closest(&self, p: Vec3) -> AxisPoint {
        let mut best = AxisPoint { sub: 0, t: 0.0, s: 0.0, beyond_end: false };
        let mut best_d = f32::INFINITY;
        let last = self.subs.len().saturating_sub(1);
        for (i, s) in self.subs.iter().enumerate() {
            let q = p - s.a;
            let y = q.dot(s.dir);
            let t = if s.len > 1.0e-9 { (y / s.len).clamp(0.0, 1.0) } else { 0.0 };
            let d = (q - s.dir * (t * s.len)).length_squared();
            if d < best_d {
                best_d = d;
                let beyond = (i == 0 && y <= 0.0) || (i == last && (s.len <= 1.0e-9 || y >= s.len));
                best = AxisPoint { sub: i, t, s: s.s0 + t * s.len, beyond_end: beyond };
            }
        }
        best
    }

    /// Spine tangent at an axis point, blended with the neighbouring pieces so it turns smoothly.
    pub(crate) fn tangent_at(&self, ap: &AxisPoint) -> Vec3 {
        let k = ap.sub.min(self.subs.len().saturating_sub(1));
        let Some(s) = self.subs.get(k) else { return Vec3::Y };
        let d = if ap.t < 0.5 && k > 0 {
            let w = 0.5 - ap.t;
            s.dir * (1.0 - w) + self.subs[k - 1].dir * w
        } else if ap.t > 0.5 && k + 1 < self.subs.len() {
            let w = ap.t - 0.5;
            s.dir * (1.0 - w) + self.subs[k + 1].dir * w
        } else {
            s.dir
        };
        d.try_normalize().unwrap_or(s.dir)
    }

    pub(crate) fn cylinder(&self, p: Vec3) -> CylCoord {
        let ap = self.axis_closest(p);
        let s = &self.subs[ap.sub];
        let c = s.a + s.dir * (ap.t * s.len);
        let w = p - c;
        let wp = w - s.dir * w.dot(s.dir);
        let r = s.radii_at(ap.t);
        let mh = if s.shaped { s.mean_height_at(ap.t) } else { 1.0 };
        CylCoord { phi: wp.dot(s.seam_b).atan2(wp.dot(s.seam_a)), s: ap.s, rho: wp.length(), r_local: 0.5 * (r[0] + r[1] * mh), beyond_end: ap.beyond_end }
    }
}

/// Direction of the UV seam for a node (least visible side) and a fallback
/// used where the first is parallel to the spine's root.
fn seam_directions(node: &AnatomyNode) -> (Vec3, Vec3) {
    let sx = match node.side {
        Side::Left => 1.0,
        Side::Right => -1.0,
        Side::Center => 0.0,
    };
    let back = Vec3::new(0.0, 0.0, -1.0);
    match node.category {
        NodeCategory::Limb | NodeCategory::Sensory if sx != 0.0 => (Vec3::new(-sx, 0.0, 0.0), back),
        NodeCategory::Ornament => (Vec3::new(-0.5 * sx, -1.0, 0.0).normalize(), back),
        _ => (Vec3::new(0.0, -1.0, 0.0), back),
    }
}

/// Centripetal Catmull-Rom point between `p1` and `p2` (Barry-Goldman form).
fn catmull_rom(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, u: f32) -> Vec3 {
    let t0 = 0.0f32;
    let t1 = t0 + (p1 - p0).length().max(1.0e-6).sqrt();
    let t2 = t1 + (p2 - p1).length().max(1.0e-6).sqrt();
    let t3 = t2 + (p3 - p2).length().max(1.0e-6).sqrt();
    let t = t1 + (t2 - t1) * u;
    let a1 = p0 * ((t1 - t) / (t1 - t0)) + p1 * ((t - t0) / (t1 - t0));
    let a2 = p1 * ((t2 - t) / (t2 - t1)) + p2 * ((t - t1) / (t2 - t1));
    let a3 = p2 * ((t3 - t) / (t3 - t2)) + p3 * ((t - t2) / (t3 - t2));
    let b1 = a1 * ((t2 - t) / (t2 - t0)) + a2 * ((t - t0) / (t2 - t0));
    let b2 = a2 * ((t3 - t) / (t3 - t1)) + a3 * ((t - t1) / (t3 - t1));
    b1 * ((t2 - t) / (t2 - t1)) + b2 * ((t - t1) / (t2 - t1))
}

/// Fritsch-Carlson monotone cubic through `(xs, ys)`, evaluated at `x`.
struct MonotoneCubic {
    xs: Vec<f32>,
    ys: Vec<f32>,
    ms: Vec<f32>,
}

impl MonotoneCubic {
    fn new(xs: Vec<f32>, ys: Vec<f32>) -> Self {
        let n = xs.len();
        let mut ms = vec![0.0f32; n];
        if n >= 2 {
            let delta: Vec<f32> = (0..n - 1)
                .map(|i| {
                    let dx = xs[i + 1] - xs[i];
                    if dx > 1.0e-9 {
                        (ys[i + 1] - ys[i]) / dx
                    } else {
                        0.0
                    }
                })
                .collect();
            ms[0] = delta[0];
            ms[n - 1] = delta[n - 2];
            for i in 1..n - 1 {
                ms[i] = if delta[i - 1] * delta[i] <= 0.0 { 0.0 } else { 0.5 * (delta[i - 1] + delta[i]) };
            }
            for i in 0..n - 1 {
                if delta[i] == 0.0 {
                    ms[i] = 0.0;
                    ms[i + 1] = 0.0;
                    continue;
                }
                let a = ms[i] / delta[i];
                let b = ms[i + 1] / delta[i];
                let s = a * a + b * b;
                if s > 9.0 {
                    let tau = 3.0 / s.sqrt();
                    ms[i] = tau * a * delta[i];
                    ms[i + 1] = tau * b * delta[i];
                }
            }
        }
        MonotoneCubic { xs, ys, ms }
    }

    fn eval(&self, interval: usize, x: f32) -> f32 {
        let n = self.xs.len();
        if n < 2 {
            return self.ys.first().copied().unwrap_or(0.0);
        }
        let i = interval.min(n - 2);
        let h = self.xs[i + 1] - self.xs[i];
        if h <= 1.0e-9 {
            return self.ys[i];
        }
        let u = ((x - self.xs[i]) / h).clamp(0.0, 1.0);
        let u2 = u * u;
        let u3 = u2 * u;
        let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
        let h10 = u3 - 2.0 * u2 + u;
        let h01 = -2.0 * u3 + 3.0 * u2;
        let h11 = u3 - u2;
        h00 * self.ys[i] + h10 * h * self.ms[i] + h01 * self.ys[i + 1] + h11 * h * self.ms[i + 1]
    }
}

/// Art-direction values the surface reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SurfaceArt {
    /// `form.softness`: multiplier of soft-tissue blend radii.
    pub softness: f32,
    /// `form.mass_definition`: `0..1` muscle relief.
    pub mass_definition: f32,
    /// `form.edge`: `0..1` how crisp hard-tissue junctions stay.
    pub edge: f32,
}

impl SurfaceArt {
    pub fn from_graph(graph: &AnatomyGraph) -> SurfaceArt {
        let get = |key: &str, default: f32, lo: f32, hi: f32| {
            let v = graph.art_value(key, default);
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                default
            }
        };
        SurfaceArt {
            softness: get("form.softness", 1.0, 0.0, 8.0),
            mass_definition: get("form.mass_definition", 0.5, 0.0, 1.0),
            edge: get("form.edge", 0.5, 0.0, 1.0),
        }
    }

    /// Multiplier of a blend radius for a tissue: hard tissues keep a tight blend
    /// (crisp base); soft tissues follow `form.softness`, muscle also `form.mass_definition`.
    pub fn blend_scale(&self, tissue: Tissue) -> f32 {
        if tissue.is_hard() {
            lerp(0.4, 0.1, self.edge)
        } else if tissue == Tissue::Muscle {
            self.softness * lerp(1.25, 0.7, self.mass_definition)
        } else {
            self.softness
        }
    }
}

/// Default material zone of a node surface from its kind and the position along its chain.
pub(crate) fn default_zone(kind: StructureKind, t: f32) -> &'static str {
    match kind {
        StructureKind::Torso => "flank",
        StructureKind::Neck => "neck",
        StructureKind::Head | StructureKind::Brow => "face",
        StructureKind::Jaw => "muzzle",
        StructureKind::Limb => {
            if t < 0.5 {
                "limb_upper"
            } else if t < 0.9 {
                "limb_lower"
            } else {
                "foot"
            }
        }
        StructureKind::Digit => "foot",
        StructureKind::Tail => {
            if t < 0.85 {
                "tail"
            } else {
                "tail_tip"
            }
        }
        StructureKind::Ear => "ear_outer",
        StructureKind::Horn => "horn",
        StructureKind::Fin => "fin",
        StructureKind::Eye => "eye",
        StructureKind::Eyelid => "eyelid",
    }
}

/// True for the name of a fur tuft mass (`tuft.<row>.<k>`), which the field leaves out.
pub(crate) fn is_tuft(name: &str) -> bool {
    name == "tuft" || name.starts_with("tuft.")
}

fn node_is_usable(node: &AnatomyNode) -> bool {
    !node.segments.is_empty()
        && node
            .segments
            .iter()
            .all(|s| finite3(s.start) && finite3(s.end) && finite3(s.up) && s.radii_start.iter().chain(s.radii_end.iter()).all(|r| r.is_finite()))
}

fn smoothstep(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Build the spine of one node and its own masses (owner and binding left for the caller).
/// `r_min` is the thin-feature radius.
fn build_node(node: &AnatomyNode, r_min: f32, art: &SurfaceArt) -> Option<(NodeField, Vec<MassField>, Vec<Option<String>>)> {
    if !node_is_usable(node) {
        return None;
    }
    let mut thickened = false;
    let mut fix_radius = |r: f32| -> f32 {
        let r = r.max(MIN_RADIUS);
        if r < r_min {
            thickened = true;
            r_min
        } else {
            r
        }
    };

    // Joint knots with radius and shape keys; segments of zero length are merged away.
    let mut knots: Vec<Vec3> = vec![v3(node.segments[0].start)];
    let mut keys: Vec<[f32; 2]> = vec![node.segments[0].radii_start];
    let mut shapes: Vec<Shape> = vec![Shape::from_section(&node.segments[0].shape_start)];
    let mut ups: Vec<Vec3> = Vec::new();
    for (i, s) in node.segments.iter().enumerate() {
        if i > 0 {
            let last = keys.len() - 1;
            keys[last] = [0.5 * (keys[last][0] + s.radii_start[0]), 0.5 * (keys[last][1] + s.radii_start[1])];
            shapes[last] = Shape::lerp(shapes[last], Shape::from_section(&s.shape_start), 0.5);
        }
        let end = v3(s.end);
        let prev = knots[knots.len() - 1];
        if (end - prev).length() < 1.0e-5 {
            let last = keys.len() - 1;
            keys[last] = [keys[last][0].max(s.radii_end[0]), keys[last][1].max(s.radii_end[1])];
            shapes[last] = Shape::from_section(&s.shape_end);
            continue;
        }
        knots.push(end);
        keys.push(s.radii_end);
        shapes.push(Shape::from_section(&s.shape_end));
        ups.push(v3(s.up).try_normalize().unwrap_or(Vec3::Y));
    }
    let keys: Vec<[f32; 2]> = keys.iter().map(|k| [fix_radius(k[0]), fix_radius(k[1])]).collect();
    let nseg = knots.len() - 1;

    // Resample the spine.
    let mut pts: Vec<Vec3> = Vec::new();
    let mut pt_up: Vec<Vec3> = Vec::new();
    let mut pt_seg: Vec<usize> = Vec::new();
    if nseg == 0 {
        pts.push(knots[0]);
        pt_up.push(v3(node.segments[0].up).try_normalize().unwrap_or(Vec3::Y));
        pt_seg.push(0);
    } else {
        let knot_up = |j: usize| -> Vec3 {
            if j == 0 {
                ups[0]
            } else if j >= nseg {
                ups[nseg - 1]
            } else {
                (ups[j - 1] + ups[j]).try_normalize().unwrap_or(ups[j])
            }
        };
        for i in 0..nseg {
            let p1 = knots[i];
            let p2 = knots[i + 1];
            let p0 = if i > 0 { knots[i - 1] } else { p1 * 2.0 - p2 };
            let p3 = if i + 2 <= nseg { knots[i + 2] } else { p2 * 2.0 - p1 };
            for m in 0..SUBSTEPS {
                let u = m as f32 / SUBSTEPS as f32;
                pts.push(if m == 0 { p1 } else { catmull_rom(p0, p1, p2, p3, u) });
                let up = if u < 0.5 { knot_up(i).lerp(ups[i], u * 2.0) } else { ups[i].lerp(knot_up(i + 1), (u - 0.5) * 2.0) };
                pt_up.push(up);
                pt_seg.push(i);
            }
        }
        pts.push(knots[nseg]);
        pt_up.push(knot_up(nseg));
        pt_seg.push(nseg - 1);
    }

    // Arc length, radii and shapes along the spine.
    let mut arc = vec![0.0f32; pts.len()];
    for k in 1..pts.len() {
        arc[k] = arc[k - 1] + (pts[k] - pts[k - 1]).length();
    }
    let knot_arc: Vec<f32> = (0..=nseg).map(|j| arc[(j * SUBSTEPS).min(pts.len() - 1)]).collect();
    let cub_x = MonotoneCubic::new(knot_arc.clone(), keys.iter().map(|k| k[0]).collect());
    let cub_z = MonotoneCubic::new(knot_arc.clone(), keys.iter().map(|k| k[1]).collect());
    let radii: Vec<[f32; 2]> = (0..pts.len())
        .map(|k| {
            let seg = pt_seg[k];
            [cub_x.eval(seg, arc[k]).max(r_min).max(MIN_RADIUS), cub_z.eval(seg, arc[k]).max(r_min).max(MIN_RADIUS)]
        })
        .collect();
    let pt_shape: Vec<Shape> = (0..pts.len())
        .map(|k| {
            if nseg == 0 {
                return shapes[0];
            }
            let seg = pt_seg[k].min(nseg - 1);
            let (a0, a1) = (knot_arc[seg], knot_arc[seg + 1]);
            let u = if a1 - a0 > 1.0e-9 { (arc[k] - a0) / (a1 - a0) } else { 0.0 };
            Shape::lerp(shapes[seg], shapes[seg + 1], smoothstep(u))
        })
        .collect();

    let (seam1, seam2) = seam_directions(node);
    let truncated = node.truncation.is_finite() && node.truncation < 1.0;
    let nsub = if pts.len() > 1 { pts.len() - 1 } else { 1 };
    let mut subs: Vec<SubSeg> = Vec::with_capacity(nsub);
    let mut prev_dir = node.segments.first().and_then(|s| (v3(s.end) - v3(s.start)).try_normalize()).unwrap_or(Vec3::Y);
    let mut prev_seam: Option<Vec3> = None;
    for k in 0..nsub {
        let a = pts[k];
        let b = if pts.len() > 1 { pts[k + 1] } else { pts[k] };
        let r0 = radii[k];
        let r1 = if pts.len() > 1 { radii[k + 1] } else { radii[k] };
        let sh0 = pt_shape[k];
        let sh1 = if pts.len() > 1 { pt_shape[k + 1] } else { pt_shape[k] };
        let d = b - a;
        let len = d.length();
        let dir = if len > 1.0e-9 { d / len } else { prev_dir };
        prev_dir = dir;
        let up = if pts.len() > 1 { pt_up[k] + pt_up[k + 1] } else { pt_up[k] };
        let z = (up - dir * up.dot(dir)).try_normalize().unwrap_or_else(|| any_perpendicular(dir));
        let x = dir.cross(z);
        // The seam is chosen once at the root and parallel-transported along the spine, so it
        // never jumps between pieces and a chain keeps one continuous cylindrical chart.
        let seam = match prev_seam {
            None => {
                let mut s = seam1 - dir * seam1.dot(dir);
                if s.length() < 0.3 {
                    s = seam2 - dir * seam2.dot(dir);
                }
                s
            }
            Some(prev) => prev - dir * prev.dot(dir),
        };
        let seam = seam.try_normalize().unwrap_or_else(|| any_perpendicular(dir));
        prev_seam = Some(seam);
        let seam_a = -seam;
        let seam_b = dir.cross(seam_a);
        let cap0 = (r0[0] * r0[1] * sh0.mean_height()).sqrt().max(MIN_RADIUS);
        let mut cap1 = (r1[0] * r1[1] * sh1.mean_height()).sqrt().max(MIN_RADIUS);
        if truncated && k == nsub - 1 {
            cap1 = (cap1 * STUMP_CAP).max(MIN_RADIUS);
        }
        let hs = sh0.height_scale().max(sh1.height_scale());
        let m = r0[0].max(r1[0]).max(r0[1] * hs).max(r1[1] * hs).max(cap0).max(cap1).max(r_min);
        subs.push(SubSeg {
            a,
            dir,
            len,
            s0: arc[k],
            r0,
            r1,
            sh0,
            sh1,
            shaped: !(sh0.is_default() && sh1.is_default()),
            floor: r_min.max(MIN_RADIUS),
            cap0,
            cap1,
            x,
            z,
            seam_a,
            seam_b,
            lo: a.min(b) - Vec3::splat(m),
            hi: a.max(b) + Vec3::splat(m),
        });
    }
    let length = arc[arc.len() - 1];
    let mean_radius = radii.iter().map(|r| 0.5 * (r[0] + r[1])).sum::<f32>() / radii.len() as f32;

    let mut masses = Vec::new();
    let mut binds = Vec::new();
    for b in &node.blobs {
        // Tuft masses are replaced by clump strips (docs/organism.md, section 12.6): a row of
        // thin ellipsoids only roughens the grid surface.
        if is_tuft(&b.name) {
            continue;
        }
        let ok = finite3(b.center) && finite3(b.radii) && b.axes.iter().all(|a| finite3(*a)) && b.blend.is_finite() && b.radii.iter().all(|r| *r > 0.0);
        if !ok {
            continue;
        }
        let mut axes = [Vec3::X, Vec3::Y, Vec3::Z];
        for (i, a) in b.axes.iter().enumerate() {
            axes[i] = v3(*a).try_normalize().unwrap_or(axes[i]);
        }
        let r = if b.subtract {
            Vec3::from_array(b.radii).max(Vec3::splat(MIN_RADIUS))
        } else {
            Vec3::from_array([fix_radius(b.radii[0]), fix_radius(b.radii[1]), fix_radius(b.radii[2])])
        };
        let c = v3(b.center);
        let ext = Vec3::new(
            axes[0].x.abs() * r.x + axes[1].x.abs() * r.y + axes[2].x.abs() * r.z,
            axes[0].y.abs() * r.x + axes[1].y.abs() * r.y + axes[2].y.abs() * r.z,
            axes[0].z.abs() * r.x + axes[1].z.abs() * r.y + axes[2].z.abs() * r.z,
        );
        let blend = if b.subtract { b.blend.max(0.0) } else { b.blend.max(0.0) * art.blend_scale(b.tissue) };
        masses.push(MassField {
            c,
            axes,
            r,
            blend,
            subtract: b.subtract,
            lo: c - ext,
            hi: c + ext,
            owner: 0,
            other: None,
            tissue: b.tissue,
            zone: b.zone.clone(),
        });
        binds.push(b.bind2.as_ref().map(|m| m.node.clone()));
    }

    let mut lo = subs.iter().fold(Vec3::splat(f32::INFINITY), |acc, s| acc.min(s.lo));
    let mut hi = subs.iter().fold(Vec3::splat(f32::NEG_INFINITY), |acc, s| acc.max(s.hi));
    let mut margin = 0.0f32;
    for b in masses.iter().filter(|b| !b.subtract) {
        lo = lo.min(b.lo);
        hi = hi.max(b.hi);
        margin = margin.max(b.blend * 0.25);
    }
    let raw_blend = if node.blend.is_finite() { node.blend.max(0.0) } else { 0.0 };
    let blend = raw_blend * art.blend_scale(node.tissue);
    margin += blend * 0.25;
    let root_radius = keys[0][0].min(keys[0][1]);
    let reach = 1.5 * keys[0][0].max(keys[0][1]) + 1.5 * blend;
    Some((
        NodeField {
            subs,
            length,
            mean_radius,
            stem: None,
            masses: Vec::new(),
            parent: None,
            blend,
            root: knots[0],
            root_radius,
            reach: reach.max(MIN_RADIUS),
            lo: lo - Vec3::splat(margin),
            hi: hi + Vec3::splat(margin),
            thickened,
            tissue: node.tissue,
            zone: node.zone.clone(),
            kind: node.kind,
        },
        masses,
        binds,
    ))
}

/// Cell size for a quality level: the largest graph extent divided by 48 / 80 / 128,
/// never below 2 mm, and coarsened if the grid would exceed the vertex budget.
pub fn cell_size(graph: &AnatomyGraph, quality: MeshQuality) -> f32 {
    let div = match quality {
        MeshQuality::Low => 48.0,
        MeshQuality::Medium => 80.0,
        MeshQuality::High => 128.0,
    };
    let (lo, hi) = graph_extent(graph);
    let size = hi - lo;
    let extent = size.max_element();
    let mut h = (extent / div).max(0.002);
    for _ in 0..3 {
        let cells = ((size.x + 8.0 * h) / h + 1.0) * ((size.y + 8.0 * h) / h + 1.0) * ((size.z + 8.0 * h) / h + 1.0);
        if cells <= CELL_BUDGET {
            break;
        }
        h *= (cells / CELL_BUDGET).cbrt() * 1.01;
    }
    h
}

fn graph_extent(graph: &AnatomyGraph) -> (Vec3, Vec3) {
    let lo = v3(graph.bounds_min);
    let hi = v3(graph.bounds_max);
    if lo.is_finite() && hi.is_finite() && (hi - lo).min_element() >= 0.0 && (hi - lo).max_element() > 1.0e-4 {
        return (lo, hi);
    }
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for n in &graph.nodes {
        for s in &n.segments {
            for (p, r) in [(s.start, s.radii_start), (s.end, s.radii_end)] {
                if !finite3(p) {
                    continue;
                }
                let r = r[0].max(r[1]);
                let r = if r.is_finite() { r.max(0.0) } else { 0.0 };
                lo = lo.min(v3(p) - Vec3::splat(r));
                hi = hi.max(v3(p) + Vec3::splat(r));
            }
        }
    }
    if !(lo.is_finite() && hi.is_finite()) || (hi - lo).max_element() <= 1.0e-4 {
        return (Vec3::ZERO, Vec3::splat(0.1));
    }
    (lo, hi)
}

/// The composed implicit field of an anatomy graph, negative inside.
///
/// [`MeshField::new`] builds the field used to mesh at a quality level (with
/// thin-feature stabilisation at that level's cell size); [`MeshField::exact`]
/// builds the unstabilised field that [`crate::field_distance`] evaluates.
#[derive(Clone, Debug)]
pub struct MeshField {
    pub(crate) nodes: Vec<Option<NodeField>>,
    pub(crate) masses: Vec<MassField>,
    ids: Vec<String>,
    cell: f32,
    cutoff: f32,
    lo: Vec3,
    hi: Vec3,
}

impl MeshField {
    /// Field used for meshing at `quality`: sections thinner than
    /// [`THIN_FEATURE_CELLS`] grid cells are thickened to that minimum.
    pub fn new(graph: &AnatomyGraph, quality: MeshQuality) -> MeshField {
        let cell = cell_size(graph, quality);
        Self::build(graph, cell, 0.5 * THIN_FEATURE_CELLS * cell)
    }

    /// Field without thin-feature stabilisation, evaluated everywhere without culling.
    pub fn exact(graph: &AnatomyGraph) -> MeshField {
        Self::build(graph, 0.0, MIN_RADIUS)
    }

    fn build(graph: &AnatomyGraph, cell: f32, r_min: f32) -> MeshField {
        Self::build_with(graph, cell, r_min, None)
    }

    /// The field of a subset of the nodes (`mask[i]` true keeps node `i`; node indices are kept),
    /// stabilised for `quality`.
    pub(crate) fn masked(graph: &AnatomyGraph, quality: MeshQuality, mask: &[bool]) -> MeshField {
        let cell = cell_size(graph, quality);
        Self::build_with(graph, cell, 0.5 * THIN_FEATURE_CELLS * cell, Some(mask))
    }

    fn build_with(graph: &AnatomyGraph, cell: f32, r_min: f32, mask: Option<&[bool]>) -> MeshField {
        let art = SurfaceArt::from_graph(graph);
        let ids: Vec<String> = graph.nodes.iter().map(|n| n.id.clone()).collect();
        let mut nodes: Vec<Option<NodeField>> = Vec::with_capacity(graph.nodes.len());
        let mut masses: Vec<MassField> = Vec::new();
        let mut binds: Vec<Option<String>> = Vec::new();
        for (i, n) in graph.nodes.iter().enumerate() {
            // A node whose surface is a tessellated loft part has no field of its own.
            if mask.is_some_and(|m| !m.get(i).copied().unwrap_or(false)) || crate::loft::replaces_field(n) {
                nodes.push(None);
                continue;
            }
            match build_node(n, r_min, &art) {
                Some((mut nf, ms, bs)) => {
                    for (mut m, b) in ms.into_iter().zip(bs) {
                        m.owner = i;
                        nf.masses.push(masses.len());
                        masses.push(m);
                        binds.push(b);
                    }
                    nodes.push(Some(nf));
                }
                None => nodes.push(None),
            }
        }
        // Bridges: a mass with a second binding also blends into that node.
        for (mi, b) in binds.iter().enumerate() {
            let Some(other_id) = b else { continue };
            let Some(oi) = ids.iter().position(|id| id == other_id) else { continue };
            if oi == masses[mi].owner {
                continue;
            }
            let Some(other) = nodes[oi].as_mut() else { continue };
            let m = &mut masses[mi];
            m.other = Some(oi);
            other.masses.push(mi);
            if !m.subtract {
                let margin = Vec3::splat(m.blend * 0.25);
                other.lo = other.lo.min(m.lo - margin);
                other.hi = other.hi.max(m.hi + margin);
            }
        }
        // Parents and stems.
        for i in 0..nodes.len() {
            let Some(pid) = graph.nodes[i].parent.as_deref() else { continue };
            let Some(pi) = ids.iter().position(|id| id == pid) else { continue };
            if pi == i || nodes[pi].is_none() {
                continue;
            }
            let (root, root_radius) = match &nodes[i] {
                Some(n) => (n.root, n.root_radius),
                None => continue,
            };
            let stem = nodes[pi].as_ref().map(|parent| {
                let ap = parent.axis_closest(root);
                let s = &parent.subs[ap.sub];
                let q = s.a + s.dir * (ap.t * s.len);
                let pr = s.radii_at(ap.t);
                (q, pr[0].min(pr[1]))
            });
            if let (Some((q, parent_r)), Some(n)) = (stem, nodes[i].as_mut()) {
                n.parent = Some(pi);
                if (q - root).length() > 1.0e-4 {
                    let st = Stem { a: root, b: root + (q - root) * 0.7, r: (0.7 * root_radius.min(parent_r)).max(MIN_RADIUS) };
                    n.lo = n.lo.min(st.a.min(st.b) - Vec3::splat(st.r));
                    n.hi = n.hi.max(st.a.max(st.b) + Vec3::splat(st.r));
                    n.stem = Some(st);
                }
            }
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        let mut kmax = 0.0f32;
        for n in nodes.iter().flatten() {
            lo = lo.min(n.lo);
            hi = hi.max(n.hi);
            kmax = kmax.max(n.blend);
        }
        for m in &masses {
            kmax = kmax.max(m.blend);
        }
        if !(lo.is_finite() && hi.is_finite()) {
            lo = Vec3::ZERO;
            hi = Vec3::ZERO;
        }
        let cutoff = if cell > 0.0 { 8.0 * cell + kmax } else { f32::INFINITY };
        MeshField { nodes, masses, ids, cell, cutoff, lo, hi }
    }

    /// Composed field value at `p` (negative inside).
    pub fn distance(&self, p: [f32; 3]) -> f32 {
        let mut own = vec![0.0f32; self.nodes.len()];
        self.eval(v3(p), &mut own)
    }

    /// The own field of node `index` alone (spine, stem and the masses blended into it,
    /// including bridges owned by other nodes), or infinity for an unknown or unusable node.
    pub fn node_distance(&self, index: usize, p: [f32; 3]) -> f32 {
        match self.nodes.get(index) {
            Some(Some(n)) => self.own(n, v3(p)),
            _ => f32::INFINITY,
        }
    }

    /// Grid cell size this field was stabilised for (0 for the exact field).
    pub fn cell_size(&self) -> f32 {
        self.cell
    }

    /// Ids of nodes whose sections or masses were thickened to the stability minimum.
    pub fn thickened_nodes(&self) -> Vec<String> {
        self.nodes.iter().zip(self.ids.iter()).filter(|(n, _)| n.as_ref().is_some_and(|n| n.thickened)).map(|(_, id)| id.clone()).collect()
    }

    /// Bounds of everything that can be inside the surface.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        (self.lo.to_array(), self.hi.to_array())
    }

    pub(crate) fn bounds_v(&self) -> (Vec3, Vec3) {
        (self.lo, self.hi)
    }

    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Distance beyond a node's bounds at which it stops being evaluated.
    pub(crate) fn cutoff(&self) -> f32 {
        self.cutoff
    }

    /// Use another field's culling distance, so two fields over the same nodes evaluate
    /// bit-identically wherever their differing nodes are culled.
    pub(crate) fn set_cutoff(&mut self, cutoff: f32) {
        self.cutoff = cutoff;
    }

    /// Bounds of node `index`'s own field (spine, stem, masses and bridges into it).
    pub(crate) fn node_bounds(&self, index: usize) -> Option<(Vec3, Vec3)> {
        self.nodes.get(index).and_then(|n| n.as_ref()).map(|n| (n.lo, n.hi))
    }

    /// A node's own field: spine, stem and masses, without its neighbours.
    pub(crate) fn own(&self, n: &NodeField, p: Vec3) -> f32 {
        let mut best = n.spine(p);
        for &mi in &n.masses {
            let b = &self.masses[mi];
            if b.subtract || aabb_distance(p, b.lo, b.hi) > best.max(0.0) + b.blend {
                continue;
            }
            best = smooth_min(best, b.distance(p), b.blend);
        }
        for &mi in &n.masses {
            let b = &self.masses[mi];
            if !b.subtract || aabb_distance(p, b.lo, b.hi) > b.blend + (-best).max(0.0) {
                continue;
            }
            best = -smooth_min(-best, b.distance(p), b.blend);
        }
        best
    }

    /// Composed field with node culling; `own` is scratch space of `node_count()` entries.
    pub(crate) fn eval(&self, p: Vec3, own: &mut [f32]) -> f32 {
        let placeholder = self.cutoff;
        for (i, n) in self.nodes.iter().enumerate() {
            own[i] = match n {
                Some(n) if aabb_distance(p, n.lo, n.hi) <= placeholder => self.own(n, p),
                _ => placeholder,
            };
        }
        let mut f = placeholder;
        for (i, n) in self.nodes.iter().enumerate() {
            let Some(n) = n else { continue };
            let a = own[i];
            let term = match n.parent {
                Some(pi) => {
                    let b = own[pi];
                    if a >= placeholder && b >= placeholder {
                        continue;
                    }
                    smooth_min(a, b, n.blend * n.blend_weight(p))
                }
                None => a,
            };
            if term < f {
                f = term;
            }
        }
        f
    }

    /// The primitive (node swept volume or additive mass) closest to `p` by plain minimum,
    /// ties to the lower node index and to the swept volume, with the closest point on the
    /// owning node's spine.
    pub(crate) fn dominant(&self, p: Vec3) -> Dominant {
        let mut best = f32::INFINITY;
        let mut bn = usize::MAX;
        let mut bm: Option<usize> = None;
        for (i, n) in self.nodes.iter().enumerate() {
            let Some(n) = n else { continue };
            if bn != usize::MAX && aabb_distance(p, n.lo, n.hi) > best.max(0.0) {
                continue;
            }
            let d = n.spine(p);
            if bn == usize::MAX || d < best {
                best = d;
                bn = i;
                bm = None;
            }
            for &mi in &n.masses {
                let m = &self.masses[mi];
                if m.subtract || m.owner != i || aabb_distance(p, m.lo, m.hi) > best.max(0.0) {
                    continue;
                }
                let d = m.distance(p);
                if d < best {
                    best = d;
                    bn = i;
                    bm = Some(mi);
                }
            }
        }
        match self.nodes.get(bn) {
            Some(Some(n)) => {
                let ap = n.axis_closest(p);
                let t = if n.length > 1.0e-9 { (ap.s / n.length).clamp(0.0, 1.0) } else { 0.0 };
                let up = n.subs.get(ap.sub).map(|s| s.z).unwrap_or(Vec3::Z);
                Dominant { node: bn, mass: bm, t, tangent: n.tangent_at(&ap), up }
            }
            _ => Dominant { node: 0, mass: None, t: 0.0, tangent: Vec3::Y, up: Vec3::Z },
        }
    }

    /// Tissue of a dominant primitive.
    pub(crate) fn tissue_of(&self, d: &Dominant) -> Tissue {
        match d.mass {
            Some(mi) => self.masses[mi].tissue,
            None => self.nodes.get(d.node).and_then(|n| n.as_ref()).map(|n| n.tissue).unwrap_or_default(),
        }
    }

    /// Material zone tag of a dominant primitive: the mass's zone, else the node's zone,
    /// else the default of the node's kind.
    pub(crate) fn zone_of(&self, d: &Dominant) -> String {
        if let Some(mi) = d.mass {
            if !self.masses[mi].zone.is_empty() {
                return self.masses[mi].zone.clone();
            }
        }
        match self.nodes.get(d.node).and_then(|n| n.as_ref()) {
            Some(n) if !n.zone.is_empty() => n.zone.clone(),
            Some(n) => default_zone(n.kind, d.t).to_string(),
            None => "flank".to_string(),
        }
    }

    /// Arc-length fraction of the closest point on node `index`'s spine.
    pub(crate) fn chain_t(&self, index: usize, p: Vec3) -> f32 {
        match self.nodes.get(index) {
            Some(Some(n)) => {
                let ap = n.axis_closest(p);
                if n.length > 1.0e-9 {
                    (ap.s / n.length).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    }

    /// Forward-difference gradient.
    pub(crate) fn gradient(&self, p: Vec3, f0: f32, eps: f32, own: &mut [f32]) -> Vec3 {
        Vec3::new(
            (self.eval(p + Vec3::X * eps, own) - f0) / eps,
            (self.eval(p + Vec3::Y * eps, own) - f0) / eps,
            (self.eval(p + Vec3::Z * eps, own) - f0) / eps,
        )
    }

    /// Central-difference gradient.
    pub(crate) fn gradient_central(&self, p: Vec3, eps: f32, own: &mut [f32]) -> Vec3 {
        Vec3::new(
            self.eval(p + Vec3::X * eps, own) - self.eval(p - Vec3::X * eps, own),
            self.eval(p + Vec3::Y * eps, own) - self.eval(p - Vec3::Y * eps, own),
            self.eval(p + Vec3::Z * eps, own) - self.eval(p - Vec3::Z * eps, own),
        ) / (2.0 * eps)
    }
}
