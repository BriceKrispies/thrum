//! The designed body form (docs/organism.md, section 13).
//!
//! Once the skeleton, the design solve, the repairs and the grounding are final, the body is
//! restated as chains of designed cross-sections: the trunk with the neck, one chain per limb and
//! the tail. Extents come from the solved bone radii; the shape language of each region (a keeled
//! chest, a flatter back, a tucked waist, tapering limbs with a bulge at each joint, a tail with a
//! narrow root) and the archetype's `forms` controls decide the rest. The sections are designed
//! shapes and are never sampled from the mass field.
//!
//! Conventions fixed here (the mesh cage relies on them):
//!
//! - Arc parameters (`joins_at`) are measured along the polyline of the chain's section centres,
//!   as a fraction `0..1` of its total length.
//! - Sections are positioned along the chain's centre line with parallel-transported frames.
//!   `tangent` follows the bones with a rounded turn at every joint, `up` is dorsal along the
//!   trunk, neck and tail and anterior along the limbs.
//! - Limb `top` is the anterior extent and `bottom` the posterior one.

use crate::geom::{clamp01, lerp, normalize_or, radii_at, shape_at, smooth, v3};
use crate::library::{biped_trunk, quadruped_trunk, tail, vertebrate_limb, ConstructionModule, FormStage, ModulePlan, Stage};
use crate::overrides::Applied;
use glam::{Quat, Vec3};
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, BodyForm, FormChain, FormSection, Fx, Segment, SpeciesDefinition, StructureKind};

pub(crate) type Controls = BTreeMap<String, f32>;
pub(crate) type Forms = BTreeMap<String, Controls>;

/// Smallest extent a section may have (metres).
pub(crate) const MIN_EXTENT: f32 = 1.0e-3;
/// Consecutive sections are at most this many half-heights apart.
pub(crate) const SPACING: f32 = 0.6;
/// Consecutive tangents turn by at most this much (degrees) before another section is inserted.
pub(crate) const MAX_HOP_DEG: f32 = 24.0;
/// Upper bound on the sections of one chain.
pub(crate) const MAX_SECTIONS: usize = 160;

/// A designed cross-section before it is placed: extents and shape controls.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Prof {
    pub(crate) w: f32,
    pub(crate) top: f32,
    pub(crate) bottom: f32,
    pub(crate) rt: f32,
    pub(crate) rb: f32,
    pub(crate) tt: f32,
    pub(crate) tb: f32,
    pub(crate) plane: f32,
}

impl Prof {
    /// Defaults `[width, top, bottom, round_top, round_bottom, taper_top, taper_bottom, plane]`
    /// on the solved extents `base` (`[half width, top, bottom, ...]`).
    pub(crate) fn from_def(base: [f32; 4], d: [f32; 8], square_gain: f32) -> Prof {
        // A squarer shape language squares the back; the belly keeps its own exponent.
        let rt = d[3] + square_gain * (base[3] - 0.2);
        Prof { w: base[0] * d[0], top: base[1] * d[1], bottom: base[2] * d[2], rt, rb: d[4], tt: d[5], tb: d[6], plane: d[7] }
    }

    /// The archetype's controls: `width`, `top`, `bottom` multiply, the others replace.
    pub(crate) fn controlled(mut self, c: Option<&Controls>) -> Prof {
        if let Some(c) = c {
            let get = |k: &str| c.get(k).copied().filter(|v| v.is_finite());
            if let Some(v) = get("width") {
                self.w *= v.max(0.05);
            }
            if let Some(v) = get("top") {
                self.top *= v.max(0.05);
            }
            if let Some(v) = get("bottom") {
                self.bottom *= v.max(0.05);
            }
            // Revised controls a design may add (no archetype sets them): both depths, and the
            // whole section by the cube root of a volume factor.
            if let Some(v) = get("depth") {
                let v = v.max(0.05);
                self.top *= v;
                self.bottom *= v;
            }
            if let Some(v) = get("volume") {
                let k = v.max(0.05).cbrt();
                self.w *= k;
                self.top *= k;
                self.bottom *= k;
            }
            if let Some(v) = get("round_top") {
                self.rt = v;
            }
            if let Some(v) = get("round_bottom") {
                self.rb = v;
            }
            if let Some(v) = get("taper_top") {
                self.tt = v;
            }
            if let Some(v) = get("taper_bottom") {
                self.tb = v;
            }
            if let Some(v) = get("plane") {
                self.plane = v;
            }
        }
        self.clamped()
    }

