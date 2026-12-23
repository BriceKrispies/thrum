//! Control state, the interned channel table, the `range` map, the limit policy and swing-twist
//! rotations (`docs/articulation.md` sections 4.4, 4.10 to 4.12 and 9).

use crate::articulate::{Articulation, Unit};
use glam::{Quat, Vec3};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use thrum_gen_core::JointDef;

/// Channel id to value; an absent channel is at its neutral value.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlState {
    pub values: BTreeMap<String, f32>,
}

impl ControlState {
    pub fn new() -> Self {
        ControlState::default()
    }
    /// The value of `channel`, or its neutral when absent (0 for a channel the body lacks).
    pub fn value(&self, art: &Articulation, channel: &str) -> f32 {
        match self.values.get(channel) {
            Some(v) => *v,
            None => art.channel(channel).map_or(0.0, |(_, k)| k.neutral),
        }
    }
    pub fn set(&mut self, channel: impl Into<String>, value: f32) {
        self.values.insert(channel.into(), value);
    }
    /// Builder form of [`ControlState::set`].
    pub fn with(mut self, channel: impl Into<String>, value: f32) -> Self {
        self.set(channel, value);
        self
    }
}

/// Dense control values indexed like a [`ChannelTable`].
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DenseState(pub Vec<f32>);

/// Channel ids interned to dense indices, with each channel's neutral, unit and range. Built
/// once from an [`Articulation`]; channels are in control order, then component order.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ChannelTable {
    names: Vec<String>,
    index: BTreeMap<String, u32>,
    pub neutral: Vec<f32>,
    pub unit: Vec<Unit>,
    pub min: Vec<f32>,
    pub max: Vec<f32>,
}

impl ChannelTable {
    pub fn new(art: &Articulation) -> ChannelTable {
        let mut t = ChannelTable::default();
        for c in &art.controls {
            for k in &c.components {
                let name = format!("{}:{}", c.id, k.name);
                if t.index.contains_key(&name) {
                    continue;
                }
                t.index.insert(name.clone(), t.names.len() as u32);
                t.names.push(name);
                t.neutral.push(k.neutral);
                t.unit.push(k.unit);
                t.min.push(k.min);
                t.max.push(k.max);
            }
        }
        t
    }
    pub fn len(&self) -> usize {
        self.names.len()
    }
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
    pub fn index(&self, channel: &str) -> Option<u32> {
        self.index.get(channel).copied()
    }
    pub fn name(&self, index: u32) -> Option<&str> {
        self.names.get(index as usize).map(String::as_str)
    }
    pub fn names(&self) -> &[String] {
        &self.names
    }
    /// Every channel at its neutral value.
    pub fn neutral_state(&self) -> DenseState {
        DenseState(self.neutral.clone())
    }
    /// The dense form of a state, and the channels of the state the table does not know.
    pub fn dense(&self, state: &ControlState) -> (DenseState, Vec<String>) {
        let mut d = self.neutral_state();
        let mut unknown = Vec::new();
        for (k, v) in &state.values {
            match self.index(k) {
                Some(i) => d.0[i as usize] = *v,
                None => unknown.push(k.clone()),
            }
        }
        (d, unknown)
    }
    /// The public form of a dense state: every channel that is not at its neutral value.
    pub fn sparse(&self, dense: &DenseState) -> ControlState {
        let mut s = ControlState::new();
        for (i, v) in dense.0.iter().enumerate() {
            if i < self.neutral.len() && *v != self.neutral[i] {
                s.values.insert(self.names[i].clone(), *v);
            }
        }
        s
    }
    /// True when every channel equals its neutral value exactly.
    pub fn is_neutral(&self, dense: &DenseState) -> bool {
        dense.0.iter().zip(&self.neutral).all(|(v, n)| v == n)
    }
    /// The value of `channel` in `dense`, or `fallback` when the table does not know it.
    pub fn get(&self, dense: &DenseState, channel: &str, fallback: f32) -> f32 {
        self.index(channel).and_then(|i| dense.0.get(i as usize).copied()).unwrap_or(fallback)
    }
}

// ------------------------------------------------------------------ range map

enum RangeShape {
    Zero,
    Linear(f32),
    Cubic { lo: f32, hi: f32, m0: f32, m1: f32, m2: f32 },
}

fn shape(lo: f32, hi: f32) -> RangeShape {
    let d0 = (-lo).max(0.0);
    let d1 = hi.max(0.0);
    if d0 <= 0.0 && d1 <= 0.0 {
        RangeShape::Zero
    } else if d0 <= 0.0 || d1 <= 0.0 {
        RangeShape::Linear(d0.max(d1))
    } else {
        RangeShape::Cubic { lo: -d0, hi: d1, m0: d0, m1: 2.0 * d0 * d1 / (d0 + d1), m2: d1 }
    }
}

