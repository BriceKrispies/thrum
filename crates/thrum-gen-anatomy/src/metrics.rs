//! Derived body metrics (docs/organism.md, section 3.6): mass, centre of mass,
//! support polygon, load share per supporting limb, and the functional checks
//! that read them.

use crate::geom::{ellipsoid_low, lerp, segment_frame, segment_length, v3};
use crate::library::vertebrate_limb::{is_resting_support, is_support};
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Diagnostic, PartKind, SectionShape, StructureKind, Tissue};

/// Largest compressive stress (Pa) a supporting limb's narrowest section may carry.
pub const LIMB_STRESS_LIMIT: f32 = 250_000.0;
/// Largest mean ground pressure (Pa) under a foot.
pub const CONTACT_PRESSURE_LIMIT: f32 = 100_000.0;
/// Largest bending stress (Pa) at the root of the neck from the weight of the head.
pub const NECK_STRESS_LIMIT: f32 = 120_000.0;

const G: f32 = 9.81;
/// Share of a mass's or part's ellipsoid counted as extra volume (they are mostly embedded).
const EMBEDDED: f32 = 0.5;
/// A contact surface is anything within this height of the ground.
const CONTACT_EPS: f32 = 0.002;

/// Tissue density in kg/m³.
pub fn tissue_density(t: Tissue) -> f32 {
    match t {
        Tissue::Soft => 1000.0,
        Tissue::Muscle => 1060.0,
        Tissue::Fat => 920.0,
        Tissue::Bone => 1400.0,
        Tissue::Keratin => 1300.0,
        Tissue::Pad => 1050.0,
        Tissue::Cartilage => 1100.0,
        Tissue::Membrane => 1050.0,
        Tissue::Eye => 1010.0,
        Tissue::Fur => 100.0,
    }
}

/// Estimated mechanics of a compiled body.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyMetrics {
    pub mass_kg: f32,
    pub center_of_mass: [f32; 3],
    /// Convex hull of the ground contacts as `[x, z]` points, counter-clockwise seen from above.
    pub support_polygon: Vec<[f32; 2]>,
    /// Share of the body weight carried by each supporting limb node (sums to 1).
    pub load_share: BTreeMap<String, f32>,
    /// Ground contact area (m²) of each supporting limb node.
    pub contact_area: BTreeMap<String, f32>,
    /// Mean ground pressure (Pa) under each supporting limb node.
    pub contact_pressure: BTreeMap<String, f32>,
    /// Compressive stress (Pa) in the narrowest section of each supporting limb node.
    pub limb_stress: BTreeMap<String, f32>,
    /// Mass of the head and everything attached to it.
    pub head_mass_kg: f32,
    /// Bending stress (Pa) at the neck root from the head's weight; `None` without a neck.
    pub neck_stress: Option<f32>,
}

/// Cross-section area of a shaped section.
pub(crate) fn section_area(r: [f32; 2], sh: &SectionShape) -> f32 {
    let k = lerp(std::f32::consts::PI, 3.6, sh.square.clamp(0.0, 1.0)) * (1.0 - 0.12 * (sh.pinch_top + sh.pinch_bottom));
    r[0] * r[1] * 0.5 * (sh.dorsal + sh.ventral) * k
}

