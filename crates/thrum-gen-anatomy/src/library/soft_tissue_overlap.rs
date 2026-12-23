//! Soft-tissue overlap: masses that bridge into what carries them (scapula, haunch, tail root,
//! trapezius, ear base, horn pedicle, throat) overlap it, and the compile embeds every mass that
//! does not.

use crate::build::bounds;
use crate::geom::*;
use crate::library::{
    limb_part, measured, module_finding, pid, Built, ConstructionModule, DeclareCtx, Declared, DeformationSpec, PartGeom, PartsPass, Stage, ValidateCtx,
};
use crate::overrides::Applied;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Result, Side, StructureKind, Tissue};
use thrum_gen_design::{Category, Finding, ModuleContext, ModuleId, ParamSpec, Part, PartId, Relation, RelationId, RelationKind};

/// Pull every additive mass that does not overlap what it is attached to (the shared rule
/// of `anatomy.detached`) toward its bone's axis, at most 60 % of the way, in eight steps.
/// Masses that still float are left for validation to report. `extra` raises the overlap a mass
/// `(node, mass)` needs (a revised `Overlaps` amount).
pub(crate) fn embed_masses(nodes: &mut [AnatomyNode], extra: &BTreeMap<(usize, usize), f32>) -> Vec<thrum_gen_core::Repair> {
    use crate::geom::{closest_on_segment, mass_attached, overlap_needed};
    let mut out = Vec::new();
    if nodes.is_empty() {
        return out;
    }
    let (lo, hi) = bounds(nodes);
    let extent = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
    let two_cells = 2.0 * extent / 80.0;
    for ni in 0..nodes.len() {
        for k in 0..nodes[ni].blobs.len() {
            let n = &nodes[ni];
            let b = &n.blobs[k];
            if b.subtract {
                continue;
            }
            let need = overlap_needed(b.radii, two_cells);
            let need = match extra.get(&(ni, k)) {
                Some(e) => need.max(*e),
                None => need,
            };
            let holds = |c: [f32; 3]| mass_attached(c, &b.axes, b.radii, need, &|q| crate::validate::attached_distance(nodes, n, Some(k), q));
            if holds(b.center) {
                continue;
            }
            let Some(seg) = n.segments.get(b.segment as usize) else { continue };
            let c = v3(b.center);
            let (_, q) = closest_on_segment(v3(seg.start), v3(seg.end), c);
            let moved = (1..=8).map(|step| c + (q - c) * (0.075 * step as f32)).find(|m| holds(m.to_array()));
            if let Some(m) = moved {
                let record = n.side != Side::Right;
                let (structure, name) = (n.structure.clone(), b.name.clone());
                nodes[ni].blobs[k].center = m.to_array();
                if record {
                    out.push(thrum_gen_core::Repair {
                        constraint: "anatomy.detached".to_string(),
                        structure,
                        parameter: format!("{name}.inset"),
                        from: 0.0,
                        to: (m - c).length(),
                    });
                }
            }
        }
    }
    out
}

/// The bridge masses of `nodes`: `(node, mass, overlapping part, part it overlaps)`.
pub(crate) fn bridges(nodes: &[AnatomyNode]) -> Vec<(usize, usize, PartId, PartId)> {
    let side = |n: &AnatomyNode| match n.side {
        Side::Left => ".left",
        Side::Right => ".right",
        Side::Center => "",
    };
    let mut out = Vec::new();
    for (ni, n) in nodes.iter().enumerate() {
        let Some(parent) = n.parent.as_deref() else { continue };
        let parent_kind = nodes.iter().find(|o| o.id == parent).map(|o| o.kind);
        for (k, b) in n.blobs.iter().enumerate() {
            if b.subtract || b.bind2.as_ref().is_none_or(|m| m.node != parent) {
                continue;
            }
            let pair = match (n.kind, b.name.as_str(), parent_kind) {
                (StructureKind::Limb, "scapula", _) => (format!("{}/shoulder", limb_part(&n.id)), "body/trunk/ribcage".to_string()),
                (StructureKind::Limb, "haunch", _) => (format!("{}/haunch", limb_part(&n.id)), "body/trunk/pelvis".to_string()),
                (StructureKind::Tail, "root", Some(StructureKind::Torso)) => ("tail/root".to_string(), "body/trunk/pelvis".to_string()),
                (StructureKind::Neck, "trapezius", Some(StructureKind::Torso)) => ("body/neck".to_string(), "body/trunk/ribcage".to_string()),
                (StructureKind::Ear, "base", Some(StructureKind::Head)) => (format!("head/ear{}", side(n)), "head/skull".to_string()),
                (StructureKind::Horn, "pedicle", Some(StructureKind::Head)) => (format!("head/horn{}", side(n)), "head/skull".to_string()),
                (StructureKind::Head, "throat", Some(StructureKind::Neck)) => ("head".to_string(), "body/neck".to_string()),
                _ => continue,
            };
            if let (Some(a), Some(b)) = (pid(&pair.0), pid(&pair.1)) {
                out.push((ni, k, a, b));
            }
        }
    }
    out
}