/// The `range` map `M(v)` of section 4.11: the monotone cubic Hermite spline through
/// `(-1, lo)`, `(0, 0)`, `(1, hi)` with Fritsch-Carlson tangents, extrapolated linearly beyond
/// `±1`; linear when one limit is zero and identically zero when both are.
pub fn range_map(v: f32, lo: f32, hi: f32) -> f32 {
    match shape(lo, hi) {
        RangeShape::Zero => 0.0,
        RangeShape::Linear(d) => d * v,
        RangeShape::Cubic { lo, hi, m0, m1, m2 } => {
            if v > 1.0 {
                hi + m2 * (v - 1.0)
            } else if v < -1.0 {
                lo + m0 * (v + 1.0)
            } else if v <= 0.0 {
                let t = v + 1.0;
                let (t2, t3) = (t * t, t * t * t);
                let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
                let h10 = t3 - 2.0 * t2 + t;
                let h11 = t3 - t2;
                h00 * lo + h10 * m0 + h11 * m1
            } else {
                let t = v;
                let (t2, t3) = (t * t, t * t * t);
                let h10 = t3 - 2.0 * t2 + t;
                let h01 = -2.0 * t3 + 3.0 * t2;
                let h11 = t3 - t2;
                h10 * m1 + h01 * hi + h11 * m2
            }
        }
    }
}

/// The inverse `M^-1` of [`range_map`]: analytic outside `[lo, hi]`, 32 bisection steps inside.
pub fn range_unmap(a: f32, lo: f32, hi: f32) -> f32 {
    match shape(lo, hi) {
        RangeShape::Zero => 0.0,
        RangeShape::Linear(d) => a / d,
        RangeShape::Cubic { lo, hi, m0, m2, .. } => {
            if a == 0.0 {
                0.0
            } else if a >= hi {
                1.0 + (a - hi) / m2
            } else if a <= lo {
                -1.0 + (a - lo) / m0
            } else {
                let (mut a0, mut a1) = (-1.0f32, 1.0f32);
                for _ in 0..32 {
                    let mid = 0.5 * (a0 + a1);
                    if range_map(mid, lo, hi) < a {
                        a0 = mid;
                    } else {
                        a1 = mid;
                    }
                }
                0.5 * (a0 + a1)
            }
        }
    }
}

// ------------------------------------------------------------------ limits

/// The limit policy of section 4.12. In JSON every mode is an object with `kind`:
/// `{ "kind": "clamp" }`, `{ "kind": "allow", "excess": 0.25 }`, `{ "kind": "free" }`. The bare
/// strings `"clamp"` and `"free"` are also accepted on input.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum LimitMode {
    /// The soft knee.
    #[default]
    Clamp,
    /// The soft knee on a range widened by `excess` of its width.
    Allow { excess: f32 },
    /// No limit.
    Free,
}

impl Serialize for LimitMode {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let (kind, excess) = match self {
            LimitMode::Clamp => ("clamp", None),
            LimitMode::Free => ("free", None),
            LimitMode::Allow { excess } => ("allow", Some(*excess)),
        };
        let mut m = s.serialize_map(Some(if excess.is_some() { 2 } else { 1 }))?;
        m.serialize_entry("kind", kind)?;
        if let Some(e) = excess {
            m.serialize_entry("excess", &e)?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for LimitMode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Obj {
            kind: String,
            #[serde(default)]
            excess: Option<f32>,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Name(String),
            Obj(Obj),
        }
        let (kind, excess) = match Repr::deserialize(d)? {
            Repr::Name(n) => (n, None),
            Repr::Obj(o) => (o.kind, o.excess),
        };
        match (kind.as_str(), excess) {
            ("clamp", None) => Ok(LimitMode::Clamp),
            ("free", None) => Ok(LimitMode::Free),
            ("allow", Some(excess)) => Ok(LimitMode::Allow { excess }),
            _ => Err(D::Error::custom(format!("`{kind}` is not a limit mode (clamp, allow with excess, free)"))),
        }
    }
}

/// The soft knee: unchanged for `|u| <= 0.8`, beyond it `sign(u) (0.8 + 0.2 tanh((|u| - 0.8) / 0.2))`.
pub fn soft_knee(u: f32) -> f32 {
    let a = u.abs();
    if a <= 0.8 {
        u
    } else {
        u.signum() * (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh())
    }
}

impl LimitMode {
    /// The policy applied to a normalised excursion `u`.
    pub fn apply(self, u: f32) -> f32 {
        match self {
            LimitMode::Clamp => soft_knee(u),
            LimitMode::Allow { excess } => {
                let e = 1.0 + excess.max(0.0);
                soft_knee(u / e) * e
            }
            LimitMode::Free => u,
        }
    }
}

