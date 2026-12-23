//! Tails: the bone chain with its root mass, tip tuft, fluke and plume, the tail form chain and
//! the tail loft.

use crate::design::{scale, set};
use crate::form::*;
use crate::geom::*;
use crate::library::clump::{clump_count, clumps, ClumpRow};
use crate::library::{
    declare_part, form_binding, measured, module_finding, node_index, node_part, part_binding, pid, scale_masses, section_size, spec, structure_binding, Built,
    ConstructionModule, DeclareCtx, Declared, DeformationSpec, Item, PartGeom, PartsPass, Stage, ValidateCtx,
};
use crate::piece::{ball, Ctx, Mass, Piece};
use crate::spec::Params;
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, FormChain, FormSection, Result, StructureKind, Tissue};
use thrum_gen_design::{
    Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, Part, PartId, RegionClass, Relation, RelationKind, Source, Spring, Unit,
};

// ------------------------------------------------------------------ tail

/// `rests`: the tail supports the body (role `support.*`): after its first piece it ramps down
/// backward to reach the ground within two thirds of what remains of it, then lies along it.
pub(crate) fn tail(p: &Params, root: Vec3, ref_elev: f32, hip: Option<f32>, rests: bool, ctx: &Ctx) -> Piece {
    let n = p.count("segments");
    let len = p.get("length") * ctx.shape.tail_length();
    let girth = ctx.art.prop("tail_girth") * ctx.shape.tail_girth();
    let sh = ctx.shape;
    let bw = p.get("base_width") * girth;
    // Thick and blunt (heft) ↔ fine whip (taper).
    let tw = p.get("tip_width") * girth * (1.0 + 0.5 * (sh.heft - 0.5) - 0.5 * (sh.taper - 0.5)).clamp(0.4, 1.6);
    let curl = p.get("curl") - 12.0 * (sh.flow - 0.5);
    let flat = p.get("flatten");
    let fluke = p.get("fluke");
    // Rounder shape languages carry fuller tail tufts.
    let tuft = (p.get("tuft") + 0.3 * (sh.round - 0.5)).clamp(0.0, 1.0);
    let root_bulk = p.get("root");
    let expo = (1.0 + 0.8 * (sh.heft - 0.5) - 0.8 * (sh.taper - 0.5)).clamp(0.5, 1.8);
    let step = len / n as f32;
    // Never wider than the hips allow (half-width), and round to oval.
    let cap = hip.map_or(f32::MAX, |h| hip_cap(p.get("continuation")) * h);
    let rad = |t: f32| {
        let w = lerp(bw, tw, t.powf(expo));
        // A flattened tail is broad and low; a fluked one keeps its width and gains a little depth.
        let x = (w * 0.5 * (1.0 + 0.5 * flat) * (1.0 - 0.15 * fluke)).min(cap);
        [x, (w * 0.5 * (1.0 - 0.6 * flat) * (1.0 + 0.1 * fluke)).clamp(0.5 * x, 1.4 * x)]
    };
    let tuft_r = (tw * 0.45 + tuft * bw * 0.55).min(cap);

    let mut pts = vec![root];
    let mut elevs = Vec::with_capacity(n);
    // The first piece continues the croup line; the tail falls away after it.
    let droop = p.get("droop");
    // A carried tail rises from the rump by its lift before it curls.
    let lift = p.get("lift");
    let mut e = ref_elev + 0.45 * droop;
    if lift != 0.0 {
        e -= lift;
    }
    let mut draped = false;
    // A resting tail's free end: the pieces that start past `contact_end` of the length leave the
    // ground, from lying along it, turning by `end_curl` at each joint.
    let contact_end = p.get("contact_end").clamp(0.0, 1.0);
    let end_curl = p.get("end_curl");
    let free_from = if rests && contact_end < 1.0 { ((contact_end * n as f32).ceil() as usize).clamp(2, n) } else { n };
    for i in 0..n {
        let r_end = rad((i + 1) as f32 / n as f32);
        let clearance = if i == n - 1 { r_end[1].max(tuft_r * 1.2) } else { r_end[1] };
        if i >= free_from {
            // Backward along the ground, then curling (negative turns up): the free end rises.
            e = 180.0 + end_curl * (i + 1 - free_from) as f32;
            elevs.push(e);
            pts.push(pts[i] + sag(e) * step);
            continue;
        }
        if rests && i > 0 {
            let drop = pts[i].y - clearance;
            let remaining = step * (free_from - i) as f32;
            // Backward and down, a straight ramp that reaches the ground with a third of what
            // remains still to lie along it; never curling forward under the body.
            let lo = 180.0 + (drop.max(0.0) / (0.65 * remaining)).clamp(0.0, 1.0).asin().to_degrees();
            e = e.rem_euclid(360.0).clamp(lo, (lo + 8.0).min(270.0));
        }
        // A tail that would reach the ground drapes along it instead.
        if (pts[i] + sag(e) * step).y < clearance {
            let rise = ((clearance - pts[i].y) / step).clamp(-1.0, 1.0);
            e = 180.0 - rise.asin().to_degrees();
            draped = true;
        }
        elevs.push(e);
        pts.push(pts[i] + sag(e) * step);
        // The curl follows the shape language's curvature: an even arc or a kink.
        e += curl * sh.bend_share(i, n) + if i == 0 { 0.55 * droop } else { 0.0 };
    }

    let mut piece = Piece::with_blend(ctx.soft(0.45 * rad(0.0)[0]));
    piece.draped = draped;
    for i in 0..n {
        let (t0, t1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
        piece.seg(&i.to_string(), pts[i], pts[i + 1], sag(elevs[i] - 90.0), rad(t0), rad(t1), ball("tail", [40.0, 50.0, 25.0]));
    }
    let last = sag(elevs[n - 1]);
    let last_up = sag(elevs[n - 1] - 90.0);
    piece.anchor("tip", pts[n], last, n - 1);

    // Tail root: the muscular base blending into the rump.
    let d0 = sag(elevs[0]);
    let u0 = sag(elevs[0] - 90.0);
    let r0 = rad(0.0);
    let k = 1.05 + 0.6 * root_bulk;
    let radii = [(r0[0] * k).min(cap), step * 0.75 + 0.35 * r0[1], r0[1] * k];
    piece.mass(
        Mass::new("root", 0, root + d0 * (0.3 * step), radii, [Vec3::X, d0, u0])
            .tissue(Tissue::Muscle, "tail")
            .blend(ctx.soft(0.5 * radii[0]) * ctx.art.muscle_blend())
            .bind_parent(0.5),
    );
    piece.mass(
        Mass::new("tuft", n - 1, pts[n] + last * (0.25 * tw), [tuft_r, tuft_r * 1.5, tuft_r * (1.0 - 0.3 * flat)], [Vec3::X, last, last_up])
            .tissue(Tissue::Soft, "tail_tip")
            .blend(ctx.soft(0.4 * tuft_r)),
    );
    // Vertical fluke: thin fins above and below the rear half of the tail.
    if fluke > 0.02 {
        for i in (n / 2)..n {
            let t = (i as f32 + 0.5) / n as f32;
            let c = pts[i].lerp(pts[i + 1], 0.5);
            let (dir, upv) = (sag(elevs[i]), sag(elevs[i] - 90.0));
            let r = rad(t);
            let h = fluke * (0.6 * bw) * (0.6 + 0.6 * t);
            for (name, sgn) in [("fluke.top", 1.0f32), ("fluke.bottom", -1.0)] {
                let radii = [r[0] * 0.3, step * 0.6, h * 0.5];
                piece.mass(
                    Mass::new(format!("{name}.{i}"), i, c + upv * (sgn * (r[1] + 0.35 * h)), radii, [Vec3::X, dir, upv])
                        .tissue(Tissue::Membrane, "fin")
                        .blend(ctx.soft(0.6 * radii[0]))
                        .bind_self(if i + 1 < n { i + 1 } else { i - 1 }, 0.3),
                );
            }
        }
    }
    // A plume under the rear half of the tail: one continuous mass along the tail, swelling
    // then tapering, never a row of separate tufts.
    let plume = p.get("plume");
    if plume > 0.05 {
        let k = n / 2;
        let below = -sag(elevs[k] - 90.0);
        let r = rad(0.5);
        let a = pts[k] + below * (0.6 * r[1]);
        let b = pts[n] + below * (0.3 * tw);
        let reach = (0.6 + 1.2 * plume) * bw;
        let thick = (0.25 + 0.15 * plume) * bw;
        let dir = normalize_or(b - a, sag(elevs[n - 1]));
        let ax = basis(dir, below);
        let radii = [thick * 1.1, 0.5 * (b - a).length() + 0.4 * reach, thick * 1.2];
        piece.mass(Mass::new("plume", n - 1, a.lerp(b, 0.5) + dir * (0.2 * reach), radii, ax).tissue(Tissue::Soft, "tail_tip").blend(ctx.soft(0.6 * thick)));
    }
    // Fur clumps ring the tip of a tufted or plumed tail: three to seven, rooted on the last bone.
    // (A tail tipped with fur lobes gets them on its designed surface, after the body form.)
    let strength = tuft.max(0.8 * plume);
    if strength > 0.25 && p.get("lobes") < 0.5 {
        let count = clump_count((strength - 0.25) / 0.75);
        let r = rad(1.0);
        let base = pts[n - 1].lerp(pts[n], 0.7);
        let roots: Vec<(Vec3, Vec3)> = (0..count)
            .map(|i| {
                let a = std::f32::consts::TAU * (i as f32 + 0.5) / count as f32;
                let out = Vec3::X * a.cos() + last_up * a.sin();
                (base + Vec3::X * (a.cos() * r[0] * 0.95) + last_up * (a.sin() * r[1] * 0.95), out)
            })
            .collect();
        let row = ClumpRow {
            site: "tail_tip",
            design: "tail_tip",
            zone: "tail_tip",
            segment: n - 1,
            flow: last,
            // A tuft about as long as the tail is thick there: it finishes the tail, it is not a fan.
            len: (bw * (0.3 + 0.4 * strength)).min(2.2 * r[0].min(r[1]).max(0.006)),
            half: (bw * (0.3 + 0.4 * strength)).min(2.2 * r[0].min(r[1]).max(0.006)) * 0.2,
            clear: 0.012,
        };
        clumps(&mut piece, &row, &roots);
    }
    piece.landmark("tail_root", root, 0);
    piece.landmark("tail_tip", pts[n], n - 1);
    piece
}

// ------------------------------------------------------------------ ears

/// The tail: from inside the rump along the tail bones to the tip, widest a little past the root.
/// With `secondary` off (a primary-only level mask) the root pinch and bulge and the sections
/// between the root, the widest point and the tip are left out.
pub(crate) fn tail_chain(
    node: &AnatomyNode,
    torso: &AnatomyNode,
    design: &str,
    forms: &Forms,
    secondary: bool,
    continuation: f32,
    rear: Option<[f32; 3]>,
) -> Option<FormChain> {
    let segs = &node.segments;
    let first = segs.first()?;
    let p0 = v3(first.start);
    let len0 = (v3(first.end) - p0).length();
    if len0 < 1e-5 {
        return None;
    }
    let d0 = (v3(first.end) - p0) / len0;
    let d_root = dims(first, 0.0);
    let pelvis = torso.segments.first().map_or(0.0, |s| s.radii_start[1]);
    let virt = p0 - d0 * (0.3 * pelvis + 0.5 * d_root[0]);
    let mut pts = vec![virt, p0];
    pts.extend(segs.iter().map(|s| v3(s.end)));
    let path = Path::new(pts);
    let length = path.total() - path.cum[1];
    let cap = hip_width(torso).map_or(f32::MAX, |h| hip_cap(continuation) * h);
    let c = clamp01(continuation);

    // Half width and half thickness of the tail at fraction `t` of its length: the bone radii
    // swelled by the tail design, pinched at the root and bulging just past it.
    let at_t = |t: f32| {
        let arc = path.cum[1] + t * length;
        let mut b = 0;
        while b + 1 < segs.len() && path.cum[b + 2] <= arc {
            b += 1;
        }
        let span = (path.cum[b + 2] - path.cum[b + 1]).max(1e-9);
        let r = radii_at(&segs[b], clamp01((arc - path.cum[b + 1]) / span));
        // (Without continuation the product keeps its original order, so existing tails are unchanged.)
        let swell = match (secondary, c > 0.0) {
            (true, true) => tail_swell(design, t) * lerp(root_bulge(t) * root_pinch(t), 1.0, c),
            (true, false) => tail_swell(design, t) * root_bulge(t) * root_pinch(t),
            (false, _) => tail_swell(design, t),
        };
        let mut x = (r[0] * swell).min(cap);
        let mut y = (r[1] * swell).clamp(0.5 * x, 1.4 * x);
        // A tail that continues the trunk starts as the trunk's rear section (a little inside it)
        // and narrows to its own girth over the first two thirds, so the outline runs on.
        if let (true, Some(e)) = (c > 0.0, rear) {
            let k = c * (1.0 - smooth(t / 0.65));
            x = lerp(x, CONTINUED_ROOT * e[0], k);
            y = lerp(y, CONTINUED_ROOT * 0.5 * (e[1] + e[2]), k);
        }
        (arc, x, y)
    };
    let widest = at_of(forms, "tail").unwrap_or(0.3).clamp(0.2, 0.5);
    // (fraction of the tail, region, station)
    let marks: [(f32, &str, Option<&str>); 6] = [
        (0.0, "tail_root", Some("tail_root")),
        (0.12, "tail_root", None),
        (widest, "tail", Some("tail")),
        (0.55, "tail", None),
        (0.8, "tail_tip", None),
        (1.0, "tail_tip", Some("tail_tip")),
    ];
    let make = |region: &str, x: f32, y: f32| Prof { w: x, top: y, bottom: y, rt: 2.2, rb: 2.2, tt: 1.0, tb: 1.0, plane: 0.0 }.controlled(forms.get(region));
    let mut items: Vec<(f32, Prof)> = Vec::new();
    let mut named: Vec<(f32, &str)> = Vec::new();
    for (i, &(t, region, station)) in marks.iter().enumerate() {
        if !secondary && station.is_none() {
            continue;
        }
        let (arc, x, y) = at_t(t);
        if i == 0 {
            // The root section sits inside the rump, the same size as the first one.
            items.push((0.0, make(region, x, y)));
        }
        items.push((arc, make(region, x, y)));
        if let Some(s) = station {
            named.push((arc, s));
        }
    }
    let keys = Keys { items, base: None };
    let (arcs, sections) = lay_out(&path, &keys, None, v3(first.up), &|_| Vec3::ZERO);
    let stations = named.iter().filter_map(|&(arc, s)| index_of(&arcs, arc).map(|i| (s.to_string(), i))).collect();
    Some(FormChain {
        id: node.id.clone(),
        nodes: vec![node.id.clone()],
        sections,
        parent: Some("trunk".to_string()),
        joins_at: 0.0,
        stations,
        continues: c >= 0.5,
    })
}

/// The root of a tail that continues the trunk, as a fraction of the trunk's rear section.
pub(crate) const CONTINUED_ROOT: f32 = 0.97;

/// The hip cap of a tail with `continuation` (`0..1`): from [`TAIL_HIP_CAP`] to the hips' own
/// half-width.
pub(crate) fn hip_cap(continuation: f32) -> f32 {
    let c = clamp01(continuation);
    if c > 0.0 {
        lerp(TAIL_HIP_CAP, 0.5, c)
    } else {
        TAIL_HIP_CAP
    }
}

/// Largest tail section half-width, as a fraction of the hip width: a tail never flares into a
/// disc wider than the haunches it hangs from.
pub(crate) const TAIL_HIP_CAP: f32 = 0.45;

/// Width of the torso at the hips (its first bone, root and far end).
pub(crate) fn hip_width(torso: &AnatomyNode) -> Option<f32> {
    torso.segments.first().map(|s| 2.0 * s.radii_start[0].max(s.radii_end[0]))
}

/// Girth factor along a tail loft (`t` 0 root ... 1 tip): a plume or brush swells over its
/// middle and tapers to the tip, a club thickens toward the end, a whip stays as drawn.
pub(crate) fn tail_swell(design: &str, t: f32) -> f32 {
    match design {
        "plume" => 1.0 + 0.8 * (std::f32::consts::PI * t.powf(0.8)).sin(),
        "brush" => 1.0 + 0.5 * (std::f32::consts::PI * t.powf(0.9)).sin(),
        "club" => 1.0 + 0.5 * t * t,
        _ => 1.0,
    }
}

/// A tail's clear root: its first section is a little narrower than the body of the tail just
/// beyond it (`0.55` of the width at the root, full from 30 % of the length on).
pub(crate) fn root_pinch(t: f32) -> f32 {
    0.55 + 0.45 * crate::geom::smooth(t / 0.3)
}

/// The muscular base of a tail: a gentle bulge just past the root, so every design (a tapering
/// whip too) has its widest point clearly beyond the root section.
pub(crate) fn root_bulge(t: f32) -> f32 {
    1.0 + 0.4 * crate::geom::bump(t, 0.2, 0.2)
}

/// The tail designs of the archetypes as parameter changes, applied in the archetype solve.
pub(crate) fn apply_design(params: &mut [Option<Params>], i: usize, design: &str) {
    match design {
        "whip" => {
            scale(params, i, &["tip_width"], 0.4);
            set(params, i, "tuft", &|_| 0.0);
        }
        "plume" => set(params, i, "plume", &|v| v.max(0.8)),
        "brush" => {
            set(params, i, "tuft", &|v| v.max(0.9));
            scale(params, i, &["base_width"], 1.2);
        }
        "club" => {
            let base = params[i].as_ref().map_or(0.0, |p| p.get("base_width"));
            set(params, i, "tip_width", &|_| 0.85 * base);
            set(params, i, "tuft", &|v| v.max(0.5));
        }
        _ => {}
    }
}

/// The tail carriage of an archetype as parameter changes: `curled` carries the tail up from the
/// rump (the first piece rising `CURLED_LIFT` above the croup line) and curls it on over the back.
pub(crate) fn apply_carriage(params: &mut [Option<Params>], i: usize, carriage: &str) {
    if carriage == "curled" {
        set(params, i, "lift", &|_| CURLED_LIFT);
        set(params, i, "curl", &|v| v.min(CURLED_CURL));
        set(params, i, "droop", &|v| v.min(0.0));
    }
}

/// Rise (degrees) of a curled tail's first piece above the croup line.
pub(crate) const CURLED_LIFT: f32 = -14.0;
/// Turn (degrees, upward and forward) at every joint of a curled tail.
pub(crate) const CURLED_CURL: f32 = -24.0;

/// Structure parameters a tail parameter group scales.
pub(crate) fn param_group(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "girth" => Some(&["base_width", "tip_width"]),
        _ => None,
    }
}