    pub(crate) fn clamped(mut self) -> Prof {
        self.w = self.w.max(MIN_EXTENT);
        self.top = self.top.max(MIN_EXTENT);
        self.bottom = self.bottom.max(MIN_EXTENT);
        self.rt = self.rt.clamp(1.2, 4.0);
        self.rb = self.rb.clamp(1.2, 4.0);
        self.tt = self.tt.clamp(0.2, 1.0);
        self.tb = self.tb.clamp(0.2, 1.0);
        self.plane = clamp01(self.plane);
        self
    }
}

/// The `at` control of a region (`0..1`), when the archetype sets one.
pub(crate) fn at_of(forms: &Forms, region: &str) -> Option<f32> {
    let v = *forms.get(region)?.get("at")?;
    v.is_finite().then(|| clamp01(v))
}

/// Solved extents of a segment at `s`: `[half width, top, bottom, square]`.
pub(crate) fn dims(seg: &Segment, s: f32) -> [f32; 4] {
    let r = radii_at(seg, s);
    let sh = shape_at(seg, s);
    [r[0], r[1] * sh.dorsal, r[1] * sh.ventral, sh.square]
}

// ------------------------------------------------------------------ centre line

/// A polyline of joints with a rounded turn at each joint: positions lie on the bones, tangents
/// follow the bone direction and turn smoothly in a zone around every joint.
pub(crate) struct Path {
    pub(crate) pts: Vec<Vec3>,
    pub(crate) cum: Vec<f32>,
    pub(crate) dirs: Vec<Vec3>,
    pub(crate) zone: Vec<f32>,
}

impl Path {
    /// `pts` holds at least two points.
    pub(crate) fn new(pts: Vec<Vec3>) -> Path {
        let mut cum = vec![0.0f32];
        let mut dirs: Vec<Vec3> = Vec::with_capacity(pts.len() - 1);
        for w in pts.windows(2) {
            cum.push(cum[cum.len() - 1] + (w[1] - w[0]).length());
            let fallback = dirs.last().copied().unwrap_or(Vec3::Z);
            dirs.push(normalize_or(w[1] - w[0], fallback));
        }
        let mut zone = vec![0.0f32; pts.len()];
        for j in 1..dirs.len() {
            zone[j] = 0.45 * (cum[j] - cum[j - 1]).min(cum[j + 1] - cum[j]);
        }
        Path { pts, cum, dirs, zone }
    }

    pub(crate) fn total(&self) -> f32 {
        self.cum[self.cum.len() - 1]
    }

    pub(crate) fn bone(&self, s: f32) -> usize {
        let last = self.dirs.len() - 1;
        let mut i = 0;
        while i < last && self.cum[i + 1] <= s {
            i += 1;
        }
        i
    }

    pub(crate) fn point(&self, s: f32) -> Vec3 {
        let s = s.clamp(0.0, self.total());
        let i = self.bone(s);
        let len = self.cum[i + 1] - self.cum[i];
        let k = if len > 1e-9 { clamp01((s - self.cum[i]) / len) } else { 0.0 };
        self.pts[i].lerp(self.pts[i + 1], k)
    }

    pub(crate) fn tangent(&self, s: f32) -> Vec3 {
        let s = s.clamp(0.0, self.total());
        let i = self.bone(s);
        let last = self.dirs.len() - 1;
        let blend = |a: Vec3, b: Vec3, k: f32| normalize_or(a * (1.0 - k) + b * k, a);
        if i > 0 && self.zone[i] > 0.0 && s < self.cum[i] + self.zone[i] {
            let u = (s - (self.cum[i] - self.zone[i])) / (2.0 * self.zone[i]);
            return blend(self.dirs[i - 1], self.dirs[i], smooth(u));
        }
        if i < last && self.zone[i + 1] > 0.0 && s > self.cum[i + 1] - self.zone[i + 1] {
            let u = (s - (self.cum[i + 1] - self.zone[i + 1])) / (2.0 * self.zone[i + 1]);
            return blend(self.dirs[i], self.dirs[i + 1], smooth(u));
        }
        self.dirs[i]
    }
}

