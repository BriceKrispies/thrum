//! Fur lobes: the storybook coat's silhouette breakup (docs/design-ir.md, section 8).
//!
//! A fur lobe is a soft layered leaf or flame shape with real thickness: a five-point path lying
//! along the flow of the coat, its lens sections widening from a narrower root to their widest at
//! about a third of the length and closing to a rounded tip, never thinner than
//! [`LOBE_THICKNESS`] of their width. Lobes are `PartKind::Clump` parts (design `lobe`), rooted
//! just under the designed surface and skinned to the bone they lie on.
//!
//! Lobes are laid on the designed body form once it is final, in overlapping rows:
//!
//! - the ruff (`ruff_lobes` on the neck): rows from under the jaw down over the front of the chest,
//!   each hanging over the roots of the row below, sized by the neck's `ruff`;
//! - the tail tip (`lobes` on the tail): two rings flaring out of the last fifth of the tail and a
//!   flame of three lobes past its tip;
//! - the back of the lower legs (`lobes` on the limbs): two short rows between elbow and wrist (or
//!   knee and hock), the right side the mirror of the left.
//!
//! Part names are `lobe.<site>.<k>`, so the part ids are `<node part>/<site>/lobe.<k>`
//! (`body/neck/ruff/lobe.3`, `tail/tip/lobe.0`, `limb.fore.left/lower/lobe.1`).

use crate::geom::*;
use crate::library::clump::varied;
use crate::library::{
    declare_part, measured, mirror_relations, module_finding, node_index, node_part, part_binding, spec, structure_binding, Built, ConstructionModule,
    DeclareCtx, Declared, DeformationSpec, PartGeom, Stage, ValidateCtx,
};
use crate::overrides::Applied;
use crate::spec::Params;
use glam::Vec3;
use std::f32::consts::PI;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, FormChain, FormSection, Part, PartKind, Result, Side, SpeciesDefinition, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, RegionClass, Relation, RelationKind, Source, Unit};

/// Half thickness of a lobe over its half width, everywhere along it: a lens, never a spike.
pub(crate) const LOBE_THICKNESS: f32 = 0.32;
/// Design id of lobe parts (the mesh sweeps them with the lobe profile).
pub(crate) const LOBE: &str = "lobe";
/// Prefix of lobe part names.
pub(crate) const PREFIX: &str = "lobe.";
/// Height above the ground a whole lobe keeps.
const CLEAR: f32 = 0.012;

/// Width profile of a lobe along its length `u` (0 root, 1 tip): a leaf or flame, narrower at the
/// root, widest at about a third, closing to a rounded tip.
pub(crate) fn lobe_width(u: f32) -> f32 {
    let u = clamp01(u);
    const WIDEST: f32 = 0.35;
    if u <= WIDEST {
        0.55 + 0.45 * (0.5 * PI * u / WIDEST).sin()
    } else {
        1.0 - 0.7 * ((u - WIDEST) / (1.0 - WIDEST)).powf(1.3)
    }
}

/// One lobe to lay: rooted at `root` (on or just under the surface) whose outward normal is
/// `out`, lying along `flow`, `len` long and `half` wide at its widest.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lobe {
    pub root: Vec3,
    pub out: Vec3,
    pub flow: Vec3,
    pub len: f32,
    pub half: f32,
    /// Half thickness over half width (at least [`LOBE_THICKNESS`]).
    pub thick: f32,
    /// How far the tip curls out of the coat, in lobe lengths.
    pub rise: f32,
}

impl Lobe {
    /// A lobe of the default thickness lying close along the coat.
    fn lying(root: Vec3, out: Vec3, flow: Vec3, len: f32, half: f32) -> Lobe {
        Lobe { root, out, flow, len, half, thick: LOBE_THICKNESS, rise: 0.03 }
    }
}