/// Volume-weighted centroid accumulation of one node: `(mass, mass * position)`.
fn node_mass(n: &AnatomyNode) -> (f32, Vec3) {
    let mut m = 0.0f32;
    let mut mp = Vec3::ZERO;
    let rho = tissue_density(n.tissue);
    for s in &n.segments {
        let l = segment_length(s);
        let a0 = section_area(s.radii_start, &s.shape_start);
        let a1 = section_area(s.radii_end, &s.shape_end);
        let g = (a0 * a1).max(0.0).sqrt();
        let vol = l / 3.0 * (a0 + g + a1);
        let denom = (a0 + g + a1).max(1e-12);
        let along = (a0 + 2.0 * g + 3.0 * a1) / (4.0 * denom);
        let fr = segment_frame(s);
        // The deeper side of a dorsal/ventral section carries more volume.
        let b = 0.5 * (s.radii_start[1] + s.radii_end[1]);
        let (dd, vv) = (0.5 * (s.shape_start.dorsal + s.shape_end.dorsal), 0.5 * (s.shape_start.ventral + s.shape_end.ventral));
        let off = 4.0 * b / (3.0 * std::f32::consts::PI) * (dd * dd - vv * vv) / (dd + vv).max(1e-6);
        let c = v3(s.start).lerp(v3(s.end), along) + fr.z * off;
        m += vol * rho;
        mp += c * (vol * rho);
    }
    for b in &n.blobs {
        let vol = 4.0 / 3.0 * std::f32::consts::PI * b.radii[0] * b.radii[1] * b.radii[2] * EMBEDDED;
        let w = vol * tissue_density(b.tissue) * if b.subtract { -1.0 } else { 1.0 };
        m += w;
        mp += v3(b.center) * w;
    }
    // A foot cage is an envelope around masses already counted (except a hoof, which is the
    // keratin itself); fur clumps weigh nothing.
    for p in n.parts.iter().filter(|p| p.kind != PartKind::Clump && (p.kind != PartKind::FootCage || p.design == "hoof")) {
        let vol = 4.0 / 3.0 * std::f32::consts::PI * p.size[0] * p.size[1] * p.size[2] * EMBEDDED;
        let w = vol * tissue_density(p.tissue);
        m += w;
        mp += v3(p.center) * w;
    }
    (m.max(0.0), mp)
}

/// Ground contacts of a node: `(centre, two horizontal semi-axes as vectors)`.
fn contacts(n: &AnatomyNode) -> Vec<(Vec3, Vec3, Vec3)> {
    let last = n.segments.len().saturating_sub(1) as u32;
    let mut out = Vec::new();
    let mut ellipse = |center: [f32; 3], axes: &[[f32; 3]; 3], radii: [f32; 3]| {
        // Drop the most vertical axis; the other two span the footprint.
        let vertical = (0..3).max_by(|&a, &b| axes[a][1].abs().total_cmp(&axes[b][1].abs())).unwrap_or(1);
        let h: Vec<Vec3> = (0..3).filter(|k| *k != vertical).map(|k| v3(axes[k]) * radii[k]).collect();
        let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
        out.push((flat(v3(center)), flat(h[0]), flat(h[1])));
    };
    for b in n.blobs.iter().filter(|b| b.tissue == Tissue::Pad && b.segment == last && !b.subtract) {
        if ellipsoid_low(b.center, &b.axes, b.radii) <= CONTACT_EPS {
            ellipse(b.center, &b.axes, b.radii);
        }
    }
    for p in n.parts.iter().filter(|p| (p.kind == PartKind::Hoof || (p.kind == PartKind::FootCage && p.design == "hoof")) && p.segment == last) {
        if ellipsoid_low(p.center, &p.axes, p.size) <= CONTACT_EPS {
            ellipse(p.center, &p.axes, p.size);
        }
    }
    out
}

/// Ground contacts of a structure that rests on the ground along its bones (a supporting tail):
/// every bone end whose section reaches within [`CONTACT_EPS`] of the ground, as a footprint of
/// its half-width across and a quarter of the bone along.
fn resting_contacts(n: &AnatomyNode) -> Vec<(Vec3, Vec3, Vec3)> {
    let mut out = Vec::new();
    for s in &n.segments {
        let along = v3(s.end) - v3(s.start);
        let flat = Vec3::new(along.x, 0.0, along.z);
        let dir = flat.try_normalize().unwrap_or(Vec3::Z);
        let side = Vec3::new(dir.z, 0.0, -dir.x);
        for (c, t) in [(s.start, 0.0), (s.end, 1.0)] {
            if c[1] - crate::geom::section_drop(s, t) <= CONTACT_EPS {
                let r = crate::geom::radii_at(s, t);
                out.push((Vec3::new(c[0], 0.0, c[2]), side * r[0], dir * (0.25 * flat.length()).max(1e-4)));
            }
        }
    }
    out
}