// ------------------------------------------------------------------ module

/// The tail: it continues the spine from the rump, swells past a clear root and tapers to its tip.
pub(crate) struct Tail;
pub(crate) static MODULE: Tail = Tail;
/// The design an archetype without one gets.
pub(crate) const DEFAULT_DESIGN: &str = "whip";
/// Form regions of the tail chain.
pub(crate) const REGIONS: [&str; 3] = ["tail_root", "tail", "tail_tip"];

/// Sections of the tail chain between fractions `from..=to` of its arc length.
fn stretch(chain: &FormChain, from: f32, to: f32) -> Vec<FormSection> {
    let c: Vec<Vec3> = chain.sections.iter().map(|s| Vec3::from_array(s.center)).collect();
    let mut cum = vec![0.0f32];
    for w in c.windows(2) {
        cum.push(cum[cum.len() - 1] + (w[1] - w[0]).length());
    }
    let total = cum.last().copied().unwrap_or(0.0).max(1e-9);
    chain.sections.iter().zip(&cum).filter(|(_, a)| (from..=to).contains(&(**a / total))).map(|(s, _)| *s).collect()
}

/// Size of the tip section over the widest section of a tail chain.
fn taper(chain: &FormChain) -> Option<f32> {
    let widest = chain.sections.iter().map(section_size).fold(0.0f32, f32::max);
    let tip = chain.sections.last().map(section_size)?;
    (widest > 0.0).then(|| tip / widest)
}