/// `v` made perpendicular to the unit vector `t` and normalised.
pub(crate) fn orthogonal(v: Vec3, t: Vec3) -> Vec3 {
    let u = v - t * v.dot(t);
    if u.length() > 1e-6 {
        return u.normalize();
    }
    let alt = if t.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
    normalize_or(alt - t * alt.dot(t), Vec3::Y)
}

/// Tangent and up at every arc position, the up carried along by parallel transport.
pub(crate) fn frames(path: &Path, arcs: &[f32], up0: Vec3) -> Vec<(Vec3, Vec3)> {
    let mut out = Vec::with_capacity(arcs.len());
    let mut prev = path.tangent(arcs[0]);
    let mut up = orthogonal(up0, prev);
    out.push((prev, up));
    for &a in &arcs[1..] {
        let t = path.tangent(a);
        up = orthogonal(Quat::from_rotation_arc(prev, t) * up, t);
        out.push((t, up));
        prev = t;
    }
    out
}

/// Insert sections between neighbours that are too far apart for the local size or turn too far.
pub(crate) fn refine(path: &Path, arcs: &mut Vec<f32>, half_height: &dyn Fn(f32) -> f32) {
    for _ in 0..10 {
        let mut next: Vec<f32> = Vec::with_capacity(arcs.len() * 2);
        let mut changed = false;
        for i in 0..arcs.len() - 1 {
            let (a, b) = (arcs[i], arcs[i + 1]);
            next.push(a);
            let hh = half_height(a).min(half_height(b)).max(MIN_EXTENT);
            let turn = path.tangent(a).dot(path.tangent(b)).clamp(-1.0, 1.0).acos().to_degrees();
            let room = next.len() + (arcs.len() - i) < MAX_SECTIONS;
            if room && b - a > 1e-4 && (b - a > SPACING * hh || turn > MAX_HOP_DEG) {
                next.push(0.5 * (a + b));
                changed = true;
            }
        }
        next.push(arcs[arcs.len() - 1]);
        *arcs = next;
        if !changed {
            break;
        }
    }
}

// ------------------------------------------------------------------ profiles along a chain

/// Designed profiles at key arcs, interpolated smoothly between them. When `base` is given (the
/// trunk), the extents between keys follow the solved skeleton scaled by the designed ratio.
pub(crate) struct Keys {
    pub(crate) items: Vec<(f32, Prof)>,
    pub(crate) base: Option<Vec<(f32, [f32; 4])>>,
}

pub(crate) fn base_at(base: &[(f32, [f32; 4])], s: f32) -> [f32; 4] {
    if s <= base[0].0 {
        return base[0].1;
    }
    for w in base.windows(2) {
        if s <= w[1].0 {
            let k = clamp01((s - w[0].0) / (w[1].0 - w[0].0).max(1e-9));
            return std::array::from_fn(|j| lerp(w[0].1[j], w[1].1[j], k));
        }
    }
    base[base.len() - 1].1
}

impl Keys {
    pub(crate) fn at(&self, s: f32) -> Prof {
        let n = self.items.len();
        if s <= self.items[0].0 {
            return self.items[0].1;
        }
        if s >= self.items[n - 1].0 {
            return self.items[n - 1].1;
        }
        let mut i = 0;
        while i + 2 < n && self.items[i + 1].0 <= s {
            i += 1;
        }
        let ((a, pa), (b, pb)) = (self.items[i], self.items[i + 1]);
        let u = smooth((s - a) / (b - a).max(1e-9));
        let mut p = Prof {
            w: lerp(pa.w, pb.w, u),
            top: lerp(pa.top, pb.top, u),
            bottom: lerp(pa.bottom, pb.bottom, u),
            rt: lerp(pa.rt, pb.rt, u),
            rb: lerp(pa.rb, pb.rb, u),
            tt: lerp(pa.tt, pb.tt, u),
            tb: lerp(pa.tb, pb.tb, u),
            plane: lerp(pa.plane, pb.plane, u),
        };
        if let Some(base) = &self.base {
            let (ba, bb, bs) = (base_at(base, a), base_at(base, b), base_at(base, s));
            let ratio = |xa: f32, xb: f32, k: usize| bs[k] * lerp(xa / ba[k].max(1e-6), xb / bb[k].max(1e-6), u);
            p.w = ratio(pa.w, pb.w, 0);
            p.top = ratio(pa.top, pb.top, 1);
            p.bottom = ratio(pa.bottom, pb.bottom, 2);
        }
        p
    }
}

