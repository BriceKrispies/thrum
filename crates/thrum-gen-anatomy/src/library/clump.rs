//! Fur: tuft masses and tapered clump strips rooted in the surface.

use crate::geom::*;
use crate::library::{
    declare_part, measured, mirror_relations, module_finding, node_index, node_part, part_binding, spec, Built, ConstructionModule, DeclareCtx, Declared,
    DeformationSpec, Item, PartGeom, Stage, ValidateCtx,
};
use crate::piece::{Ctx, Mass, Piece};
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, Part, PartKind, Result, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, FormLevel, ModuleContext, ModuleId, ParamSpec, RegionClass, Relation, RelationKind, Source, Unit};

/// A row of overlapping tapered tufts that break the outline along the flow of the
/// coat: `count` tufts with roots spaced evenly from `a` to `b` (points just under the
/// surface), each `len` long and `thick` thick, leaning along `flow` and out along `out`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tufts(piece: &mut Piece, name: &str, seg: usize, a: Vec3, b: Vec3, out: Vec3, flow: Vec3, len: f32, thick: f32, zone: &'static str, ctx: &Ctx) {
    if len <= 0.0 || thick <= 0.0 {
        return;
    }
    // Neighbours overlap: roots no further apart than 0.6 of a tuft.
    let count = (((b - a).length() / (0.6 * len)).ceil() as usize).clamp(1, 12);
    let dir = normalize_or(flow + out * 0.6, out);
    let axes = crate::geom::basis(dir, out);
    let radii = [thick, 0.55 * len, thick * 0.8];
    let axes_a = [axes[0].to_array(), axes[1].to_array(), axes[2].to_array()];
    // The stricter half-thickness overlap (validation may only ask for less).
    let need = 0.5 * thick * 0.8;
    let mut k = 0;
    for i in 0..count {
        let t = if count == 1 { 0.5 } else { i as f32 / (count - 1) as f32 };
        // Root each tuft in the body by construction: sink it along -out until it overlaps
        // the node by the attachment rule, or leave it out.
        let placed = (0..=8).map(|step| a.lerp(b, t) - out * (0.25 * thick * step as f32)).find(|root| {
            let c = (*root + dir * (0.4 * len)).to_array();
            crate::geom::mass_attached(c, &axes_a, radii, need, &|q| crate::geom::volume_distance(&piece.segments, &piece.blobs, None, q))
        });
        if let Some(root) = placed {
            piece
                .mass(Mass::new(format!("tuft.{name}.{k}"), seg, root + dir * (0.4 * len), radii, axes).tissue(Tissue::Fur, zone).blend(ctx.soft(0.6 * thick)));
            k += 1;
        }
    }
}

/// Deterministic variation of the `i`-th element of a row, in `0.75..1.25`.
pub(crate) fn varied(i: usize) -> f32 {
    let x = 0.618_034 * (i as f32 + 1.0) + 0.37;
    0.75 + 0.5 * (x - x.floor())
}

/// Number of clumps at a site for a strength in `0..1`: 3 to 7.
pub(crate) fn clump_count(strength: f32) -> usize {
    ((3.0 + 4.0 * strength.clamp(0.0, 1.0)).round() as usize).clamp(3, 7)
}

/// What a row of fur clumps shares (docs/organism.md, section 12.6).
pub(crate) struct ClumpRow<'a> {
    /// Site name: part names are `clump.<site>.<k>`.
    pub site: &'a str,
    /// Design id of the site: `cheek`, `chest`, `throat`, `elbow`, `hock`, `tail_tip`.
    pub design: &'a str,
    /// Material zone.
    pub zone: &'a str,
    /// Bone the clumps are skinned to.
    pub segment: usize,
    /// Direction the coat lies in.
    pub flow: Vec3,
    /// Mean clump length.
    pub len: f32,
    /// Mean half-width at the root.
    pub half: f32,
    /// Height above the ground the whole clump must keep.
    pub clear: f32,
}

/// Tapered fur clumps (`PartKind::Clump`) rooted at `roots` (each a point on the surface with the
/// direction out of the surface there). Each is a
/// five-point path from the root along the flow, drooping a little under gravity, with lens
/// sections `[half width, half thickness]` that narrow to a quarter at the tip. Lengths and widths
/// vary deterministically along the row. A clump that would come within `clear` of the ground is
/// shortened (down to 40 %) and otherwise left out.
pub(crate) fn clumps(piece: &mut Piece, row: &ClumpRow, roots: &[(Vec3, Vec3)]) {
    let mut k = 0;
    for (i, (root, out)) in roots.iter().enumerate() {
        let out = normalize_or(*out, Vec3::Y);
        let dir = normalize_or(row.flow + out * 0.35, out);
        let half = (row.half * (0.8 + 0.4 * varied(i + 3))).max(4e-4);
        let start = *root - out * (0.2 * half);
        // Hanging with the coat first; failing that, shorter and standing out of the surface.
        for step in 0..10 {
            let (dir, shorten) = if step < 5 { (dir, 1.0 - 0.15 * step as f32) } else { (out, 0.6 - 0.1 * (step - 5) as f32) };
            let len = row.len * varied(i) * shorten;
            let mut path: Vec<[f32; 3]> = Vec::with_capacity(5);
            let mut sections: Vec<[f32; 2]> = Vec::with_capacity(5);
            for j in 0..5 {
                let u = j as f32 / 4.0;
                let q = start + dir * (len * u) + out * (0.1 * len * u * u) - Vec3::Y * (0.16 * len * u * u);
                path.push(q.to_array());
                let w = (half * (1.0 - 0.75 * u)).max(4e-4);
                sections.push([w, (0.4 * w).max(2e-4)]);
            }
            let (first, last) = (Vec3::from_array(path[0]), Vec3::from_array(path[4]));
            let ax = crate::geom::basis(last - first, out);
            let size = [half, (0.5 * (last - first).length()).max(1e-4), (0.4 * half).max(2e-4)];
            let center = first.lerp(last, 0.5);
            let axes = [ax[0].to_array(), ax[1].to_array(), ax[2].to_array()];
            // The whole strip, and the box around it, keep clear of the ground.
            let low = path.iter().zip(&sections).map(|(q, s)| q[1] - s[0].max(s[1])).fold(f32::MAX, f32::min);
            if low.min(crate::geom::ellipsoid_low(center.to_array(), &axes, size)) < row.clear {
                continue;
            }
            piece.parts.push(Part {
                name: format!("clump.{}.{k}", row.site),
                kind: PartKind::Clump,
                segment: row.segment as u32,
                center: center.to_array(),
                axes,
                size,
                tissue: Tissue::Fur,
                zone: row.zone.to_string(),
                params: [0.0; 4],
                design: row.design.to_string(),
                path,
                sections,
                profile: Vec::new(),
            });
            k += 1;
            break;
        }
    }
}