/// Ground contacts of a trunk that rests on its sole (no weight-bearing limbs): the designed
/// trunk sections whose underside reaches within [`CONTACT_EPS`] of the ground, each a footprint
/// as wide as the section and as long as the gap to its neighbours.
fn sole_contacts(graph: &AnatomyGraph) -> Vec<(Vec3, Vec3, Vec3)> {
    let Some(trunk) = graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| c.parent.is_none())) else { return Vec::new() };
    let secs = &trunk.sections;
    let mut out = Vec::new();
    for (i, s) in secs.iter().enumerate() {
        let up = v3(s.up).try_normalize().unwrap_or(Vec3::Y);
        if up.y <= 0.25 || s.center[1] - s.bottom * up.y > CONTACT_EPS {
            continue;
        }
        let t = v3(s.tangent);
        let flat_t = Vec3::new(t.x, 0.0, t.z).try_normalize().unwrap_or(Vec3::Z);
        let side = Vec3::new(flat_t.z, 0.0, -flat_t.x);
        let gap = |j: usize| (v3(secs[j].center) - v3(s.center)).length();
        let half = 0.5 * [i.checked_sub(1).map(gap), secs.get(i + 1).map(|_| gap(i + 1))].into_iter().flatten().fold(0.0f32, f32::max);
        out.push((Vec3::new(s.center[0], 0.0, s.center[2]), side * s.half_width, flat_t * half.max(1e-4)));
    }
    out
}

fn hull(mut pts: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut lower: Vec<[f32; 2]> = Vec::new();
    for p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], *p) <= 0.0 {
            lower.pop();
        }
        lower.push(*p);
    }
    let mut upper: Vec<[f32; 2]> = Vec::new();
    for p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], *p) <= 0.0 {
            upper.pop();
        }
        upper.push(*p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// True when `p` lies inside (or on) the convex polygon given counter-clockwise.
pub(crate) fn inside_polygon(poly: &[[f32; 2]], p: [f32; 2], margin: f32) -> bool {
    if poly.len() < 3 {
        return false;
    }
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let (ex, ez) = (b[0] - a[0], b[1] - a[1]);
        let len = (ex * ex + ez * ez).sqrt().max(1e-9);
        let cross = (ex * (p[1] - a[1]) - ez * (p[0] - a[0])) / len;
        if cross < -margin {
            return false;
        }
    }
    true
}