/// Place the sections of a chain: key arcs plus the sections that keep spacing and turning small.
/// `shift` moves a section's centre off the centre line (used where a limb root is displaced).
/// `spacing` (default `keys`) gives the half-heights that decide where sections are inserted.
pub(crate) fn lay_out(path: &Path, keys: &Keys, spacing: Option<&Keys>, up0: Vec3, shift: &dyn Fn(f32) -> Vec3) -> (Vec<f32>, Vec<FormSection>) {
    let mut arcs: Vec<f32> = keys.items.iter().map(|k| k.0).collect();
    let spacing = spacing.unwrap_or(keys);
    refine(path, &mut arcs, &|a| {
        let p = spacing.at(a);
        0.5 * (p.top + p.bottom)
    });
    let fr = frames(path, &arcs, up0);
    let sections = arcs
        .iter()
        .zip(&fr)
        .map(|(&a, &(t, u))| {
            let p = keys.at(a);
            FormSection {
                center: (path.point(a) + shift(a)).to_array(),
                tangent: t.to_array(),
                up: u.to_array(),
                half_width: p.w,
                top: p.top,
                bottom: p.bottom,
                round_top: p.rt,
                round_bottom: p.rb,
                taper_top: p.tt,
                taper_bottom: p.tb,
                plane: p.plane,
            }
        })
        .collect();
    (arcs, sections)
}

pub(crate) fn index_of(arcs: &[f32], arc: f32) -> Option<u32> {
    arcs.iter().position(|a| *a == arc).map(|i| i as u32)
}

// ------------------------------------------------------------------ trunk

// ------------------------------------------------------------------ branching chains

/// Slice of the finished trunk: position, frame and extents at an arc parameter `0..1`.
pub(crate) struct Probe {
    pub(crate) c: Vec<Vec3>,
    pub(crate) t: Vec<Vec3>,
    pub(crate) u: Vec<Vec3>,
    pub(crate) ext: Vec<[f32; 3]>,
    pub(crate) cum: Vec<f32>,
}

pub(crate) struct Cut {
    pub(crate) center: Vec3,
    pub(crate) side: Vec3,
    pub(crate) up: Vec3,
    pub(crate) w: f32,
    pub(crate) top: f32,
    pub(crate) bottom: f32,
}

impl Probe {
    pub(crate) fn new(trunk: &FormChain) -> Probe {
        let c: Vec<Vec3> = trunk.sections.iter().map(|s| v3(s.center)).collect();
        let mut cum = vec![0.0f32];
        for w in c.windows(2) {
            cum.push(cum[cum.len() - 1] + (w[1] - w[0]).length());
        }
        Probe {
            t: trunk.sections.iter().map(|s| v3(s.tangent)).collect(),
            u: trunk.sections.iter().map(|s| v3(s.up)).collect(),
            ext: trunk.sections.iter().map(|s| [s.half_width, s.top, s.bottom]).collect(),
            c,
            cum,
        }
    }

    pub(crate) fn total(&self) -> f32 {
        self.cum[self.cum.len() - 1].max(1e-9)
    }

    /// Arc parameter of the point of the centre line closest to `p`.
    pub(crate) fn project(&self, p: Vec3) -> f32 {
        let mut best = (f32::MAX, 0.0f32);
        for i in 0..self.c.len() - 1 {
            let ab = self.c[i + 1] - self.c[i];
            let l2 = ab.length_squared();
            let k = if l2 > 1e-12 { clamp01((p - self.c[i]).dot(ab) / l2) } else { 0.0 };
            let d = (p - (self.c[i] + ab * k)).length_squared();
            if d < best.0 {
                best = (d, self.cum[i] + k * (self.cum[i + 1] - self.cum[i]));
            }
        }
        best.1 / self.total()
    }