impl ConstructionModule for Tail {
    fn id(&self) -> ModuleId {
        ModuleId::new("tail").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: vec![RegionClass::Appendage], structures: vec![StructureKind::Tail] }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        use Unit::*;
        vec![
            spec("length", Ratio, (0.2, 5.0), 1.0, structure_binding("{node}", "length")),
            spec("girth", Ratio, (0.2, 5.0), 1.0, structure_binding("{node}", "girth")),
            spec("depth", Ratio, (0.2, 5.0), 1.0, form_binding("{node}", "*", "depth")),
            // Carriage: the rise of the first piece above the croup line and the turn at every
            // joint (negative curls up and over the back); fur lobes at the tip by density.
            spec("lift", Degrees, (-60.0, 90.0), 0.0, structure_binding("{node}", "lift")),
            spec("curl", Degrees, (-60.0, 60.0), 0.0, structure_binding("{node}", "curl")),
            spec("lobes", Fraction, (0.0, 1.0), 0.0, structure_binding("{node}", "lobes")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in cx.nodes_of(self) {
            let Some(tail) = node_part(cx.graph, n) else { continue };
            let (Some(root), Some(tip)) = (tail.child("root").ok(), tail.child("tip").ok()) else { continue };
            let (s, c) = (n.structure.as_str(), n.id.as_str());
            let get = |name: &str| cx.params_of(s).map_or(0.0, |p| p.get(name));
            let carriage = [
                ("lift", get("lift").clamp(-60.0, 90.0), Source::Archetype, structure_binding(s, "lift")),
                ("curl", get("curl").clamp(-60.0, 60.0), Source::Archetype, structure_binding(s, "curl")),
                ("lobes", get("lobes").clamp(0.0, 1.0), Source::Archetype, structure_binding(s, "lobes")),
            ];
            let mut part = |id: &PartId, level, mut values: Vec<(&str, f32, Source, thrum_gen_design::Binding)>| {
                values.extend(carriage.iter().cloned());
                out.parts.push(declare_part(&schema, id.clone(), level, RegionClass::Appendage, vec![n.id.clone()], false, values));
            };
            part(
                &tail,
                FormLevel::Primary,
                vec![
                    ("length", 1.0, Source::Archetype, structure_binding(s, "length")),
                    ("girth", 1.0, Source::Species, structure_binding(s, "girth")),
                    ("depth", 1.0, Source::Species, form_binding(c, "*", "depth")),
                ],
            );
            part(
                &root,
                FormLevel::Secondary,
                vec![
                    ("length", 1.0, Source::Species, part_binding(c, "root", "length")),
                    ("girth", 1.0, Source::Species, form_binding(c, "tail_root", "width")),
                    ("depth", 1.0, Source::Species, form_binding(c, "tail_root", "depth")),
                ],
            );
            part(
                &tip,
                FormLevel::Secondary,
                vec![
                    ("length", 1.0, Source::Species, part_binding(c, "tuft", "length")),
                    ("girth", 1.0, Source::Species, form_binding(c, "tail_tip", "width")),
                    ("depth", 1.0, Source::Species, form_binding(c, "tail_tip", "depth")),
                ],
            );
            if let Some(parent) = n.parent.as_deref().and_then(|p| cx.node(p)) {
                let base = if parent.kind == StructureKind::Torso { pid("body/trunk/pelvis") } else { node_part(cx.graph, parent) };
                if let Some(base) = base {
                    out.relations.push(Relation::new(RelationKind::ContinuesFrom, tail.clone(), base));
                }
            }
            out.relations.push(Relation::new(RelationKind::EmergesFrom { region: "root".into() }, root, tail.clone()));
            out.relations.push(Relation::new(RelationKind::ContinuesFrom, tip.clone(), tail.clone()));
            if let Some(ratio) = cx.chain(&n.id).and_then(taper) {
                out.relations.push(Relation::new(RelationKind::TapersToward { ratio: ratio.clamp(1.0e-3, 1.0e3) }, tail, tip));
            }
        }
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        match stage {
            Stage::Piece(st) => {
                let (p, ctx, parent) = (st.params, st.ctx, st.parent);
                let pos = Vec3::from_array(st.anchor.position);
                let pitch = if parent.kind == StructureKind::Torso { st.parent_params.get("pitch") } else { 0.0 };
                let (frame_elev, trunk_len) = ctx.frame.get();
                let hip = if parent.kind == StructureKind::Torso { hip_width(parent) } else { None };
                let rests = crate::library::vertebrate_limb::is_resting_support(&st.structure.role);
                let mut piece = match ctx.gesture {
                    // The first piece continues the line of action backward from the tail root.
                    Some(g) if trunk_len > 0.0 && parent.kind == StructureKind::Torso => {
                        tail(p, pos, frame_elev + g.tangent_deg(0.0) + 180.0 - 0.45 * p.get("droop"), hip, rests, ctx)
                    }
                    _ => tail(p, pos, 180.0 + crate::build::chain_axis_elevation(parent) - pitch, hip, rests, ctx),
                };
                // Revised root and tip masses: their length along the tail.
                let along = |i: usize| piece.segments.get(i).map_or(Vec3::Z, |s| crate::geom::normalize_or(v3(s.end) - v3(s.start), Vec3::Z));
                let (first, last) = (along(0), along(piece.segments.len().saturating_sub(1)));
                for (name, dir) in [("root", first), ("tuft", last)] {
                    if let Some(k) = ctx.applied.part(st.node, name, "length").map(|a| a.factor()) {
                        scale_masses(&mut piece, name, dir, [1.0, k, 1.0]);
                    }
                }
                let built = Built::of_piece(&piece, &|item| match item {
                    Item::Blob(name) if name == "tuft" => FormLevel::Tertiary,
                    Item::Part(name) if name.starts_with("clump.") => FormLevel::Tertiary,
                    _ => FormLevel::Secondary,
                });
                st.out = Some(piece);
                Ok(built)
            }
            Stage::Parts(st) if st.pass == PartsPass::Lofts => {
                let design = st.designs.and_then(|d| d.get("tail")).filter(|d| !d.is_empty()).map_or(DEFAULT_DESIGN, String::as_str);
                let id = self.id();
                let caps: Vec<Option<f32>> = st
                    .nodes
                    .iter()
                    .map(|n| {
                        let parent = n.parent.as_deref().and_then(|p| st.nodes.iter().find(|o| o.id == p));
                        parent.filter(|o| o.kind == StructureKind::Torso).and_then(hip_width).map(|h| TAIL_HIP_CAP * h)
                    })
                    .collect();
                let plan = st.plan;
                for (n, cap) in st.nodes.iter_mut().zip(caps) {
                    if plan.module_of(&n.structure).is_none_or(|m| m.id() != id) {
                        continue;
                    }
                    // A tail plume swells along its length and tapers at the tip, in one continuous solid.
                    // Its half-width is capped by the hips and its sections stay round to oval.
                    let section = |t: f32, w: f32, h: f32| {
                        let swell = tail_swell(design, t) * root_bulge(t) * root_pinch(t);
                        let x = (w * swell).min(cap.unwrap_or(f32::MAX));
                        [x, (h * swell).clamp(0.5 * x, 1.4 * x)]
                    };
                    if let Some(part) = crate::build::loft(n, design, &section) {
                        n.parts.push(part);
                        // The loft is the tail's primary volume where no body cage carries it.
                        st.levels.tags.insert((n.structure.clone(), Item::Part("loft".into())), FormLevel::Primary);
                    }
                }
                Ok(Built::none())
            }
            Stage::Form(st) => {
                let design = st.designs.get("tail").filter(|d| !d.is_empty()).map_or(DEFAULT_DESIGN, String::as_str);
                let secondary = st.applied.mask.includes(FormLevel::Secondary);
                let continuation = st.params.map_or(0.0, |p| p.get("continuation"));
                let rear = st.probe.and_then(|p| p.ext.first().copied());
                st.out.extend(tail_chain(st.node, st.torso, design, st.forms, secondary, continuation, rear));
                Ok(Built::none())
            }
            _ => Ok(Built::none()),
        }
    }

    fn realize(&self, part: &Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let node = part.anatomy.first()?;
        let i = node_index(graph, node)?;
        let chain = graph.form.as_ref().and_then(|f| f.chains.iter().find(|c| &c.id == node));
        match (part.id.leaf(), chain) {
            ("root", Some(c)) => PartGeom::of_sections(&stretch(c, 0.0, 1.0 / 3.0), Some(i)),
            ("tip", Some(c)) => PartGeom::of_sections(&stretch(c, 0.8, 1.0), Some(i)),
            ("root", None) => PartGeom::of_segment(graph, i, 0),
            ("tip", None) => PartGeom::of_segment(graph, i, graph.nodes[i].segments.len().checked_sub(1)?),
            (_, Some(c)) => PartGeom::of_sections(&c.sections, Some(i)),
            (_, None) => PartGeom::of_node(graph, i),
        }
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        for part in cx.parts().filter(|p| p.level == FormLevel::Primary) {
            let Some(i) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)) else { continue };
            let n = &cx.graph.nodes[i];
            let Some(torso) = n.parent.as_deref().and_then(|p| node_index(cx.graph, p)).map(|j| &cx.graph.nodes[j]) else { continue };
            let (Some(first), Some(spine)) = (n.segments.first(), torso.segments.first()) else { continue };
            // The tail root continues the spine: it starts at the rump (within a pelvis radius of
            // the trunk volume) and leaves backward, away from the trunk's forward axis.
            let root = v3(first.start);
            let gap = crate::geom::volume_distance(&torso.segments, &torso.blobs, None, root);
            let pelvis = spine.radii_start[0].max(spine.radii_start[1]);
            if gap > 0.25 * pelvis {
                out.push(
                    module_finding(&cx.module, "root_continues", &part.id, Category::Anatomy, format!("`{}` starts away from the rump", part.id))
                        .evidence(measured("root distance outside the trunk (m)", gap, (f32::MIN, 0.25 * pelvis))),
                );
            }
            let forward = crate::geom::normalize_or(v3(spine.end) - v3(spine.start), Vec3::Z);
            let dir = crate::geom::normalize_or(v3(first.end) - root, -forward);
            let along = dir.dot(forward);
            if along > 0.3 {
                out.push(
                    module_finding(&cx.module, "root_direction", &part.id, Category::Anatomy, format!("`{}` leaves the rump forward", part.id))
                        .evidence(measured("tail direction along the spine", along, (-1.0, 0.3))),
                );
            }
        }
        out
    }

    fn deformation(&self, cx: &DeclareCtx<'_>) -> DeformationSpec {
        let mut out = DeformationSpec::default();
        for n in cx.nodes_of(self) {
            if let Some(id) = node_part(cx.graph, n) {
                out.springs.insert(id, Spring { stiffness: 15.0 + 60.0 * n.stiffness, damping: 1.5 + 4.0 * n.stiffness });
            }
        }
        out
    }
}
