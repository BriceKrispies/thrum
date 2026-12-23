//! Scene (`ontogen.scene/1`, docs/motion-ir.md section 12): ground, surfaces and targets, with
//! pure height, normal and surface queries.
//!
//! Directions in degrees follow the root heading convention of docs/articulation.md: a
//! rotation about +Y where 0 points along +Z, so the unit vector of `deg` is
//! `(sin deg, 0, cos deg)`.

use crate::time::{TimeRef, Timeline};
use crate::util::is_slug;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thrum_gen_core::{Diagnostic, Result, StreamDomain};

pub const SCENE_SCHEMA: &str = "ontogen.scene/1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub id: String,
    pub ground: Ground,
    pub surfaces: Vec<Surface>,
    pub targets: Vec<Target>,
}

impl Default for Scene {
    fn default() -> Self {
        Scene { id: "scene".into(), ground: Ground::Flat { height: 0.0 }, surfaces: Vec::new(), targets: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ground {
    Flat {
        height: f32,
    },
    /// `heights` row-major: `rows` rows along +Z of `columns` samples along +X, `cell` metres
    /// apart, the first at `origin` (x, z). Bilinear between samples, clamped at the edges.
    Heightfield {
        origin: [f32; 2],
        cell: f32,
        columns: u32,
        rows: u32,
        heights: Vec<f32>,
    },
    /// An inclined plane through `origin` at height `base`, rising `slope` metres per metre
    /// along `direction_deg`.
    Ramp {
        origin: [f32; 2],
        direction_deg: f32,
        slope: f32,
        base: f32,
    },
    /// A flight of `count` steps whose first riser stands at `origin`: at distance `d` along
    /// `direction_deg` the height is `rise * min(floor(d / run) + 1, count)` for `d >= 0` and 0
    /// before it.
    Steps {
        origin: [f32; 2],
        direction_deg: f32,
        run: f32,
        rise: f32,
        count: u32,
    },
    /// Smooth deterministic hills: lattice values in `-1..1` every `wavelength` metres, drawn
    /// from a stream seeded by `seed`, joined by the quintic `6u^5 - 15u^4 + 10u^3`.
    Bumps {
        amplitude: f32,
        wavelength: f32,
        seed: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    pub id: String,
    pub shape: Shape,
    pub walkable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    /// A box centred at `center`, turned by `yaw_deg` about +Y; its top is at
    /// `center.y + size.y / 2`.
    Box { center: [f32; 3], size: [f32; 3], yaw_deg: f32 },
    /// An upright cylinder centred at `center`, `height` tall; its top is at
    /// `center.y + height / 2`.
    Disc { center: [f32; 3], radius: f32, height: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub id: String,
    pub position: [f32; 3],
    pub radius: f32,
    /// Free text for the creature mind: object, creature, threat.
    pub kind: String,
    /// A moving target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Vec<TargetKey>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetKey {
    pub at: TimeRef,
    pub position: [f32; 3],
}

fn direction(deg: f32) -> (f32, f32) {
    let r = deg.to_radians();
    (r.sin(), r.cos())
}

fn quintic(u: f32) -> f32 {
    u * u * u * (u * (u * 6.0 - 15.0) + 10.0)
}

fn quintic_slope(u: f32) -> f32 {
    30.0 * u * u * (u - 1.0) * (u - 1.0)
}

/// The lattice value of a bumps ground at integer cell `(ix, iz)`, in `-1..1`.
fn lattice(seed: u64, ix: i64, iz: i64) -> f32 {
    StreamDomain::new(seed, "scene", 0, "motion.scene.bumps").event(&format!("{ix},{iz}")).stream().unit_f32() * 2.0 - 1.0
}

impl Ground {
    /// Height and its gradient `(h, dh/dx, dh/dz)` at `(x, z)`.
    pub fn sample(&self, x: f32, z: f32) -> (f32, f32, f32) {
        match self {
            Ground::Flat { height } => (*height, 0.0, 0.0),
            Ground::Heightfield { origin, cell, columns, rows, heights } => {
                let (cols, rows) = (*columns as usize, *rows as usize);
                if cols == 0 || rows == 0 || heights.len() != cols * rows || cell.is_nan() || *cell <= 0.0 {
                    return (0.0, 0.0, 0.0);
                }
                let at = |c: usize, r: usize| heights[r * cols + c];
                let axis = |p: f32, o: f32, n: usize| -> (usize, usize, f32, bool) {
                    let f = (p - o) / cell;
                    if n == 1 || f <= 0.0 {
                        return (0, 1.min(n - 1), 0.0, n > 1 && f > 0.0);
                    }
                    let max = (n - 1) as f32;
                    if f >= max {
                        return (n - 2, n - 1, 1.0, false);
                    }
                    let i = f.floor() as usize;
                    (i, i + 1, f - i as f32, true)
                };
                let (c0, c1, tx, inside_x) = axis(x, origin[0], cols);
                let (r0, r1, tz, inside_z) = axis(z, origin[1], rows);
                let (h00, h10, h01, h11) = (at(c0, r0), at(c1, r0), at(c0, r1), at(c1, r1));
                let lo = h00 * (1.0 - tx) + h10 * tx;
                let hi = h01 * (1.0 - tx) + h11 * tx;
                let h = lo * (1.0 - tz) + hi * tz;
                let dx = if inside_x && c1 != c0 { ((h10 - h00) * (1.0 - tz) + (h11 - h01) * tz) / cell } else { 0.0 };
                let dz = if inside_z && r1 != r0 { (hi - lo) / cell } else { 0.0 };
                (h, dx, dz)
            }
            Ground::Ramp { origin, direction_deg, slope, base } => {
                let (sx, sz) = direction(*direction_deg);
                let d = (x - origin[0]) * sx + (z - origin[1]) * sz;
                (base + slope * d, slope * sx, slope * sz)
            }
            Ground::Steps { origin, direction_deg, run, rise, count } => {
                let (sx, sz) = direction(*direction_deg);
                let d = (x - origin[0]) * sx + (z - origin[1]) * sz;
                if d < 0.0 || run.is_nan() || *run <= 0.0 {
                    return (0.0, 0.0, 0.0);
                }
                let n = ((d / run).floor() + 1.0).min(*count as f32);
                (rise * n, 0.0, 0.0)
            }
            Ground::Bumps { amplitude, wavelength, seed } => {
                if wavelength.is_nan() || *wavelength <= 0.0 {
                    return (0.0, 0.0, 0.0);
                }
                let fx = x / wavelength;
                let fz = z / wavelength;
                let (ix, iz) = (fx.floor(), fz.floor());
                let (ux, uz) = (fx - ix, fz - iz);
                let (ix, iz) = (ix as i64, iz as i64);
                let v00 = lattice(*seed, ix, iz);
                let v10 = lattice(*seed, ix + 1, iz);
                let v01 = lattice(*seed, ix, iz + 1);
                let v11 = lattice(*seed, ix + 1, iz + 1);
                let (sx, sz) = (quintic(ux), quintic(uz));
                let lo = v00 * (1.0 - sx) + v10 * sx;
                let hi = v01 * (1.0 - sx) + v11 * sx;
                let h = lo * (1.0 - sz) + hi * sz;
                let dsx = quintic_slope(ux) / wavelength;
                let dsz = quintic_slope(uz) / wavelength;
                let dx = ((v10 - v00) * (1.0 - sz) + (v11 - v01) * sz) * dsx;
                let dz = (hi - lo) * dsz;
                (amplitude * h, amplitude * dx, amplitude * dz)
            }
        }
    }
}

impl Shape {
    /// The height of the top of the shape at `(x, z)`, when the point lies over it.
    pub fn top_at(&self, x: f32, z: f32) -> Option<f32> {
        match self {
            Shape::Box { center, size, yaw_deg } => {
                let (s, c) = direction(*yaw_deg);
                let (dx, dz) = (x - center[0], z - center[2]);
                // Rotate into the box frame (by -yaw): its local +X is (cos, 0, -sin) and its
                // local +Z is (sin, 0, cos).
                let lx = dx * c - dz * s;
                let lz = dx * s + dz * c;
                (lx.abs() <= size[0] * 0.5 && lz.abs() <= size[2] * 0.5).then_some(center[1] + size[1] * 0.5)
            }
            Shape::Disc { center, radius, height } => {
                let (dx, dz) = (x - center[0], z - center[2]);
                (dx * dx + dz * dz <= radius * radius).then_some(center[1] + height * 0.5)
            }
        }
    }
}

impl Scene {
    /// The walkable surface whose top is highest at `(x, z)`, if any lies there.
    pub fn walkable_surface_at(&self, x: f32, z: f32) -> Option<(&Surface, f32)> {
        let mut best: Option<(&Surface, f32)> = None;
        for s in self.surfaces.iter().filter(|s| s.walkable) {
            if let Some(top) = s.shape.top_at(x, z) {
                if best.is_none_or(|(_, b)| top > b) {
                    best = Some((s, top));
                }
            }
        }
        best
    }

    /// True when `(x, z)` lies over a walkable surface.
    pub fn is_on_walkable_surface(&self, x: f32, z: f32) -> bool {
        self.walkable_surface_at(x, z).is_some()
    }

    /// The height of the ground, or of a walkable surface standing above it, at `(x, z)`.
    pub fn height(&self, x: f32, z: f32) -> f32 {
        let (g, _, _) = self.ground.sample(x, z);
        match self.walkable_surface_at(x, z) {
            Some((_, top)) if top > g => top,
            _ => g,
        }
    }

    /// The unit upward normal of what [`Scene::height`] stands on at `(x, z)`.
    pub fn normal(&self, x: f32, z: f32) -> [f32; 3] {
        let (g, dx, dz) = self.ground.sample(x, z);
        if let Some((_, top)) = self.walkable_surface_at(x, z) {
            if top > g {
                return [0.0, 1.0, 0.0];
            }
        }
        let len = (dx * dx + 1.0 + dz * dz).sqrt();
        [-dx / len, 1.0 / len, -dz / len]
    }

    pub fn target(&self, id: &str) -> Option<&Target> {
        self.targets.iter().find(|t| t.id == id)
    }
}

impl Target {
    /// The position at `t` seconds: `position` without a track, otherwise the linear
    /// interpolation of the keys, holding the first before it and the last after.
    pub fn position_at(&self, timeline: &Timeline, t: f32) -> Result<[f32; 3]> {
        let Some(keys) = self.track.as_ref().filter(|k| !k.is_empty()) else {
            return Ok(self.position);
        };
        let times = keys.iter().map(|k| timeline.seconds(&k.at)).collect::<Result<Vec<f32>>>()?;
        if t <= times[0] {
            return Ok(keys[0].position);
        }
        let last = keys.len() - 1;
        if t >= times[last] {
            return Ok(keys[last].position);
        }
        let i = times.partition_point(|&x| x <= t) - 1;
        let (a, b) = (&keys[i], &keys[i + 1]);
        let dt = times[i + 1] - times[i];
        if dt <= 0.0 {
            return Ok(b.position);
        }
        let s = (t - times[i]) / dt;
        Ok([0, 1, 2].map(|j| a.position[j] * (1.0 - s) + b.position[j] * s))
    }
}

fn finite(vals: &[f32]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

/// Structural checks of a scene (`motion.scene`, `motion.id`). Target key order is checked by
/// the performance validator, which knows the beats.
pub fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let bad = |m: String| Diagnostic::error("motion.scene", m);
    match &scene.ground {
        Ground::Flat { height } => {
            if !height.is_finite() {
                out.push(bad("flat ground height is not finite".into()));
            }
        }
        Ground::Heightfield { origin, cell, columns, rows, heights } => {
            if (*columns as usize) * (*rows as usize) != heights.len() || *columns == 0 || *rows == 0 {
                out.push(bad(format!("height field of {columns} x {rows} holds {} heights", heights.len())));
            }
            if !(cell.is_finite() && *cell > 0.0 && finite(origin) && finite(heights)) {
                out.push(bad("height field has a non-positive cell or non-finite values".into()));
            }
        }
        Ground::Ramp { origin, direction_deg, slope, base } => {
            if !finite(origin) || !finite(&[*direction_deg, *slope, *base]) {
                out.push(bad("ramp has non-finite values".into()));
            }
        }
        Ground::Steps { origin, direction_deg, run, rise, .. } => {
            if !(finite(origin) && finite(&[*direction_deg, *rise]) && run.is_finite() && *run > 0.0) {
                out.push(bad("steps have non-finite values or a non-positive run".into()));
            }
        }
        Ground::Bumps { amplitude, wavelength, .. } => {
            if !(amplitude.is_finite() && wavelength.is_finite() && *wavelength > 0.0) {
                out.push(bad("bumps have a non-finite amplitude or a non-positive wavelength".into()));
            }
        }
    }
    let mut ids = BTreeSet::new();
    for s in &scene.surfaces {
        if !is_slug(&s.id) {
            out.push(Diagnostic::error("motion.id", format!("surface id `{}` is malformed", s.id)).subject(s.id.as_str()));
        }
        if !ids.insert(s.id.as_str()) {
            out.push(bad(format!("surface id `{}` is used twice", s.id)).subject(s.id.as_str()));
        }
        let ok = match &s.shape {
            Shape::Box { center, size, yaw_deg } => finite(center) && finite(size) && yaw_deg.is_finite() && size.iter().all(|v| *v >= 0.0),
            Shape::Disc { center, radius, height } => finite(center) && radius.is_finite() && *radius >= 0.0 && height.is_finite(),
        };
        if !ok {
            out.push(bad(format!("surface `{}` has non-finite or negative dimensions", s.id)).subject(s.id.as_str()));
        }
    }
    let mut ids = BTreeSet::new();
    for t in &scene.targets {
        if !is_slug(&t.id) {
            out.push(Diagnostic::error("motion.id", format!("target id `{}` is malformed", t.id)).subject(t.id.as_str()));
        }
        if !ids.insert(t.id.as_str()) {
            out.push(bad(format!("target id `{}` is used twice", t.id)).subject(t.id.as_str()));
        }
        let keys_ok = t.track.iter().flatten().all(|k| finite(&k.position));
        if !(finite(&t.position) && t.radius.is_finite() && t.radius >= 0.0 && keys_ok) {
            out.push(bad(format!("target `{}` has non-finite values", t.id)).subject(t.id.as_str()));
        }
    }
    out
}