/// The lobe as a part: a path lying along the surface that lifts a little off it over its middle,
/// with lens sections `[half width, half thickness]`.
pub(crate) fn lobe_part(name: String, segment: u32, zone: &str, l: &Lobe) -> Part {
    let out = normalize_or(l.out, Vec3::Y);
    let thick = l.thick.clamp(LOBE_THICKNESS, 0.8);
    let along = l.flow - out * l.flow.dot(out);
    let flow = normalize_or(along + out * 0.12, normalize_or(out.cross(Vec3::X), Vec3::Z));
    let mut path: Vec<[f32; 3]> = Vec::with_capacity(5);
    let mut sections: Vec<[f32; 2]> = Vec::with_capacity(5);
    for j in 0..5 {
        let u = j as f32 / 4.0;
        // Lying on the coat: lifted most over its middle, the tip settling back toward it.
        let lift = l.len * (0.1 * (PI * u).sin() + l.rise * u * u);
        path.push((l.root + flow * (l.len * u) + out * lift).to_array());
        let w = (l.half * lobe_width(u)).max(4e-4);
        sections.push([w, (thick * w).max(2e-4)]);
    }
    let (first, last) = (v3(path[0]), v3(path[4]));
    let ax = basis(last - first, out);
    Part {
        name,
        kind: PartKind::Clump,
        segment,
        center: first.lerp(last, 0.5).to_array(),
        axes: [ax[0].to_array(), ax[1].to_array(), ax[2].to_array()],
        size: [l.half.max(4e-4), (0.5 * (last - first).length()).max(1e-4), (thick * l.half).max(2e-4)],
        tissue: Tissue::Fur,
        zone: zone.to_string(),
        params: [0.0; 4],
        design: LOBE.to_string(),
        path,
        sections,
        profile: Vec::new(),
    }
}

/// Lowest point of a lobe part (its path with its sections, and its box).
fn lobe_low(p: &Part) -> f32 {
    let path = p.path.iter().zip(&p.sections).map(|(q, s)| q[1] - s[0].max(s[1])).fold(f32::MAX, f32::min);
    path.min(ellipsoid_low(p.center, &p.axes, p.size))
}

/// Lay `lobes` as parts `lobe.<site>.<k>` of `node` on `segment`, shortening any that would reach
/// the ground (to 60 %) and leaving out those that still would. A revised `length` of a lobe
/// (`Binding::Part` on its name) scales it from its root.
fn lay_row(node: &mut AnatomyNode, site: &str, segment: u32, zone: &str, lobes: &[Lobe], applied: &Applied) {
    let mut k = node.parts.iter().filter(|p| p.name.starts_with(&format!("{PREFIX}{site}."))).count();
    for l in lobes {
        let name = format!("{PREFIX}{site}.{k}");
        let revised = applied.part(&node.id, &name, "length").map_or(1.0, |a| a.factor());
        for shorten in [1.0, 0.8, 0.6] {
            let mut l = *l;
            l.len *= shorten * revised;
            let part = lobe_part(name.clone(), segment, zone, &l);
            if lobe_low(&part) >= CLEAR {
                node.parts.push(part);
                k += 1;
                break;
            }
        }
    }
}

/// A section's frame: centre, tangent, up and side (`tangent × up`).
fn frame(s: &FormSection) -> (Vec3, Vec3, Vec3, Vec3) {
    let t = normalize_or(v3(s.tangent), Vec3::Z);
    let up = normalize_or(v3(s.up), Vec3::Y);
    (v3(s.center), t, up, normalize_or(t.cross(up), Vec3::X))
}

/// A point at angle `th` around a section from its `-up` side (0) toward `side` (positive), `k`
/// of the way out to its surface, and the outward normal there.
fn around_below(s: &FormSection, th: f32, k: f32) -> (Vec3, Vec3) {
    let (c, _, up, side) = frame(s);
    let (w, b) = (s.half_width.max(1e-4), s.bottom.max(1e-4));
    let p = c + (side * (w * th.sin()) - up * (b * th.cos())) * k;
    (p, normalize_or(side * (th.sin() / w) - up * (th.cos() / b), -up))
}