/// One joint axis limited by the policy: `u` is the angle over the limit on its side; a zero
/// limit with a nonzero angle holds the angle at zero (unless the mode is `free`).
pub fn limit_angle(angle: f32, lo: f32, hi: f32, mode: LimitMode) -> f32 {
    if mode == LimitMode::Free || angle == 0.0 {
        return angle;
    }
    let limit = if angle >= 0.0 { hi } else { -lo };
    if limit <= 0.0 {
        return 0.0;
    }
    mode.apply(angle / limit) * limit
}

/// A swing `(s.x, s.z)` in degrees limited by the policy on the ellipse radius (direction kept).
pub fn limit_swing(sx: f32, sz: f32, joint: &JointDef, mode: LimitMode) -> (f32, f32) {
    if mode == LimitMode::Free {
        return (sx, sz);
    }
    let ax = if sx >= 0.0 { joint.max_deg[0] } else { -joint.min_deg[0] };
    let az = if sz >= 0.0 { joint.max_deg[2] } else { -joint.min_deg[2] };
    let x = if ax > 0.0 { sx } else { 0.0 };
    let z = if az > 0.0 { sz } else { 0.0 };
    let rx = if ax > 0.0 { x / ax } else { 0.0 };
    let rz = if az > 0.0 { z / az } else { 0.0 };
    let rho = (rx * rx + rz * rz).sqrt();
    if rho <= 0.0 {
        return (x, z);
    }
    let k = mode.apply(rho) / rho;
    (x * k, z * k)
}

// ------------------------------------------------------------------ swing and twist

/// `Swing(s) * Twist(t)` (section 4.10), angles in degrees.
pub(crate) fn swing_twist_q(sx: f32, sz: f32, t: f32) -> Quat {
    let s = Vec3::new(sx.to_radians(), 0.0, sz.to_radians());
    let angle = s.length();
    let swing = if angle > 1e-12 { Quat::from_axis_angle(s / angle, angle) } else { Quat::IDENTITY };
    (swing * Quat::from_rotation_y(t.to_radians())).normalize()
}

/// The rotation `Swing(s) * Twist(t)` as a quaternion `[x, y, z, w]`; angles in degrees.
pub fn swing_twist(swing_x: f32, swing_z: f32, twist: f32) -> [f32; 4] {
    swing_twist_q(swing_x, swing_z, twist).to_array()
}

pub(crate) fn decompose_q(q: Quat) -> [f32; 3] {
    let n = (q.y * q.y + q.w * q.w).sqrt();
    let mut twist = if n > 1e-9 { Quat::from_xyzw(0.0, q.y / n, 0.0, q.w / n) } else { Quat::IDENTITY };
    if twist.w < 0.0 {
        twist = -twist;
    }
    let mut swing = q * twist.conjugate();
    if swing.w < 0.0 {
        swing = -swing;
    }
    let v = Vec3::new(swing.x, 0.0, swing.z);
    let s = v.length();
    let (sx, sz) = if s > 1e-12 {
        let angle = 2.0 * s.atan2(swing.w);
        (angle * v.x / s, angle * v.z / s)
    } else {
        (0.0, 0.0)
    };
    let t = 2.0 * twist.y.atan2(twist.w);
    [sx.to_degrees(), sz.to_degrees(), t.to_degrees()]
}

/// Swing and twist of a local rotation relative to bind: `[swing.x, swing.z, twist]` in degrees,
/// the inverse of [`swing_twist`] for swings below 180 degrees.
pub fn decompose_swing_twist(q: [f32; 4]) -> [f32; 3] {
    decompose_q(crate::quat_of(q))
}

// ------------------------------------------------------------------ chain distribution

/// Normalised per-joint weights of a chain component over `n` joints (section 4.4): `bend`,
/// `sway` and `twist` are uniform reshaped by `bias`; `curl` and `curl.side` rise to the tip;
/// `lift` and `turn` act on the base joint. Any other name has no weights.
pub fn chain_weights(component: &str, n: usize, bias: f32) -> Vec<f32> {
    let span = n.saturating_sub(1).max(1) as f32;
    match component {
        "bend" | "sway" | "twist" => {
            if n <= 1 {
                return vec![1.0; n];
            }
            let w: Vec<f32> = (0..n).map(|j| (1.0 + bias * (2.0 * j as f32 / span - 1.0)).max(0.0)).collect();
            let m = w.iter().copied().fold(0.0f32, f32::max);
            if m > 0.0 {
                w.iter().map(|x| x / m).collect()
            } else {
                vec![1.0; n]
            }
        }
        "curl" | "curl.side" => (0..n).map(|j| if n == 1 { 1.0 } else { j as f32 / span }).collect(),
        "lift" | "turn" => (0..n).map(|j| if j == 0 { 1.0 } else { 0.0 }).collect(),
        _ => vec![0.0; n],
    }
}
