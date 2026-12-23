//! The resolved anatomy of a creature: every part placed in model space, with the
//! implicit primitives that form its surface and the bones that will drive it.
//!
//! The blueprint is the shared intermediate from which the mesher, the rig builder and
//! the exporter all work, which keeps part semantics intact across them.
use crate::def::PartKind;
use crate::math::Xf;
use crate::skeleton::{BoneRole, ChainKind, JointLimit, Side};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum Shape {
    /// Sphere-swept segment with linearly varying radius.
    RoundCone {
        a: Vec3,
        b: Vec3,
        ra: f32,
        rb: f32,
    },
    Ellipsoid {
        center: Vec3,
        rot: Quat,
        radii: Vec3,
    },
}

impl Shape {
    /// Signed distance to the shape (exact for round cones, a good approximation for
    /// ellipsoids) and the axis parameter in [0, 1] of the closest point.
    pub fn dist(&self, p: Vec3) -> (f32, f32) {
        match *self {
            Shape::RoundCone { a, b, ra, rb } => {
                let ba = b - a;
                let l2 = ba.length_squared();
                let rr = ra - rb;
                let pa = p - a;
                if l2 < 1e-10 || l2 <= rr * rr {
                    return if ra >= rb { (pa.length() - ra, 0.0) } else { ((p - b).length() - rb, 1.0) };
                }
                let a2 = l2 - rr * rr;
                let il2 = 1.0 / l2;
                let y = pa.dot(ba);
                let z = y - l2;
                let x2 = (pa * l2 - ba * y).length_squared();
                let y2 = y * y * l2;
                let z2 = z * z * l2;
                let k = rr.signum() * rr * rr * x2;
                let t = (y * il2).clamp(0.0, 1.0);
                if z.signum() * a2 * z2 > k {
                    ((x2 + z2).sqrt() * il2 - rb, t)
                } else if y.signum() * a2 * y2 < k {
                    ((x2 + y2).sqrt() * il2 - ra, t)
                } else {
                    (((x2 * a2 * il2).sqrt() + y * rr) * il2 - ra, t)
                }
            }
            Shape::Ellipsoid { center, rot, radii } => {
                let q = rot.inverse() * (p - center);
                let k0 = (q / radii).length();
                let k1 = (q / (radii * radii)).length();
                let d = if k1 < 1e-9 { -radii.min_element() } else { k0 * (k0 - 1.0) / k1 };
                (d, (q.y / radii.y * 0.5 + 0.5).clamp(0.0, 1.0))
            }
        }
    }

    /// Conservative axis-aligned bounds.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        match *self {
            Shape::RoundCone { a, b, ra, rb } => {
                let r = Vec3::splat(ra.max(rb));
                (a.min(b) - r, a.max(b) + r)
            }
            Shape::Ellipsoid { center, radii, .. } => {
                let r = Vec3::splat(radii.max_element());
                (center - r, center + r)
            }
        }
    }
}

/// How a primitive joins the surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    /// Smoothly blended into the body.
    Body,
    /// Smoothly carved out of the body.
    Carve,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prim {
    /// Index into [`Blueprint::parts`].
    pub part: u16,
    /// Index into [`Blueprint::bones`].
    pub bone: u16,
    pub shape: Shape,
    pub layer: Layer,
    /// Smooth blend radius (m).
    pub blend: f32,
    /// Part-axis parameter at the start and end of the primitive.
    pub u0: f32,
    pub u1: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BonePlan {
    pub name: String,
    pub parent: Option<u16>,
    /// Joint position in model space.
    pub head: Vec3,
    /// End of the bone in model space.
    pub tail: Vec3,
    pub role: BoneRole,
    pub side: Side,
    pub limit: JointLimit,
    pub part: u16,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartInstance {
    /// Instance name: the definition id plus `.l` / `.r` for mirrored parts.
    pub name: String,
    pub def_id: String,
    pub kind: PartKind,
    pub side: Side,
    /// Part frame in model space: origin at the part centre, +Z along its forward axis.
    pub frame: Xf,
    /// Half extents used to normalize child anchors and paint coordinates.
    pub radii: Vec3,
    pub material: String,
    /// Uniform scale inherited from ancestors (head `scale`).
    pub scale: f32,
    /// Parent part instance, if any.
    pub parent: Option<u16>,
    /// Bone that carries things attached to this part.
    pub bone: u16,
}

impl PartInstance {
    /// Model-space point for normalized coordinates in this part's frame.
    pub fn point(&self, n: Vec3) -> Vec3 {
        self.frame.point(n * self.radii)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChainPlan {
    pub id: String,
    pub kind: ChainKind,
    pub side: Side,
    pub bones: Vec<u16>,
    pub contact: Vec3,
    pub end_radius: f32,
    pub bend: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EyePlan {
    pub name: String,
    pub part: u16,
    pub bone: u16,
    pub side: Side,
    pub center: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    pub radius: f32,
    pub iris: f32,
    pub pupil: f32,
    pub lid: f32,
}

/// An explicit glossy ellipsoid (nose pad).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlossPlan {
    pub part: u16,
    pub bone: u16,
    pub center: Vec3,
    pub rot: Quat,
    pub radii: Vec3,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttachPlan {
    pub name: String,
    pub bone: u16,
    pub pos: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
    Error,
}

/// A violated or strained anatomical constraint, machine readable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub severity: Severity,
    /// Stable code, e.g. `leg.unreachable`.
    pub code: String,
    pub part: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Blueprint {
    pub parts: Vec<PartInstance>,
    pub bones: Vec<BonePlan>,
    pub prims: Vec<Prim>,
    pub chains: Vec<ChainPlan>,
    pub eyes: Vec<EyePlan>,
    pub gloss: Vec<GlossPlan>,
    pub attachments: Vec<AttachPlan>,
    pub issues: Vec<Issue>,
}

impl Blueprint {
    pub fn part_index(&self, name: &str) -> Option<usize> {
        self.parts.iter().position(|p| p.name == name)
    }
    pub fn has_errors(&self) -> bool {
        self.issues.iter().any(|i| i.severity == Severity::Error)
    }
    pub fn bounds(&self) -> (Vec3, Vec3) {
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for p in &self.prims {
            if p.layer == Layer::Body {
                let (a, b) = p.shape.bounds();
                lo = lo.min(a);
                hi = hi.max(b);
            }
        }
        for e in &self.eyes {
            lo = lo.min(e.center - Vec3::splat(e.radius));
            hi = hi.max(e.center + Vec3::splat(e.radius));
        }
        (lo, hi)
    }
}