/// A point at angle `th` all around a section (0 at `up`, toward `side`), `k` of the way out.
fn around(s: &FormSection, th: f32, k: f32) -> (Vec3, Vec3) {
    let (c, _, up, side) = frame(s);
    let w = s.half_width.max(1e-4);
    let h = if th.cos() >= 0.0 { s.top } else { s.bottom }.max(1e-4);
    let p = c + (side * (w * th.sin()) + up * (h * th.cos())) * k;
    (p, normalize_or(side * (th.sin() / w) + up * (th.cos() / h), up))
}

/// Cumulative arc length along a chain's section centres.
fn arcs(chain: &FormChain) -> Vec<f32> {
    let mut cum = vec![0.0f32];
    for w in chain.sections.windows(2) {
        cum.push(cum[cum.len() - 1] + (v3(w[1].center) - v3(w[0].center)).length());
    }
    cum
}

/// Index of the section at fraction `f` of the arc (the nearest one).
fn at_fraction(cum: &[f32], f: f32) -> usize {
    let total = cum.last().copied().unwrap_or(0.0);
    let target = clamp01(f) * total;
    let mut best = (f32::MAX, 0usize);
    for (i, a) in cum.iter().enumerate() {
        let d = (a - target).abs();
        if d < best.0 {
            best = (d, i);
        }
    }
    best.1
}

/// The ruff: rows of lobes from under the jaw down over the front of the chest, on the ventral
/// half of the trunk chain between its `chest` station and the head joint.
fn ruff_lobes(chain: &FormChain, ruff: f32) -> Vec<Lobe> {
    let mut out = Vec::new();
    let n = chain.sections.len();
    let Some(&ic) = chain.stations.get("chest") else { return out };
    let (ic, ih) = (ic as usize, n.saturating_sub(1));
    if ih < ic + 3 {
        return out;
    }
    // Three rows of broad leaves from under the jaw down the front and sides of the chest, each
    // about a quarter of the chest's width long, overlapping like shingles, their tips curling out.
    let spread = 80f32.to_radians();
    let cum = arcs(chain);
    let (a0, a1) = (cum[ic], cum[ih]);
    let chest_w = 2.0 * chain.sections[ic].half_width;
    for (r, f) in [0.08f32, 0.3, 0.52].into_iter().enumerate() {
        let target = lerp(a0, a1, f);
        let i = (ic..=ih).min_by(|&p, &q| (cum[p] - target).abs().total_cmp(&(cum[q] - target).abs())).unwrap_or(ic);
        let s = &chain.sections[i];
        let (_, t, _, _) = frame(s);
        // The coat runs from the head down the throat and over the chest.
        let flow = Vec3::NEG_Y * 0.65 - t * 0.55;
        let m = 7;
        // Lower rows (over the chest) are the longest.
        let len = (0.6 + 0.4 * ruff) * 0.3 * chest_w * (1.1 - 0.25 * f);
        for j in 0..m {
            let th = spread * (2.0 * (j as f32 + 0.5) / m as f32 - 1.0);
            let (root, normal) = around_below(s, th, 0.98);
            let v = varied(r * 7 + j);
            let len = len * (0.9 + 0.2 * (v - 0.75));
            out.push(Lobe { root, out: normal, flow, len, half: 0.45 * len * v, thick: 0.4, rise: 0.1 });
        }
    }
    out
}