/// How deep mass `k` of node `ni` reaches into what it is attached to, as a fraction of its
/// smallest radius: the largest overlap for which the attachment rule holds.
pub(crate) fn overlap_amount(nodes: &[AnatomyNode], ni: usize, k: usize) -> f32 {
    let n = &nodes[ni];
    let b = &n.blobs[k];
    let thin = b.radii.iter().copied().fold(f32::MAX, f32::min).max(1e-9);
    let holds = |need: f32| mass_attached(b.center, &b.axes, b.radii, need, &|q| crate::validate::attached_distance(nodes, n, Some(k), q));
    if !holds(0.0) {
        return 0.0;
    }
    let (mut lo, mut hi) = (0.0f32, thin);
    if holds(hi) {
        return 1.0;
    }
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if holds(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo / thin
}

/// The overlap each bridge mass must reach in the second pass, from revised `Overlaps` amounts.
fn revised_overlaps(nodes: &[AnatomyNode], applied: &Applied) -> BTreeMap<(usize, usize), f32> {
    let mut out = BTreeMap::new();
    if applied.relations.is_empty() {
        return out;
    }
    for (ni, k, a, b) in bridges(nodes) {
        let Ok(id) = RelationId::new("overlaps", &a, &b) else { continue };
        if let Some((_, RelationKind::Overlaps { amount })) = applied.relations.get(&id) {
            let thin = nodes[ni].blobs[k].radii.iter().copied().fold(f32::MAX, f32::min);
            out.insert((ni, k), amount * thin);
        }
    }
    out
}

/// Soft-tissue jiggle coefficient of a bridging tissue.
fn jiggle(t: Tissue) -> f32 {
    match t {
        Tissue::Fat => 0.45,
        Tissue::Soft | Tissue::Fur => 0.3,
        Tissue::Muscle => 0.2,
        _ => 0.1,
    }
}

// ------------------------------------------------------------------ module

/// Soft-tissue overlap: owns the `Overlaps` relations of the bridge masses, embeds detached masses
/// and gives the soft parts their jiggle.
pub(crate) struct SoftTissueOverlap;
pub(crate) static MODULE: SoftTissueOverlap = SoftTissueOverlap;

impl ConstructionModule for SoftTissueOverlap {
    fn id(&self) -> ModuleId {
        ModuleId::new("soft_tissue_overlap").expect("a valid id")
    }

    fn context(&self) -> ModuleContext {
        ModuleContext::default()
    }

    fn schema(&self) -> Vec<ParamSpec> {
        Vec::new()
    }

    fn declare(&self, cx: &DeclareCtx<'_>) -> Declared {
        let mut out = Declared::default();
        for (ni, k, a, b) in bridges(&cx.graph.nodes) {
            if !cx.known.contains(&a) || !cx.known.contains(&b) {
                continue;
            }
            let amount = overlap_amount(&cx.graph.nodes, ni, k).clamp(0.0, 1.0);
            let r = Relation::new(RelationKind::Overlaps { amount }, a, b);
            if !out.relations.iter().any(|o| o.id == r.id) {
                out.relations.push(r);
            }
        }
        out
    }

    fn build(&self, stage: Stage<'_, '_>) -> Result<Built> {
        if let Stage::Parts(st) = stage {
            if st.pass == PartsPass::Embed {
                let extra = revised_overlaps(st.nodes, st.applied);
                let repairs = embed_masses(st.nodes, &extra);
                st.repairs.extend(repairs);
            }
        }
        Ok(Built::none())
    }

    fn realize(&self, _part: &Part, _graph: &AnatomyGraph) -> Option<PartGeom> {
        None
    }

    fn validate(&self, cx: &ValidateCtx<'_>) -> Vec<Finding> {
        let mut out = Vec::new();
        // Every bridge mass reaches into what carries it at least a little.
        for (ni, k, a, _) in bridges(&cx.graph.nodes) {
            if overlap_amount(&cx.graph.nodes, ni, k) <= 0.0 {
                out.push(
                    module_finding(&cx.module, "bridge", &a, Category::Anatomy, format!("a bridge mass of `{a}` floats free of what carries it"))
                        .evidence(measured("overlap / smallest radius", 0.0, (1.0e-3, 1.0))),
                );
            }
        }
        out
    }

    fn deformation(&self, cx: &DeclareCtx<'_>) -> DeformationSpec {
        let mut out = DeformationSpec::default();
        for (ni, k, a, _) in bridges(&cx.graph.nodes) {
            let c = jiggle(cx.graph.nodes[ni].blobs[k].tissue);
            let slot = out.soft_tissue.entry(a).or_insert(0.0);
            *slot = slot.max(c);
        }
        if let (Some(belly), Some(torso)) = (pid("body/trunk/waist"), cx.graph.nodes.iter().find(|n| n.kind == StructureKind::Torso)) {
            if let Some(b) = torso.blobs.iter().find(|b| b.name == "belly") {
                out.soft_tissue.insert(belly, jiggle(b.tissue));
            }
        }
        out
    }
}