    pub(crate) fn cut(&self, a: f32) -> Cut {
        let d = clamp01(a) * self.total();
        let mut i = 0;
        while i + 2 < self.c.len() && self.cum[i + 1] <= d {
            i += 1;
        }
        let k = clamp01((d - self.cum[i]) / (self.cum[i + 1] - self.cum[i]).max(1e-9));
        let t = normalize_or(self.t[i].lerp(self.t[i + 1], k), self.t[i]);
        let up = orthogonal(self.u[i].lerp(self.u[i + 1], k), t);
        let e = |j: usize| lerp(self.ext[i][j], self.ext[i + 1][j], k);
        Cut { center: self.c[i].lerp(self.c[i + 1], k), side: normalize_or(t.cross(up), Vec3::X), up, w: e(0), top: e(1), bottom: e(2) }
    }
}

/// The archetype's form controls as numbers (`Fx` values read as `f32`, as the builders read them).
pub(crate) fn controls_of(forms: &BTreeMap<String, BTreeMap<String, Fx>>) -> Forms {
    forms.iter().map(|(r, c)| (r.clone(), c.iter().map(|(k, v)| (k.clone(), v.to_f32())).collect())).collect()
}

/// The designed body of `graph`, or `None` when its species declares no archetypes. The trunk,
/// limb and tail modules of `plan` lay out their chains, each with the archetype's form controls
/// as revised for that chain, honouring the level mask of `applied`.
pub(crate) fn build(
    species: &SpeciesDefinition,
    params: &[Option<crate::spec::Params>],
    graph: &AnatomyGraph,
    plan: &ModulePlan,
    applied: &Applied,
) -> Option<BodyForm> {
    let design = graph.design.as_ref()?;
    let archetype = species.archetypes.iter().find(|a| a.id == design.archetype)?;
    let base = controls_of(&archetype.forms);
    let torso = graph.nodes.iter().find(|n| n.kind == StructureKind::Torso && n.parent.is_none() && !n.segments.is_empty())?;
    let chain = |module: &dyn ConstructionModule, node: &AnatomyNode, probe: Option<&Probe>, forms: &Forms| -> Vec<FormChain> {
        let p = species.body_plan.structures.iter().position(|s| s.id == node.structure).and_then(|i| params.get(i)?.as_ref());
        let mut st = FormStage { graph, torso, probe, node, params: p, forms, designs: &design.designs, applied, out: Vec::new() };
        match module.build(Stage::Form(&mut st)) {
            Ok(_) => st.out,
            Err(_) => Vec::new(),
        }
    };
    let trunk_module = plan.module_of(&torso.structure)?;
    let trunk_regions = match plan.trunk {
        quadruped_trunk::TrunkPlan::Horizontal => quadruped_trunk::MODULE.form_regions(),
        quadruped_trunk::TrunkPlan::Upright => biped_trunk::MODULE.form_regions(),
        quadruped_trunk::TrunkPlan::Sole => biped_trunk::SOLE_MODULE.form_regions(),
    };
    let trunk = chain(trunk_module, torso, None, &applied.forms_for("trunk", &base, &trunk_regions)).into_iter().next()?;
    let probe = Probe::new(&trunk);
    let mut chains = vec![trunk];
    for node in graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb && n.parent.as_deref() == Some(torso.id.as_str())) {
        let Some(m) = plan.module_of(&node.structure) else { continue };
        let forms = applied.forms_for(&node.id, &base, &vertebrate_limb::regions(node));
        chains.extend(chain(m, node, Some(&probe), &forms));
    }
    for node in graph.nodes.iter().filter(|n| n.kind == StructureKind::Tail && n.parent.as_deref() == Some(torso.id.as_str())) {
        let Some(m) = plan.module_of(&node.structure) else { continue };
        let forms = applied.forms_for(&node.id, &base, &tail::REGIONS);
        chains.extend(chain(m, node, Some(&probe), &forms));
    }
    Some(BodyForm { chains })
}