/// The tail tip: two rings of lobes flaring out of its last fifth and a flame of three past the tip.
fn tail_lobes(chain: &FormChain, density: f32) -> Vec<Lobe> {
    let mut out = Vec::new();
    let cum = arcs(chain);
    let total = cum.last().copied().unwrap_or(0.0);
    let n = chain.sections.len();
    if total <= 1e-5 || n < 2 {
        return out;
    }
    let size = 0.6 + 0.4 * clamp01(density);
    // Fewer, broader, thicker lobes: a soft flame, not a starburst.
    for (r, (f, m)) in [(0.84f32, 4usize), (0.93, 3)].into_iter().enumerate() {
        let s = &chain.sections[at_fraction(&cum, f)];
        let (_, t, _, _) = frame(s);
        let len = 0.17 * total * size * (0.85 + 0.15 * r as f32);
        for j in 0..m {
            let th = 2.0 * PI * (j as f32 + 0.5 * r as f32) / m as f32;
            let (root, normal) = around(s, th, 0.88);
            out.push(Lobe { root, out: normal, flow: t + normal * 0.35, len, half: 0.5 * len * varied(r * 5 + j), thick: 0.48, rise: 0.08 });
        }
    }
    // The flame past the tip: one along the tail, two leaning to either side and up.
    let s = &chain.sections[n - 1];
    let (c, t, up, side) = frame(s);
    let len = 0.2 * total * size;
    for (j, lean) in [(0usize, Vec3::ZERO), (1, side * 0.4 + up * 0.2), (2, -side * 0.4 + up * 0.2)] {
        let flow = normalize_or(t + lean, t);
        let normal = normalize_or(up - flow * up.dot(flow), up);
        out.push(Lobe { root: c - t * (0.15 * len), out: normal, flow, len: len * (1.0 - 0.12 * j as f32), half: 0.45 * len, thick: 0.48, rise: 0.06 });
    }
    out
}

/// The back of a lower leg: two short rows on its posterior side between the middle joint and the
/// distal one.
fn limb_lobes(chain: &FormChain, density: f32) -> Vec<Lobe> {
    let mut out = Vec::new();
    let pick = |names: &[&str]| names.iter().find_map(|k| chain.stations.get(*k)).map(|i| *i as usize);
    let (Some(a), Some(b)) = (pick(&["elbow", "knee"]), pick(&["wrist", "hock"])) else { return out };
    if b <= a + 1 {
        return out;
    }
    let size = 0.6 + 0.4 * clamp01(density);
    let spread = 48f32.to_radians();
    for (r, f) in [0.35f32, 0.75].into_iter().enumerate() {
        let i = a + ((b - a) as f32 * f).round() as usize;
        let s = &chain.sections[i.min(b)];
        let (_, t, _, _) = frame(s);
        // `bottom` is the posterior extent of a limb section.
        let len = 1.3 * s.bottom * size;
        let m = 3;
        for j in 0..m {
            let th = spread * (2.0 * (j as f32 + 0.5) / m as f32 - 1.0);
            let (root, normal) = around_below(s, th, 0.88);
            out.push(Lobe::lying(root, normal, t + normal * 0.25, len, 0.38 * len * varied(r * 3 + j)));
        }
    }
    out
}

/// Mirror a lobe part across the sagittal plane.
fn mirrored(p: &Part) -> Part {
    let m = |a: [f32; 3]| [-a[0], a[1], a[2]];
    Part { center: m(p.center), axes: [m(p.axes[0]), m(p.axes[1]), m(p.axes[2])], path: p.path.iter().map(|q| m(*q)).collect(), ..p.clone() }
}