/// Solve the 3×3 system `m x = b` (Cramer's rule); `None` when singular.
fn solve3(m: [[f32; 3]; 3], b: [f32; 3]) -> Option<[f32; 3]> {
    let det = |m: [[f32; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(m);
    if !d.is_finite() || d.abs() < 1e-18 {
        return None;
    }
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        let mut mk = m;
        for r in 0..3 {
            mk[r][k] = b[r];
        }
        *o = det(mk) / d;
    }
    Some(out)
}

/// Static load distribution over support points: the least-norm shares whose
/// weighted centre is the centre of mass, clamped to be non-negative.
fn shares(points: &[[f32; 2]], com: [f32; 2]) -> Vec<f32> {
    let n = points.len();
    if n == 0 {
        return Vec::new();
    }
    let rows: [Vec<f32>; 3] = [vec![1.0; n], points.iter().map(|p| p[0]).collect(), points.iter().map(|p| p[1]).collect()];
    let scale = points.iter().map(|p| p[0].abs().max(p[1].abs())).fold(0.0f32, f32::max).max(0.01);
    let eps = 1e-4 * scale * scale;
    let mut aat = [[0.0f32; 3]; 3];
    for (i, ri) in rows.iter().enumerate() {
        for (j, rj) in rows.iter().enumerate() {
            aat[i][j] = ri.iter().zip(rj).map(|(a, b)| a * b).sum::<f32>() + if i == j { eps * if i == 0 { 0.0 } else { 1.0 } } else { 0.0 };
        }
    }
    let y = solve3(aat, [1.0, com[0], com[1]]);
    let mut s: Vec<f32> = match y {
        Some(y) => (0..n).map(|k| y[0] * rows[0][k] + y[1] * rows[1][k] + y[2] * rows[2][k]).collect(),
        None => vec![1.0 / n as f32; n],
    };
    for v in &mut s {
        if !v.is_finite() || *v < 0.0 {
            *v = 0.0;
        }
    }
    let total: f32 = s.iter().sum();
    if total > 1e-9 {
        for v in &mut s {
            *v /= total;
        }
    } else {
        s = vec![1.0 / n as f32; n];
    }
    s
}

/// Ids of `head` and of every node descending from it.
fn subtree(graph: &AnatomyGraph, root: &str) -> Vec<usize> {
    let mut ids: Vec<&str> = vec![root];
    let mut out = Vec::new();
    for (i, n) in graph.nodes.iter().enumerate() {
        if n.id == root || n.parent.as_deref().is_some_and(|p| ids.contains(&p)) {
            ids.push(&n.id);
            out.push(i);
        }
    }
    out
}

/// Mass, centre of mass, supports and loads of a compiled body.
pub fn body_metrics(graph: &AnatomyGraph) -> BodyMetrics {
    let mut mass = 0.0f32;
    let mut mp = Vec3::ZERO;
    let per_node: Vec<(f32, Vec3)> = graph.nodes.iter().map(node_mass).collect();
    for (m, p) in &per_node {
        mass += m;
        mp += *p;
    }
    let com = if mass > 1e-9 { mp / mass } else { Vec3::ZERO };

    let supports: Vec<&AnatomyNode> = graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb && is_support(&n.role)).collect();
    // Structures that rest on the ground with the feet (a supporting tail) carry a share of the
    // weight too; they are not limbs, so no limb or foot load is reported for them.
    let resting: Vec<&AnatomyNode> = graph.nodes.iter().filter(|n| n.kind != StructureKind::Limb && is_resting_support(&n.role)).collect();
    let mut polygon_pts = Vec::new();
    let mut centres = Vec::new();
    let mut contact_area = BTreeMap::new();
    let mut rest_centres = Vec::new();
    for n in &resting {
        let cs = resting_contacts(n);
        if cs.is_empty() {
            continue;
        }
        let mut centre = Vec3::ZERO;
        for (c, a, b) in &cs {
            centre += *c;
            for k in 0..8 {
                let t = std::f32::consts::TAU * k as f32 / 8.0;
                let p = *c + *a * t.cos() + *b * t.sin();
                polygon_pts.push([p.x, p.z]);
            }
        }
        let centre = centre / cs.len() as f32;
        rest_centres.push((n.id.clone(), [centre.x, centre.z]));
    }
    // A body with no weight-bearing limbs rests on its sole.
    if supports.is_empty() && resting.is_empty() {
        for (c, a, b) in sole_contacts(graph) {
            for k in 0..8 {
                let t = std::f32::consts::TAU * k as f32 / 8.0;
                let p = c + a * t.cos() + b * t.sin();
                polygon_pts.push([p.x, p.z]);
            }
        }
    }
    for n in &supports {
        let cs = contacts(n);
        let mut area = 0.0f32;
        let mut centre = Vec3::ZERO;
        for (c, a, b) in &cs {
            let ar = std::f32::consts::PI * a.length() * b.length();
            area += ar;
            centre += *c * ar;
            for k in 0..8 {
                let t = std::f32::consts::TAU * k as f32 / 8.0;
                let p = *c + *a * t.cos() + *b * t.sin();
                polygon_pts.push([p.x, p.z]);
            }
        }
        let centre = if area > 1e-12 {
            centre / area
        } else {
            let f = n.anchors.get("foot").map_or(Vec3::ZERO, |a| v3(a.position));
            polygon_pts.push([f.x, f.z]);
            f
        };
        centres.push([centre.x, centre.z]);
        contact_area.insert(n.id.clone(), area);
    }
    let support_polygon = hull(polygon_pts);
    let all_centres: Vec<[f32; 2]> = centres.iter().copied().chain(rest_centres.iter().map(|(_, c)| *c)).collect();
    let mut share = shares(&all_centres, [com.x, com.z]);
    let rest_share = share.split_off(centres.len());

    let mut load_share = BTreeMap::new();
    let mut contact_pressure = BTreeMap::new();
    let mut limb_stress = BTreeMap::new();
    for (n, s) in supports.iter().zip(&share) {
        let load = s * mass * G;
        load_share.insert(n.id.clone(), *s);
        let area = contact_area.get(&n.id).copied().unwrap_or(0.0);
        contact_pressure.insert(n.id.clone(), if area > 1e-12 { load / area } else { f32::INFINITY });
        let narrow =
            n.segments.get(1).map(|seg| section_area(seg.radii_start, &seg.shape_start).min(section_area(seg.radii_end, &seg.shape_end))).unwrap_or(f32::MAX);
        limb_stress.insert(n.id.clone(), if narrow > 1e-12 && narrow < f32::MAX { load / narrow } else { f32::INFINITY });
    }
    for ((id, _), s) in rest_centres.iter().zip(&rest_share) {
        load_share.insert(id.clone(), *s);
    }

    let mut head_mass_kg = 0.0;
    let mut neck_stress = None;
    if let Some(h) = graph.nodes.iter().find(|n| n.kind == StructureKind::Head) {
        let idx = subtree(graph, &h.id);
        let (mut hm, mut hp) = (0.0f32, Vec3::ZERO);
        for i in idx {
            hm += per_node[i].0;
            hp += per_node[i].1;
        }
        head_mass_kg = hm;
        if let Some(neck) = graph.nodes.iter().find(|n| n.kind == StructureKind::Neck) {
            if let (Some(seg), true) = (neck.segments.first(), hm > 1e-9) {
                let hc = hp / hm;
                let root = v3(seg.start);
                let lever = Vec3::new(hc.x - root.x, 0.0, hc.z - root.z).length();
                let rz = seg.radii_start[1] * 0.5 * (seg.shape_start.dorsal + seg.shape_start.ventral);
                let z = std::f32::consts::FRAC_PI_4 * seg.radii_start[0] * rz * rz;
                neck_stress = Some(if z > 1e-12 { hm * G * lever / z } else { f32::INFINITY });
            }
        }
    }

    BodyMetrics {
        mass_kg: mass,
        center_of_mass: com.to_array(),
        support_polygon,
        load_share,
        contact_area,
        contact_pressure,
        limb_stress,
        head_mass_kg,
        neck_stress,
    }
}