// ------------------------------------------------------------------ module

/// Fur clumps: tapered strips rooted in the surface (tail tips, elbow and hock feathering,
/// cheek ruffs, neck ruffs). Each clump is its own tertiary part.
pub(crate) struct Clump;
pub(crate) static MODULE: Clump = Clump;

/// The part a clump row of `site` grows from, as a leaf under the node's part.
fn site_parent(site: &str) -> Option<&'static str> {
    match site {
        "tail_tip" => Some("tip"),
        "elbow" => Some("elbow"),
        "hock" => Some("ankle"),
        _ => None,
    }
}

fn class_of(kind: StructureKind) -> RegionClass {
    match kind {
        StructureKind::Limb => RegionClass::Limb,
        StructureKind::Tail | StructureKind::Ear | StructureKind::Fin => RegionClass::Appendage,
        StructureKind::Neck => RegionClass::Neck,
        StructureKind::Torso => RegionClass::Trunk,
        _ => RegionClass::Face,
    }
}

/// Scale a clump's length from its root.
fn scale_clump(p: &mut Part, k: f32) {
    let Some(root) = p.path.first().map(|q| v3(*q)) else { return };
    for q in &mut p.path {
        *q = (root + (v3(*q) - root) * k).to_array();
    }
    p.center = (root + (v3(p.center) - root) * k).to_array();
    p.size[1] *= k;
}

impl ConstructionModule for Clump {
    fn id(&self) -> ModuleId {
        ModuleId::new("clump").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext { classes: Vec::new(), structures: Vec::new() }
    }

    fn schema(&self) -> Vec<ParamSpec> {
        vec![spec("length", Unit::Ratio, (0.2, 5.0), 1.0, part_binding("{node}", "{leaf}", "length"))]
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let schema = self.schema();
        let mut out = Declared::default();
        for n in &cx.graph.nodes {
            let Some(base) = node_part(cx.graph, n) else { continue };
            // Fur lobes are the `fur_lobe` module's.
            for p in n.parts.iter().filter(|p| p.kind == PartKind::Clump && !p.name.starts_with(crate::library::fur::PREFIX)) {
                // A clump the part grammar cannot name (a sided row on a centre node) is not declared.
                let Ok(id) = base.child(&p.name) else { continue };
                let site = p.name.strip_prefix("clump.").and_then(|r| r.rsplit_once('.')).map_or("", |(s, _)| s);
                let parent = site_parent(site).and_then(|leaf| base.child(leaf).ok()).unwrap_or_else(|| base.clone());
                out.parts.push(declare_part(
                    &schema,
                    id.clone(),
                    FormLevel::Tertiary,
                    class_of(n.kind),
                    vec![n.id.clone()],
                    false,
                    vec![("length", 1.0, Source::Species, part_binding(&n.id, &p.name, "length"))],
                ));
                out.relations.push(Relation::new(RelationKind::EmergesFrom { region: "coat".into() }, id, parent));
            }
        }
        out.relations.extend(mirror_relations(&out.parts));
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        // Refines every node piece: revised clump lengths, and the clumps tagged tertiary.
        let Stage::Piece(st) = stage else { return Ok(Built::none()) };
        let Some(piece) = st.out.as_mut() else { return Ok(Built::none()) };
        let mut tags = Vec::new();
        for p in piece.parts.iter_mut().filter(|p| p.kind == PartKind::Clump) {
            if let Some(k) = st.ctx.applied.part(st.node, &p.name, "length").map(|a| a.factor()) {
                scale_clump(p, k);
            }
            tags.push((Item::Part(p.name.clone()), FormLevel::Tertiary));
        }
        Ok(Built { tags })
    }

    fn realize(&self, part: &thrum_gen_design::Part, graph: &AnatomyGraph) -> Option<PartGeom> {
        let i = node_index(graph, part.anatomy.first()?)?;
        let p = graph.nodes[i].parts.iter().find(|p| p.name == part.id.leaf())?;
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
        for part in cx.parts() {
            let Some(i) = part.anatomy.first().and_then(|n| node_index(cx.graph, n)) else { continue };
            let Some(p) = cx.graph.nodes[i].parts.iter().find(|p| p.name == part.id.leaf()) else { continue };
            // Fur hangs clear of the ground.
            let low = p.path.iter().zip(&p.sections).map(|(q, s)| q[1] - s[0].max(s[1])).fold(f32::MAX, f32::min);
            if low < 0.0 {
                out.push(module_finding(&cx.module, "clear", &part.id, Category::Detail, format!("`{}` reaches into the ground", part.id)).evidence(measured(
                    "lowest clump point (m)",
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
