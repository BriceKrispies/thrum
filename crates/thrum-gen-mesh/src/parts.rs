//! Analytic parts (docs/organism.md, section 3.4): small crisp structures the
//! volumetric surface cannot resolve, tessellated from their description and
//! appended after the continuous surface, each as its own closed component.
//!
//! Every part is built the same way: a lattice of unique positions and a list
//! of rectangular patches whose rows index the lattice. A row whose entries
//! are all the same lattice point is a pole and yields a triangle fan. Patches
//! that meet share lattice points, so their copies of a shared vertex are
//! bit-identical and weld into one closed 2-manifold. Orientation is made
//! consistent by propagating it across shared edges and then made outward by
//! the sign of the enclosed volume. Normals are averaged per smoothing group,
//! so patch borders between groups (a claw's base, a hoof's sole) stay crisp.
//! Each patch gets its own rectangle in the part's UV chart.

use crate::field::any_perpendicular;
use glam::{DVec3, Vec3};
use std::f32::consts::PI;
use thrum_gen_core::{AnatomyGraph, MeshQuality, OntogenError, Part, PartKind, Result, Tissue};

/// Inner radius of an eyelid shell relative to the eye radius.
pub const EYELID_INNER: f32 = 1.06;
/// Thickness of an eyelid shell relative to the eye radius.
pub const EYELID_THICKNESS: f32 = 0.06;
/// Angle past the forward pole at which a fully closed lid's edge rests.
const LID_OVERLAP: f32 = 0.12;
/// Angular gap left at each canthus (the lid's hinge points), in radians.
const LID_CANTHUS: f32 = 0.2;

/// One tessellated part in model space.
#[derive(Clone)]
pub(crate) struct BuiltPart {
    pub name: String,
    pub bone: String,
    pub node: usize,
    pub center: Vec3,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// Metric chart coordinates; the chart's lower corner is the origin.
    pub uvs: Vec<[f64; 2]>,
    pub tris: Vec<[u32; 3]>,
    pub zones: Vec<String>,
    pub tissue: Tissue,
    /// The part's +Y (flow direction) and +Z (fallback where +Y is normal to the surface).
    pub flow_axis: Vec3,
    pub flow_fallback: Vec3,
    /// Semantic part id when the part is not one of its node's declared parts (the open mouth's
    /// tongue and teeth); `None` derives it from the node's part.
    pub id: Option<String>,
    /// The open mouth's parts: their jaw pose for the `jaw_open` / `jaw_close` blend shapes.
    pub jaw: Option<crate::mouth::PartJaw>,
}