/// Functional checks: balance (warning), limb and foot load, neck load (errors).
pub(crate) fn functional(graph: &AnatomyGraph, m: &BodyMetrics) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if m.support_polygon.len() >= 3 && !inside_polygon(&m.support_polygon, [m.center_of_mass[0], m.center_of_mass[2]], 0.005) {
        out.push(
            Diagnostic::warning(
                "anatomy.balance",
                format!("the centre of mass ({:.3}, {:.3}) projects outside the support polygon", m.center_of_mass[0], m.center_of_mass[2]),
            )
            .hint("move mass over the feet or widen the stance"),
        );
    }
    for (id, s) in &m.limb_stress {
        if *s > LIMB_STRESS_LIMIT * 1.001 {
            out.push(
                Diagnostic::error("anatomy.load", format!("`{id}` is too slender for its load: {:.0} kPa in its narrowest section", s / 1000.0))
                    .subject(id.clone())
                    .hint("thicken the lower limb or lighten the body"),
            );
        }
    }
    for (id, p) in &m.contact_pressure {
        if *p > CONTACT_PRESSURE_LIMIT * 1.001 {
            out.push(
                Diagnostic::error("anatomy.load", format!("the foot of `{id}` is too small for its load: {:.0} kPa on the ground", p / 1000.0))
                    .subject(id.clone())
                    .hint("widen the foot"),
            );
        }
    }
    if let Some(s) = m.neck_stress {
        if s > NECK_STRESS_LIMIT * 1.001 {
            let neck = graph.nodes.iter().find(|n| n.kind == StructureKind::Neck).map(|n| n.id.clone()).unwrap_or_default();
            out.push(
                Diagnostic::error("anatomy.neck_load", format!("the neck cannot carry the head: {:.0} kPa at its root", s / 1000.0))
                    .subject(neck)
                    .hint("thicken the neck or shrink the head"),
            );
        }
    }
    out
}