/// Lay every designed fur lobe on the finished body form of `graph` (`params` by structure index of
/// `species`). Nothing is laid without a form.
pub(crate) fn lay(species: &SpeciesDefinition, params: &[Option<Params>], graph: &mut AnatomyGraph, applied: &Applied) {
    let Some(form) = graph.form.clone() else { return };
    let chain = |id: &str| form.chains.iter().find(|c| c.id == id);
    let param = |structure: &str, name: &str| -> f32 {
        species.body_plan.structures.iter().position(|s| s.id == structure).and_then(|i| params[i].as_ref()).map_or(0.0, |p| p.get(name))
    };
    for i in 0..graph.nodes.len() {
        let (kind, structure, side, id) = {
            let n = &graph.nodes[i];
            (n.kind, n.structure.clone(), n.side, n.id.clone())
        };
        match kind {
            // A ruff needs a coat (a sleek aquatic neck has none), a tail tip a tuft or plume, a leg no
            // webbing.
            StructureKind::Neck if param(&structure, "ruff_lobes") > 0.5 && param(&structure, "ruff") > 0.3 => {
                let Some(c) = chain("trunk") else { continue };
                let lobes = ruff_lobes(c, param(&structure, "ruff"));
                lay_row(&mut graph.nodes[i], "ruff", 0, "throat", &lobes, applied);
            }
            StructureKind::Tail
                if param(&structure, "lobes") > 0.5
                    && param(&structure, "tuft").max(0.8 * param(&structure, "plume")) > 0.25
                    && param(&structure, "fluke") < 0.2 =>
            {
                let Some(c) = chain(&id) else { continue };
                let last = graph.nodes[i].segments.len().saturating_sub(1) as u32;
                let lobes = tail_lobes(c, param(&structure, "lobes"));
                lay_row(&mut graph.nodes[i], "tip", last, "tail_tip", &lobes, applied);
            }
            StructureKind::Limb
                if param(&structure, "lobes") > 0.5 && param(&structure, "webbing") < 0.2 && side != Side::Right && graph.nodes[i].segments.len() > 1 =>
            {
                let Some(c) = chain(&id) else { continue };
                let lobes = limb_lobes(c, param(&structure, "lobes"));
                lay_row(&mut graph.nodes[i], "lower", 1, "limb_lower", &lobes, applied);
                // The right leg takes the mirror of the left's lobes.
                let Some(right) = graph.nodes[i].mirror_of.clone().and_then(|r| node_index(graph, &r)) else { continue };
                let copies: Vec<Part> = graph.nodes[i].parts.iter().filter(|p| p.name.starts_with(&format!("{PREFIX}lower."))).map(mirrored).collect();
                graph.nodes[right].parts.extend(copies);
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------------ module

/// Fur lobes and the ruff they cover: each lobe is its own tertiary part under the part it lies on,
/// the ruff a secondary part of the neck.
pub(crate) struct FurLobe;
pub(crate) static MODULE: FurLobe = FurLobe;

/// `(site, structure parameter that sizes the site's lobes)`.
fn density_param(site: &str) -> &'static str {
    match site {
        "ruff" => "ruff",
        _ => "lobes",
    }
}

/// Site and index of a lobe part name `lobe.<site>.<k>`.
pub(crate) fn site_of(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix(PREFIX)?.rsplit_once('.')
}

/// The ruff region of the trunk chain: from its `chest` station to the head joint, rooted at its
/// `neck_base`.
fn ruff_geom(graph: &AnatomyGraph, node: Option<usize>) -> Option<PartGeom> {
    let c = graph.form.as_ref()?.chains.iter().find(|c| c.id == "trunk")?;
    let from = *c.stations.get("chest")? as usize;
    let mut g = PartGeom::of_sections(c.sections.get(from..)?, node)?;
    if let Some(base) = c.stations.get("neck_base").and_then(|i| c.sections.get(*i as usize)) {
        g.root = v3(base.center);
    }
    Some(g)
}

impl ConstructionModule for FurLobe {
    fn id(&self) -> ModuleId {
        ModuleId::new("fur_lobe").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: Vec::new(), structures: Vec::new() }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        vec![
            spec("length", Unit::Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "length")),
            spec("density", Unit::Fraction, (0.0, 1.0), 1.0, structure_binding("{node}", "lobes")),
        ]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in &cx.graph.nodes {
            let Some(base) = node_part(cx.graph, n) else { continue };
            let lobes: Vec<&Part> = n.parts.iter().filter(|p| p.kind == PartKind::Clump && p.name.starts_with(PREFIX)).collect();
            if lobes.is_empty() {
                continue;
            }
            let density = |site: &str| -> (f32, thrum_gen_design::Binding) {
                let name = density_param(site);
                let v = cx.params_of(&n.structure).map_or(1.0, |p| p.get(name)).clamp(0.0, 1.0);
                (v, structure_binding(&n.structure, name))
            };
            // The ruff itself: the volume the lobes cover, on the neck.
            if n.kind == StructureKind::Neck {
                if let Ok(ruff) = base.child("ruff") {
                    let (d, bind) = density("ruff");
                    out.parts.push(declare_part(
                        &schema,
                        ruff.clone(),
                        FormLevel::Secondary,
                        RegionClass::Neck,
                        vec![n.id.clone()],
                        false,
                        vec![("length", 1.0, Source::Archetype, part_binding(&n.id, "ruff", "length")), ("density", d, Source::Archetype, bind)],
                    ));
                    out.relations.push(Relation::new(RelationKind::EmergesFrom { region: "throat".into() }, ruff, base.clone()));
                }
            }
            for p in lobes {
                let Some((site, k)) = site_of(&p.name) else { continue };
                let Some(parent) = base.child(site).ok() else { continue };
                let Some(id) = parent.child(&format!("lobe.{k}")).ok() else { continue };
                let (d, bind) = density(site);
                let class = match n.kind {
                    StructureKind::Limb => RegionClass::Limb,
                    StructureKind::Neck => RegionClass::Neck,
                    _ => RegionClass::Appendage,
                };
                out.parts.push(declare_part(
                    &schema,
                    id.clone(),
                    FormLevel::Tertiary,
                    class,
                    vec![n.id.clone()],
                    false,
                    vec![("length", 1.0, Source::Species, part_binding(&n.id, &p.name, "length")), ("density", d, Source::Archetype, bind)],
                ));
                out.relations.push(Relation::new(RelationKind::EmergesFrom { region: "coat".into() }, id, parent));
            }
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, _stage: Stage<'_, '_>) -> Result<Built> {
        // Lobes are laid on the finished body form (`lay`), after the build stages.
        Ok(Built::none())
    }

    fn realize(&self, part: &thrum_gen_design::Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let i = node_index(graph, part.anatomy.first()?)?;
        if part.id.leaf() == "ruff" {
            return ruff_geom(graph, Some(i));
        }
        let site = part.id.path_parent().map(|p| p.leaf().to_string())?;
        let k = part.id.leaf().strip_prefix("lobe.")?;
        let name = format!("{PREFIX}{site}.{k}");
        let p = graph.nodes[i].parts.iter().find(|p| p.name == name)?;
        let (root, tip) = (v3(*p.path.first()?), v3(*p.path.last()?));
        Some(PartGeom {
            root,
            tip,
            dir: normalize_or(tip - root, Vec3::Y),
            size: p.sections.first().map_or(p.size[0], |s| s[0]),
            node: Some(i),
            segments: Some(Vec::new()),
            blobs: Some(Vec::new()),
            sections: Vec::new(),
            head_form: false,
        })
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        for part in cx.parts().filter(|p| p.level == FormLevel::Tertiary) {
            let Some(i) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)) else { continue };
            let Some(site) = part.id.path_parent().map(|p| p.leaf().to_string()) else { continue };
            let Some(k) = part.id.leaf().strip_prefix("lobe.") else { continue };
            let name = format!("{PREFIX}{site}.{k}");
            let Some(p) = cx.graph.nodes[i].parts.iter().find(|p| p.name == name) else { continue };
            // A lobe is a leaf with thickness, never a spike: thick everywhere along it.
            let thin = p.sections.iter().map(|s| s[1] / s[0].max(1e-9)).fold(f32::MAX, f32::min);
            if thin < 0.1 {
                out.push(
                    module_finding(&cx.module, "thickness", &part.id, Category::Detail, format!("`{}` is a sheet, not a lobe", part.id)).evidence(measured(
                        "half thickness / half width",
                        thin,
                        (0.1, 1.0),
                    )),
                );
            }
            // Fur hangs clear of the ground.
            let low = lobe_low(p);
            if low < 0.0 {
                out.push(module_finding(&cx.module, "clear", &part.id, Category::Detail, format!("`{}` reaches into the ground", part.id)).evidence(measured(
                    "lowest lobe point (m)",
                    low,
                    (0.0, f32::MAX),
                )));
            }
        }
        out
    }

    fn deformation(&self, _cx: &DeclareCtx<'_>) -> DeformationSpec {
        DeformationSpec::default()
    }
}