/// Tessellate a builder into a part (the open mouth's tongue and teeth, which no graph node
/// declares).
pub(crate) fn finish_built(
    b: Builder,
    name: String,
    bone: String,
    node: usize,
    center: Vec3,
    tissue: Tissue,
    flow_axis: Vec3,
    flow_fallback: Vec3,
) -> BuiltPart {
    let t = b.finish(center);
    BuiltPart {
        name,
        bone,
        node,
        center,
        positions: t.positions,
        normals: t.normals,
        uvs: t.uvs,
        tris: t.tris,
        zones: t.zones,
        tissue,
        flow_axis,
        flow_fallback,
        id: None,
        jaw: None,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub c: Vec3,
    pub x: Vec3,
    pub y: Vec3,
    pub z: Vec3,
}

/// Orthonormal frame of a part: +Y as given, +Z made perpendicular to it, +X perpendicular
/// to both with the sign of the given X (so the given handedness is kept).
pub(crate) fn frame(part: &Part) -> Frame {
    let c = Vec3::from_array(part.center);
    let y = Vec3::from_array(part.axes[1]).try_normalize().unwrap_or(Vec3::Z);
    let z0 = Vec3::from_array(part.axes[2]);
    let z = (z0 - y * z0.dot(y)).try_normalize().unwrap_or_else(|| any_perpendicular(y));
    let x0 = Vec3::from_array(part.axes[0]);
    let cr = y.cross(z);
    let x = if x0.dot(cr) < 0.0 { -cr } else { cr };
    Frame { c, x, y, z }
}

fn mean_radius(part: &Part) -> f32 {
    (part.size[0] + part.size[1] + part.size[2]) / 3.0
}

/// Segments around a revolution and bands along a profile, per quality.
pub(crate) fn resolution(quality: MeshQuality) -> (usize, usize) {
    match quality {
        MeshQuality::Low => (12, 6),
        MeshQuality::Medium => (16, 8),
        MeshQuality::High => (24, 12),
    }
}

struct Patch {
    rows: Vec<Vec<u32>>,
    group: usize,
    zone: String,
}

#[derive(Default)]
pub(crate) struct Builder {
    pub pts: Vec<Vec3>,
    patches: Vec<Patch>,
}

struct Tess {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<[f64; 2]>,
    tris: Vec<[u32; 3]>,
    zones: Vec<String>,
}

impl Builder {
    pub(crate) fn point(&mut self, p: Vec3) -> u32 {
        self.pts.push(p);
        (self.pts.len() - 1) as u32
    }

    /// A closed ring `center + e1 cos φ + e2 sin φ` as a patch row (first point repeated at the end).
    pub(crate) fn ring(&mut self, center: Vec3, e1: Vec3, e2: Vec3, segs: usize) -> Vec<u32> {
        let mut row: Vec<u32> = (0..segs)
            .map(|j| {
                let a = 2.0 * PI * j as f32 / segs as f32;
                self.point(center + e1 * a.cos() + e2 * a.sin())
            })
            .collect();
        row.push(row[0]);
        row
    }

    pub(crate) fn patch(&mut self, rows: Vec<Vec<u32>>, group: usize, zone: &str) {
        if rows.len() >= 2 && rows.iter().all(|r| r.len() == rows[0].len() && r.len() >= 2) {
            self.patches.push(Patch { rows, group, zone: zone.to_string() });
        }
    }

    /// Triangulate, orient outward, average normals per smoothing group and lay out the chart.
    fn finish(self, center: Vec3) -> Tess {
        struct Tri {
            patch: usize,
            nodes: [(usize, usize); 3],
            lat: [u32; 3],
        }
        let mut tris: Vec<Tri> = Vec::new();
        for (pi, patch) in self.patches.iter().enumerate() {
            let id = |n: (usize, usize)| patch.rows[n.0][n.1];
            for r in 0..patch.rows.len() - 1 {
                for c in 0..patch.rows[0].len() - 1 {
                    let (a, b, cc, d) = ((r, c), (r, c + 1), (r + 1, c + 1), (r + 1, c));
                    let top = id(a) == id(b);
                    let bottom = id(cc) == id(d);
                    let mut push = |n: [(usize, usize); 3]| {
                        let lat = [id(n[0]), id(n[1]), id(n[2])];
                        if lat[0] != lat[1] && lat[1] != lat[2] && lat[0] != lat[2] {
                            tris.push(Tri { patch: pi, nodes: n, lat });
                        }
                    };
                    if top && bottom {
                        continue;
                    } else if top {
                        push([a, cc, d]);
                    } else if bottom {
                        push([a, b, cc]);
                    } else {
                        push([a, b, cc]);
                        push([a, cc, d]);
                    }
                }
            }
        }

        // Consistent orientation by propagation across shared lattice edges.
        let nt = tris.len();
        let mut edges: Vec<(u32, u32, u32, bool)> = Vec::with_capacity(nt * 3);
        for (t, tri) in tris.iter().enumerate() {
            for e in 0..3 {
                let (a, b) = (tri.lat[e], tri.lat[(e + 1) % 3]);
                edges.push((a.min(b), a.max(b), t as u32, a < b));
            }
        }
        edges.sort_unstable();
        let mut adj: Vec<Vec<(u32, bool)>> = vec![Vec::new(); nt];
        let mut i = 0;
        while i < edges.len() {
            let mut j = i + 1;
            while j < edges.len() && edges[j].0 == edges[i].0 && edges[j].1 == edges[i].1 {
                j += 1;
            }
            if j - i == 2 {
                let (t1, t2) = (edges[i].2, edges[i + 1].2);
                let same = edges[i].3 == edges[i + 1].3;
                adj[t1 as usize].push((t2, same));
                adj[t2 as usize].push((t1, same));
            }
            i = j;
        }
        let mut flip: Vec<Option<bool>> = vec![None; nt];
        let mut stack: Vec<usize> = Vec::new();
        for s in 0..nt {
            if flip[s].is_some() {
                continue;
            }
            flip[s] = Some(false);
            stack.push(s);
            while let Some(t) = stack.pop() {
                let ft = flip[t].unwrap_or(false);
                for &(nb, same) in &adj[t] {
                    if flip[nb as usize].is_none() {
                        flip[nb as usize] = Some(ft ^ same);
                        stack.push(nb as usize);
                    }
                }
            }
        }
        let mut flip: Vec<bool> = flip.into_iter().map(|f| f.unwrap_or(false)).collect();
        let cd = center.as_dvec3();
        let volume: f64 = tris
            .iter()
            .zip(flip.iter())
            .map(|(t, &f)| {
                let p = |k: usize| self.pts[t.lat[k] as usize].as_dvec3() - cd;
                let v = p(0).dot(p(1).cross(p(2))) / 6.0;
                if f {
                    -v
                } else {
                    v
                }
            })
            .sum();
        if volume < 0.0 {
            flip.iter_mut().for_each(|f| *f = !*f);
        }
        let mut patch_flip = vec![false; self.patches.len()];
        let mut seen = vec![false; self.patches.len()];
        for (t, tri) in tris.iter().enumerate() {
            if !seen[tri.patch] {
                seen[tri.patch] = true;
                patch_flip[tri.patch] = flip[t];
            }
        }

        // Chart layout: patches stacked vertically, each sized by its metric extent.
        let dist = |a: u32, b: u32| (self.pts[a as usize].as_dvec3() - self.pts[b as usize].as_dvec3()).length();
        let mut dims: Vec<[f64; 2]> = Vec::with_capacity(self.patches.len());
        for p in &self.patches {
            let w = p.rows.iter().map(|r| r.windows(2).map(|e| dist(e[0], e[1])).sum::<f64>()).fold(0.0f64, f64::max);
            let cols = p.rows[0].len();
            let h = (0..cols).map(|c| p.rows.windows(2).map(|e| dist(e[0][c], e[1][c])).sum::<f64>()).fold(0.0f64, f64::max);
            dims.push([w.max(1.0e-6), h.max(1.0e-6)]);
        }
        let largest = dims.iter().map(|d| d[0].max(d[1])).fold(0.0f64, f64::max);
        let gap = 0.05 * largest;
        let mut offsets = Vec::with_capacity(dims.len());
        let mut y = 0.0f64;
        for d in &dims {
            offsets.push(y);
            y += d[1] + gap;
        }

        // Output vertices: one per referenced patch grid node.
        let groups = self.patches.iter().map(|p| p.group).max().unwrap_or(0) + 1;
        let npts = self.pts.len();
        let mut acc = vec![DVec3::ZERO; groups * npts];
        let mut index: Vec<Vec<u32>> = self.patches.iter().map(|p| vec![u32::MAX; p.rows.len() * p.rows[0].len()]).collect();
        let mut out = Tess { positions: Vec::new(), normals: Vec::new(), uvs: Vec::new(), tris: Vec::with_capacity(nt), zones: Vec::new() };
        let mut out_key: Vec<usize> = Vec::new();
        for (t, tri) in tris.iter().enumerate() {
            let patch = &self.patches[tri.patch];
            let cols = patch.rows[0].len();
            let mut v = [0u32; 3];
            for k in 0..3 {
                let (r, c) = tri.nodes[k];
                let slot = &mut index[tri.patch][r * cols + c];
                if *slot == u32::MAX {
                    *slot = out.positions.len() as u32;
                    let lat = tri.lat[k] as usize;
                    out.positions.push(self.pts[lat]);
                    let d = dims[tri.patch];
                    let mut u = c as f64 / (cols - 1) as f64 * d[0];
                    if patch_flip[tri.patch] {
                        u = d[0] - u;
                    }
                    let vv = r as f64 / (patch.rows.len() - 1) as f64 * d[1] + offsets[tri.patch];
                    out.uvs.push([u, vv]);
                    out.zones.push(patch.zone.clone());
                    out_key.push(patch.group * npts + lat);
                }
                v[k] = *slot;
            }
            if flip[t] {
                v.swap(1, 2);
            }
            let p = |k: usize| out.positions[v[k] as usize].as_dvec3();
            let n = (p(1) - p(0)).cross(p(2) - p(0));
            for k in 0..3 {
                acc[out_key[v[k] as usize]] += n;
            }
            out.tris.push(v);
        }
        out.normals = out
            .positions
            .iter()
            .zip(out_key.iter())
            .map(|(p, &key)| {
                let n = acc[key].normalize_or_zero();
                if n == DVec3::ZERO {
                    (*p - center).try_normalize().unwrap_or(Vec3::Y)
                } else {
                    n.as_vec3()
                }
            })
            .collect();
        out
    }
}

pub(crate) fn zone_or(part: &Part, default: &str) -> String {
    if part.zone.is_empty() {
        default.to_string()
    } else {
        part.zone.clone()
    }
}

fn eyeball(part: &Part, quality: MeshQuality) -> Builder {
    let f = frame(part);
    // A bulging cornea (the face vocabulary's `eye.bulge`) stretches the front half along the gaze.
    let bulge = part.size[1] != part.size[0];
    let r = if bulge { part.size[0] } else { mean_radius(part) };
    let front = if bulge { part.size[1] / part.size[0].max(1e-9) } else { 1.0 };
    let (segs, bands) = resolution(quality);
    let p0 = part.params[0];
    let p1 = part.params[1];
    // Pupil shape (`pupil.shape`): 0 round, 0.5 oval, 1 a vertical slit; the pupil's polar radius
    // narrows sideways, and the rings between it and the iris rim follow.
    let squash = if part.params[2].is_finite() { 1.0 - 0.85 * part.params[2].clamp(0.0, 1.0) } else { 1.0 };
    let iris = if p0.is_finite() { p0.clamp(0.0, 0.98).asin() } else { 0.0 };
    let pupil = if p1.is_finite() { p1.clamp(0.0, 0.98).asin().min(iris) } else { 0.0 };
    let mut bounds: Vec<(f32, &str)> = Vec::new();
    if pupil > 0.03 {
        bounds.push((pupil, "pupil"));
    }
    if iris > pupil + 0.03 || (iris > 0.03 && bounds.is_empty()) {
        bounds.push((iris, "iris"));
    }
    let step = PI / bands as f32;
    let mut angles: Vec<f32> = (1..bands).map(|k| k as f32 * step).filter(|a| bounds.iter().all(|(b, _)| (a - b).abs() > 0.4 * step)).collect();
    angles.extend(bounds.iter().map(|(b, _)| *b));
    angles.sort_by(f32::total_cmp);

    let mut b = Builder::default();
    let apex = b.point(f.c + f.y * (r * front));
    let mut rows: Vec<(f32, Vec<u32>)> = vec![(0.0, vec![apex; segs + 1])];
    let along = |a: f32| if a.cos() > 0.0 { front } else { 1.0 };
    for &a in &angles {
        let row = if squash < 1.0 && a < iris && pupil > 0.03 {
            // Polar angle per direction: the pupil an ellipse narrowed across, the iris rim round.
            let mut row: Vec<u32> = (0..segs)
                .map(|j| {
                    let phi = 2.0 * PI * j as f32 / segs as f32;
                    let k = 1.0 / ((phi.cos() / squash).powi(2) + phi.sin().powi(2)).sqrt();
                    let ae = if a <= pupil { a * k } else { pupil * k + (a - pupil) * (iris - pupil * k) / (iris - pupil).max(1e-6) };
                    b.point(f.c + f.y * (r * ae.cos() * along(ae)) + (f.x * phi.cos() + f.z * phi.sin()) * (r * ae.sin()))
                })
                .collect();
            row.push(row[0]);
            row
        } else {
            b.ring(f.c + f.y * (r * a.cos() * along(a)), f.x * (r * a.sin()), f.z * (r * a.sin()), segs)
        };
        rows.push((a, row));
    }
    let back = b.point(f.c - f.y * r);
    rows.push((PI, vec![back; segs + 1]));

    let sclera = zone_or(part, "eye");
    let mut start = 0usize;
    for (angle, zone) in &bounds {
        let Some(end) = rows.iter().position(|(a, _)| a == angle) else { continue };
        if end > start {
            b.patch(rows[start..=end].iter().map(|(_, r)| r.clone()).collect(), 0, zone);
            start = end;
        }
    }
    b.patch(rows[start..].iter().map(|(_, r)| r.clone()).collect(), 0, &sclera);
    b
}

/// Rest angle of a lid's free edge, its angular coverage and its closed angle, measured on
/// the eye from the lid's side (+Z for the upper lid, -Z for the lower) towards +Y.
fn lid_angles(part: &Part) -> (f32, f32, f32) {
    let closure = if part.params[0].is_finite() { part.params[0].clamp(0.0, 1.0) } else { 0.0 };
    let coverage = if part.params[1].is_finite() && part.params[1] > 0.0 { part.params[1].clamp(0.3, 2.6) } else { 1.2 };
    let closed = 0.5 * PI + LID_OVERLAP;
    (closure * closed, coverage, closed)
}

/// Signed angle, about the part's X axis (`axes[0]` orthonormalised, right-hand rule) through
/// the part's centre, that takes an eyelid from its rest pose to fully closed over the eye's
/// forward pole. Zero for parts that are not eyelids.
pub fn eyelid_closing_angle(part: &Part) -> f32 {
    let upper = match part.kind {
        PartKind::EyelidUpper => true,
        PartKind::EyelidLower => false,
        _ => return 0.0,
    };
    let f = frame(part);
    let e1 = if upper { f.z } else { -f.z };
    let hinge = e1.cross(f.y);
    let (rest, _, closed) = lid_angles(part);
    let sign = if hinge.dot(f.x) < 0.0 { -1.0 } else { 1.0 };
    sign * (closed - rest)
}

/// A lid: a closed shell of constant thickness on a sphere around the eye, bounded by two
/// half-planes through the hinge axis (X) and by a small gap at each canthus, so rotating it
/// about X slides it over the eye.
fn eyelid(part: &Part, quality: MeshQuality, upper: bool) -> Builder {
    let f = frame(part);
    let r = mean_radius(part);
    let (segs, bands) = resolution(quality);
    let ri = EYELID_INNER * r;
    let ro = ri + EYELID_THICKNESS * r;
    let e1 = if upper { f.z } else { -f.z };
    let e2 = f.y;
    let (rest, coverage, _) = lid_angles(part);
    let phi0 = rest - coverage;
    let ns = segs / 2;
    let nt = bands;
    let mut b = Builder::default();
    let mut lat = vec![0u32; (ns + 1) * (nt + 1) * 2];
    let at = |i: usize, j: usize, k: usize| (k * (nt + 1) + j) * (ns + 1) + i;
    for k in 0..2 {
        let radius = if k == 0 { ri } else { ro };
        for j in 0..=nt {
            let phi = phi0 + coverage * j as f32 / nt as f32;
            let dir = e1 * phi.cos() + e2 * phi.sin();
            for i in 0..=ns {
                let theta = LID_CANTHUS + (PI - 2.0 * LID_CANTHUS) * i as f32 / ns as f32;
                lat[at(i, j, k)] = b.point(f.c + (f.x * theta.cos() + dir * theta.sin()) * radius);
            }
        }
    }
    let zone = zone_or(part, "eyelid");
    let grid =
        |rows: usize, cols: usize, g: &dyn Fn(usize, usize) -> u32| -> Vec<Vec<u32>> { (0..rows).map(|r| (0..cols).map(|c| g(r, c)).collect()).collect() };
    let outer = grid(nt + 1, ns + 1, &|j, i| lat[at(i, j, 1)]);
    let inner = grid(nt + 1, ns + 1, &|j, i| lat[at(i, j, 0)]);
    let back = grid(2, ns + 1, &|k, i| lat[at(i, 0, k)]);
    let edge = grid(2, ns + 1, &|k, i| lat[at(i, nt, k)]);
    let end0 = grid(2, nt + 1, &|k, j| lat[at(0, j, k)]);
    let end1 = grid(2, nt + 1, &|k, j| lat[at(ns, j, k)]);
    for (g, rows) in [outer, inner, back, edge, end0, end1].into_iter().enumerate() {
        b.patch(rows, g, &zone);
    }
    b
}

/// A tapering cone along +Y from a closed base at `-size.y` to a tip at `+size.y`, bent
/// towards -Z by `curve` radians over its length.
pub(crate) fn cone(part: &Part, quality: MeshQuality, curve: f32, taper: f32, zone: &str) -> Builder {
    let f = frame(part);
    let (segs, bands) = resolution(quality);
    let len = 2.0 * part.size[1];
    let base = f.c - f.y * part.size[1];
    let (a0, b0) = (part.size[0], part.size[2]);
    let limit = (len / (1.5 * a0.max(b0))).min(2.5);
    let kappa = if curve.is_finite() { curve.clamp(-limit, limit) } else { 0.0 };
    let along = |s: f32| -> (Vec3, Vec3) {
        if kappa.abs() < 1.0e-4 {
            (base + f.y * (len * s), f.z)
        } else {
            let th = kappa * s;
            let c = base + f.y * (len * th.sin() / kappa) - f.z * (len * (1.0 - th.cos()) / kappa);
            (c, f.z * th.cos() + f.y * th.sin())
        }
    };
    let mut b = Builder::default();
    let base_id = b.point(base);
    let nr = bands;
    let mut wall: Vec<Vec<u32>> = Vec::with_capacity(nr + 1);
    for i in 0..nr {
        let s = i as f32 / nr as f32;
        let (c, n) = along(s);
        let k = (1.0 - s).powf(taper);
        wall.push(b.ring(c, f.x * (a0 * k), n * (b0 * k), segs));
    }
    let tip = b.point(along(1.0).0);
    wall.push(vec![tip; segs + 1]);
    let disc = vec![vec![base_id; segs + 1], wall[0].clone()];
    b.patch(disc, 1, zone);
    b.patch(wall, 0, zone);
    b
}

/// A truncated cone along Y: flat sole (`size.x` × `size.z`) at the +Y end, a narrower
/// closed top at the -Y end.
fn hoof(part: &Part, quality: MeshQuality) -> Builder {
    let f = frame(part);
    let (segs, _) = resolution(quality);
    let (a0, b0, h) = (part.size[0], part.size[2], part.size[1]);
    let zone = zone_or(part, "hoof");
    let mut b = Builder::default();
    let sole_c = f.c + f.y * h;
    let top_c = f.c - f.y * h;
    let sole = b.point(sole_c);
    let sole_ring = b.ring(sole_c, f.x * a0, f.z * b0, segs);
    let mid_ring = b.ring(f.c, f.x * (0.875 * a0), f.z * (0.875 * b0), segs);
    let top_ring = b.ring(top_c, f.x * (0.75 * a0), f.z * (0.75 * b0), segs);
    let top = b.point(top_c);
    b.patch(vec![vec![sole; segs + 1], sole_ring.clone()], 1, &zone);
    b.patch(vec![sole_ring, mid_ring, top_ring.clone()], 0, &zone);
    b.patch(vec![top_ring, vec![top; segs + 1]], 2, &zone);
    b
}

/// Check one part's description.
pub(crate) fn check_part(node: &str, segments: usize, part: &Part) -> Result<()> {
    let finite = |v: &[f32]| v.iter().all(|x| x.is_finite());
    let ok = finite(&part.center) && part.axes.iter().all(|a| finite(a)) && finite(&part.size) && finite(&part.params);
    let err = |what: &str| {
        Err(OntogenError::new("mesh.invalid_part", format!("part `{}` of node `{node}` {what}", part.name))
            .subjects([node.to_string(), format!("{node}:{}", part.name)])
            .hint("parts need finite values, positive sizes, independent axes and a segment of their node"))
    };
    if !ok {
        return err("has non-finite values");
    }
    if part.size.iter().any(|s| *s <= 0.0) {
        return err("has a non-positive size");
    }
    if part.segment as usize >= segments {
        return err("names a segment the node does not have");
    }
    let y = Vec3::from_array(part.axes[1]);
    let z = Vec3::from_array(part.axes[2]);
    if y.length() < 1.0e-6 || y.cross(z).length() < 1.0e-6 * y.length() * z.length().max(1.0e-6) {
        return err("has degenerate axes");
    }
    Ok(())
}

/// Tessellate every part of the graph, in node order and declaration order.
/// With `skip_lids`, eyelid shells are left out (the head cage models the lids).
pub(crate) fn build_parts(graph: &AnatomyGraph, quality: MeshQuality, skip_lids: bool) -> Result<Vec<BuiltPart>> {
    build_parts_except(graph, quality, skip_lids, &[])
}

/// Like [`build_parts`], also leaving out the loft parts of nodes flagged in `skip_lofts` (nodes
/// whose surface the designed body cage builds, such as the tail).
pub(crate) fn build_parts_except(graph: &AnatomyGraph, quality: MeshQuality, skip_lids: bool, skip_lofts: &[bool]) -> Result<Vec<BuiltPart>> {
    let mut out = Vec::new();
    // The head form ears grow out of, for an archetype with a face cage (docs/head-sculpt.md).
    let form = thrum_gen_design::head_form::selected(graph).then(|| thrum_gen_design::head_form::HeadForm::from_graph(graph)).flatten();
    let host = |p: Vec3| form.as_ref().map_or(f32::MAX, |f| f.sdf_world(p));
    for (ni, node) in graph.nodes.iter().enumerate() {
        for part in &node.parts {
            if skip_lids && matches!(part.kind, PartKind::EyelidUpper | PartKind::EyelidLower) {
                continue;
            }
            if part.kind == PartKind::Loft && skip_lofts.get(ni).copied().unwrap_or(false) {
                continue;
            }
            check_part(&node.id, node.segments.len(), part)?;
            let bone = node.segments[part.segment as usize].id.clone();
            let b = match part.kind {
                PartKind::Eyeball => eyeball(part, quality),
                PartKind::EyelidUpper => eyelid(part, quality, true),
                PartKind::EyelidLower => eyelid(part, quality, false),
                // A blunt oval nail (`params[1] = 1`) instead of a pointed claw.
                PartKind::Claw if part.params[1].is_finite() && part.params[1] > 0.5 => crate::loft::rounded_lobe(part, quality, 0.3, "claw"),
                PartKind::Claw => cone(part, quality, part.params[0], 0.85, &zone_or(part, "claw")),
                PartKind::Tooth => cone(part, quality, 0.0, 1.0, &zone_or(part, "tooth")),
                PartKind::Hoof => hoof(part, quality),
                PartKind::Loft if form.is_some() && node.kind == thrum_gen_core::StructureKind::Ear => crate::loft::loft_on(part, quality, Some(&host)),
                PartKind::Loft => crate::loft::loft(part, quality),
                PartKind::Clump => crate::loft::clump(part, quality),
                PartKind::FootCage => crate::loft::foot_cage(part, quality),
            };
            let f = frame(part);
            let t = b.finish(f.c);
            out.push(BuiltPart {
                name: format!("{}:{}", node.id, part.name),
                bone,
                node: ni,
                center: f.c,
                positions: t.positions,
                normals: t.normals,
                uvs: t.uvs,
                tris: t.tris,
                zones: t.zones,
                tissue: part.tissue,
                flow_axis: f.y,
                flow_fallback: f.z,
                id: None,
                jaw: None,
            });
        }
    }
    Ok(out)
}
