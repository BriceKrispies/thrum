//! Geometric and functional invariants of a compiled graph (docs/geometry.md,
//! "Anatomical invariants"). Shared by `compile_anatomy` and `validate_anatomy`.

use crate::geom::{
    closest_on_segment, ellipse_radius, ellipsoid_distance, ellipsoid_low, inside_blob, inside_part, inside_segment, mass_attached, overlap_needed, radii_at,
    section_drop, segment_frame, segment_length, v3, volume_distance,
};
use crate::library::vertebrate_limb::is_support;
use crate::metrics::{body_metrics, functional};
use glam::Vec3;
use thrum_gen_core::{AnatomyGraph, AnatomyNode, Diagnostic, SectionShape, Side, SpeciesDefinition, StructureKind};

const MIRROR_TOL: f32 = 1e-5;

fn diag(code: &str, msg: String, subjects: &[&str]) -> Diagnostic {
    let mut d = Diagnostic::error(code, msg);
    for s in subjects {
        d = d.subject(*s);
    }
    d
}

pub(crate) fn check_graph(species: &SpeciesDefinition, graph: &AnatomyGraph) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    structure_and_order(species, graph, &mut out);
    dimensions(graph, &mut out);
    support(graph, &mut out);
    symmetry(graph, &mut out);
    attachment(graph, &mut out);
    bindings(graph, &mut out);
    resolution(graph, &mut out);
    detached(graph, &mut out);
    for (a, b) in intersections(graph) {
        out.push(diag("anatomy.intersection", format!("`{a}` and `{b}` interpenetrate"), &[&a, &b]));
    }
    if !graph.nodes.is_empty() {
        out.extend(functional(graph, &body_metrics(graph)));
    }
    out
}

fn structure_and_order(species: &SpeciesDefinition, graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    for (i, n) in graph.nodes.iter().enumerate() {
        if !species.body_plan.structures.iter().any(|s| s.id == n.structure) {
            out.push(diag(
                "anatomy.unknown_structure",
                format!("node `{}` comes from structure `{}`, which the species does not declare", n.id, n.structure),
                &[&n.id],
            ));
        }
        if let Some(p) = &n.parent {
            if !graph.nodes[..i].iter().any(|o| &o.id == p) {
                out.push(diag("anatomy.grammar.parent_order", format!("node `{}` precedes or lacks its parent `{p}`", n.id), &[&n.id, p]));
            }
        }
    }
}

fn dimensions(graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    let ok = |v: f32| v.is_finite() && v > 0.0;
    for n in &graph.nodes {
        if n.segments.is_empty() {
            out.push(diag("anatomy.dimension", format!("node `{}` has no segments", n.id), &[&n.id]));
        }
        let bad_seg = n.segments.iter().any(|s| {
            let l = segment_length(s);
            let radii = s.radii_start.iter().chain(&s.radii_end);
            let shape = |sh: &SectionShape| ok(sh.dorsal) && ok(sh.ventral) && sh.square.is_finite() && sh.pinch_top.is_finite() && sh.pinch_bottom.is_finite();
            !l.is_finite() || l < 1e-4 || radii.clone().any(|r| !ok(*r)) || !shape(&s.shape_start) || !shape(&s.shape_end)
        });
        let bad_blob = n.blobs.iter().any(|b| b.radii.iter().any(|r| !ok(*r)) || !b.center.iter().all(|c| c.is_finite()));
        let bad_part = n.parts.iter().any(|p| p.size.iter().any(|r| !ok(*r)) || !p.center.iter().all(|c| c.is_finite()));
        if bad_seg || bad_blob || bad_part {
            out.push(diag("anatomy.dimension", format!("node `{}` has a degenerate segment, mass or part (zero length or non-positive size)", n.id), &[&n.id]));
        }
    }
}

/// Lowest `y` of a segment's two end sections.
fn segment_low(s: &thrum_gen_core::Segment) -> f32 {
    [(s.start, 0.0), (s.end, 1.0)].into_iter().map(|(c, t)| c[1] - section_drop(s, t)).fold(f32::MAX, f32::min)
}

/// Lowest `y` of the limb's last segment together with its masses and parts, and of all its geometry.
fn limb_lows(n: &AnatomyNode) -> (f32, f32) {
    let last = n.segments.len().saturating_sub(1) as u32;
    let mut foot = n.segments.last().map_or(f32::MAX, segment_low);
    let mut all = n.segments.iter().map(segment_low).fold(f32::MAX, f32::min);
    for b in n.blobs.iter().filter(|b| !b.subtract) {
        let low = ellipsoid_low(b.center, &b.axes, b.radii);
        all = all.min(low);
        if b.segment == last && !b.name.starts_with("tuft.") {
            foot = foot.min(low);
        }
    }
    for p in &n.parts {
        let low = ellipsoid_low(p.center, &p.axes, p.size);
        all = all.min(low);
        if p.segment == last {
            foot = foot.min(low);
        }
    }
    (foot, all)
}

fn support(graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    const BELOW: f32 = 2e-3;
    const ABOVE: f32 = 12e-3;
    let supports: Vec<&AnatomyNode> = graph.nodes.iter().filter(|n| n.kind == StructureKind::Limb && is_support(&n.role)).collect();
    for n in &supports {
        let (foot, all) = limb_lows(n);
        if !(-BELOW..=ABOVE).contains(&foot) || all < -BELOW {
            out.push(diag(
                "anatomy.support",
                format!(
                    "the foot of `{}` does not rest on the ground: its lowest foot geometry is {:.4} m from y = 0 and its lowest geometry {:.4} m",
                    n.id, foot, all
                ),
                &[&n.id],
            ));
        }
    }
    for n in graph.nodes.iter().filter(|n| n.kind != StructureKind::Limb && crate::library::vertebrate_limb::is_resting_support(&n.role)) {
        // The thickness floor may thicken a fine tail tip that lies on the ground by up to a cell;
        // the root end of the first bone lies inside the trunk and is not a contact.
        let floor = crate::build::min_radius(&graph.nodes);
        let low = n
            .segments
            .iter()
            .enumerate()
            .flat_map(|(i, s)| [(i > 0).then(|| s.start[1] - section_drop(s, 0.0)), Some(s.end[1] - section_drop(s, 1.0))])
            .flatten()
            .fold(f32::MAX, f32::min);
        if !(-BELOW - floor..=ABOVE).contains(&low) {
            out.push(diag(
                "anatomy.support",
                format!("`{}` supports the body but does not rest on the ground: its lowest bone section is {:.4} m from y = 0", n.id, low),
                &[&n.id],
            ));
        }
    }
    if supports.is_empty() {
        return;
    }
    for n in graph.nodes.iter().filter(|n| n.kind == StructureKind::Torso) {
        let seg_low = n.segments.iter().map(segment_low).fold(f32::MAX, f32::min);
        let blob_low = n.blobs.iter().filter(|b| !b.subtract).map(|b| ellipsoid_low(b.center, &b.axes, b.radii)).fold(f32::MAX, f32::min);
        if seg_low.min(blob_low) <= 0.0 {
            out.push(diag("anatomy.support", format!("the torso `{}` reaches the ground; the supporting limbs are too short to carry it", n.id), &[&n.id]));
        }
    }
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= MIRROR_TOL)
}

fn mirrored(a: [f32; 3], b: [f32; 3]) -> bool {
    close([-a[0], a[1], a[2]], b)
}

fn is_mirror(l: &AnatomyNode, r: &AnatomyNode) -> bool {
    let close2 = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() <= MIRROR_TOL && (a[1] - b[1]).abs() <= MIRROR_TOL;
    let bind_eq = |a: &Option<thrum_gen_core::MassBinding>, b: &Option<thrum_gen_core::MassBinding>| match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.segment == b.segment && (a.weight - b.weight).abs() <= MIRROR_TOL,
        _ => false,
    };
    l.segments.len() == r.segments.len()
        && l.segments.iter().zip(&r.segments).all(|(a, b)| {
            mirrored(a.start, b.start)
                && mirrored(a.end, b.end)
                && mirrored(a.up, b.up)
                && close2(a.radii_start, b.radii_start)
                && close2(a.radii_end, b.radii_end)
                && a.shape_start == b.shape_start
                && a.shape_end == b.shape_end
                && a.joint == b.joint
        })
        && l.blobs.len() == r.blobs.len()
        && l.blobs.iter().zip(&r.blobs).all(|(a, b)| {
            a.name == b.name
                && a.segment == b.segment
                && a.tissue == b.tissue
                && mirrored(a.center, b.center)
                && close(a.radii, b.radii)
                && (0..3).all(|k| mirrored(a.axes[k], b.axes[k]))
                && bind_eq(&a.bind2, &b.bind2)
        })
        && l.parts.len() == r.parts.len()
        && l.parts.iter().zip(&r.parts).all(|(a, b)| {
            a.name == b.name && a.kind == b.kind && mirrored(a.center, b.center) && close(a.size, b.size) && (0..3).all(|k| mirrored(a.axes[k], b.axes[k]))
        })
        && l.anchors.len() == r.anchors.len()
        && l.anchors
            .iter()
            .zip(&r.anchors)
            .all(|((ka, a), (kb, b))| ka == kb && a.segment == b.segment && mirrored(a.position, b.position) && mirrored(a.direction, b.direction))
}

fn symmetry(graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    for l in graph.nodes.iter().filter(|n| n.side == Side::Left) {
        let Some(rid) = &l.mirror_of else { continue };
        let Some(r) = graph.node(rid) else { continue };
        if r.mirror_of.as_deref() != Some(l.id.as_str()) {
            out.push(diag("anatomy.symmetry", format!("`{}` and `{rid}` do not name each other as mirrors", l.id), &[&l.id, rid]));
            continue;
        }
        if l.truncation < 1.0 || r.truncation < 1.0 {
            continue;
        }
        if !is_mirror(l, r) {
            out.push(diag("anatomy.symmetry", format!("`{rid}` is not an exact mirror of `{}`", l.id), &[&l.id, rid]));
        }
    }
}

/// True when `p` lies inside `node`'s shaped tubes, additive masses or parts (with a 5 % margin).
pub(crate) fn inside_envelope(node: &AnatomyNode, p: Vec3) -> bool {
    node.segments.iter().any(|s| inside_segment(s, p, 1.05))
        || node.blobs.iter().any(|b| !b.subtract && inside_blob(b, p, 1.05))
        || node.parts.iter().any(|part| inside_part(part, p, 1.05))
}

fn attachment(graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    let form = crate::library::head_form::form(graph);
    for n in &graph.nodes {
        let (Some(pid), Some(first)) = (&n.parent, n.segments.first()) else { continue };
        let Some(parent) = graph.node(pid) else { continue };
        // A head with a face cage: its surface is the primary form the cage lies on.
        let inside = match (&form, parent.kind) {
            (Some(f), StructureKind::Head) => f.solid_world(v3(first.start)) <= 0.0,
            // A head on the form is seated on the neck at its skull base (`CraniumDims::neck_seat`):
            // its skull bone starts inside the form, whose neck volume carries the neck's end into
            // the skull, so a neck thinner than the head still holds it.
            (Some(f), _) if n.kind == StructureKind::Head => inside_envelope(parent, v3(first.start)) || f.solid_world(v3(first.start)) <= 0.0,
            _ => inside_envelope(parent, v3(first.start)),
        };
        if !inside {
            out.push(diag("anatomy.attachment", format!("the root of `{}` lies outside the surface of its parent `{pid}`", n.id), &[&n.id, pid]));
        }
    }
}

/// The thinnest section or mass the surface grid resolves for this graph (a little under one
/// medium cell): the floor of `anatomy.thin` and of the final flooring pass. Measured on the
/// creature without its ears ([`crate::build::floor_extent`]).
pub(crate) fn thin_floor(graph: &AnatomyGraph) -> f32 {
    0.98 * crate::build::floor_extent(&graph.nodes) / 160.0
}

/// Most a fur cue (a `tuft.` mass) is thickened to reach the floor; a thinner one is left out.
const TUFT_THICKENING: f32 = 2.0;

/// The final flooring pass, after every module has built and every repair has run: raise every
/// mass and section `resolution` would find too thin to exactly its floor (ears to 1.5 floors),
/// measured against the same bounds, so `anatomy.thin` cannot arise. A fur tuft that would need
/// more than double its thickness is dropped instead (a fat tuft is worse than none), and noted
/// as a repair. Nothing changes where nothing is under the floor.
pub(crate) fn floor_thin(graph: &mut AnatomyGraph) -> Vec<thrum_gen_core::Repair> {
    let mut notes = Vec::new();
    if graph.nodes.is_empty() {
        return notes;
    }
    let thin = thin_floor(graph);
    if thin.is_nan() || thin <= 0.0 {
        return notes;
    }
    for n in &mut graph.nodes {
        let ear = n.kind == StructureKind::Ear;
        let mass_floor = |t: thrum_gen_core::Tissue| {
            if ear {
                1.5 * thin
            } else if crate::build::thin_tissue(t) {
                0.0
            } else {
                thin
            }
        };
        let mut k = 0;
        while k < n.blobs.len() {
            let b = &n.blobs[k];
            let need = mass_floor(b.tissue);
            let smallest = b.radii.iter().copied().fold(f32::MAX, f32::min);
            if b.subtract || need <= 0.0 || smallest >= need {
                k += 1;
                continue;
            }
            if b.name.starts_with("tuft.") && need > TUFT_THICKENING * smallest {
                notes.push(thrum_gen_core::Repair {
                    constraint: "anatomy.thin".to_string(),
                    structure: n.structure.clone(),
                    parameter: b.name.clone(),
                    from: smallest,
                    to: 0.0,
                });
                n.blobs.remove(k);
                continue;
            }
            for r in &mut n.blobs[k].radii {
                *r = r.max(need);
            }
            k += 1;
        }
        if ear || !crate::build::thin_node(n.kind) {
            let need = if ear { 1.5 * thin } else { thin };
            for s in &mut n.segments {
                for r in s.radii_start.iter_mut().chain(s.radii_end.iter_mut()) {
                    *r = r.max(need);
                }
            }
        }
    }
    notes
}

/// Carving finer than the surface grid shatters; sections thinner than a cell break up.
fn resolution(graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    if graph.nodes.is_empty() {
        return;
    }
    let extent = (0..3).map(|k| graph.bounds_max[k] - graph.bounds_min[k]).fold(0.0f32, f32::max);
    let carve_min = extent / 27.0;
    let thin = thin_floor(graph);
    for n in &graph.nodes {
        for b in &n.blobs {
            let smallest = b.radii.iter().copied().fold(f32::MAX, f32::min);
            if b.subtract && smallest < carve_min {
                out.push(
                    diag(
                        "anatomy.sub_resolution",
                        format!(
                            "carved mass `{}` of `{}` is {smallest:.4} m across its narrowest axis; the surface cannot resolve carving under {carve_min:.4} m",
                            b.name, n.id
                        ),
                        &[&n.id],
                    )
                    .hint("model the form with additive masses and leave fine detail to the material"),
                );
            }
            if !b.subtract && !crate::build::thin_tissue(b.tissue) && smallest < thin {
                out.push(diag("anatomy.thin", format!("mass `{}` of `{}` is thinner than a surface cell", b.name, n.id), &[&n.id]));
            }
        }
        let ear = n.kind == StructureKind::Ear;
        let floor = if ear { 1.5 * thin } else { thin };
        if ear {
            let m = n.blobs.iter().filter(|b| !b.subtract).flat_map(|b| b.radii).fold(f32::MAX, f32::min);
            if m < floor {
                out.push(diag("anatomy.thin", format!("a mass of the ear `{}` is thinner than 1.5 surface cells", n.id), &[&n.id]));
            }
        }
        if ear || !crate::build::thin_node(n.kind) {
            let r = n.segments.iter().flat_map(|s| s.radii_start.into_iter().chain(s.radii_end)).fold(f32::MAX, f32::min);
            if r < floor {
                out.push(diag("anatomy.thin", format!("a section of `{}` is thinner than a surface cell", n.id), &[&n.id]));
            }
        }
    }
}

/// Signed distance from `p` to everything a mass on `n` may hold on to: `n` itself (except the
/// mass `skip`), the node it is bound to, and the parent for masses on the first bone.
pub(crate) fn attached_distance(nodes: &[AnatomyNode], n: &AnatomyNode, skip: Option<usize>, p: Vec3) -> f32 {
    let find = |id: &str| nodes.iter().find(|o| o.id == id);
    let mut d = volume_distance(&n.segments, &n.blobs, skip, p);
    if let Some(b) = skip.and_then(|k| n.blobs.get(k)) {
        if let Some(o) = b.bind2.as_ref().and_then(|m| find(&m.node)).filter(|o| o.id != n.id) {
            d = d.min(volume_distance(&o.segments, &o.blobs, None, p));
        }
        if b.segment == 0 {
            if let Some(pn) = n.parent.as_deref().and_then(find) {
                d = d.min(volume_distance(&pn.segments, &pn.blobs, None, p));
            }
        }
    }
    d
}

/// Signed distance from `p` to everything a child node's root may be embedded in: the parent
/// (bone and masses), the child's own masses bridging to the parent and the parent's masses
/// bridging to the child.
pub(crate) fn root_distance(graph: &AnatomyGraph, child: &AnatomyNode, parent: &AnatomyNode, p: Vec3) -> f32 {
    // A head with a face cage: its volume is the primary form the cage lies on.
    let form = if parent.kind == StructureKind::Head { crate::library::head_form::form(graph) } else { None };
    let mut d = match form {
        Some(f) => f.solid_world(p),
        None => volume_distance(&parent.segments, &parent.blobs, None, p),
    };
    for b in child.blobs.iter().filter(|b| !b.subtract && b.bind2.as_ref().is_some_and(|m| m.node == parent.id)) {
        d = d.min(ellipsoid_distance(b.center, &b.axes, b.radii, p));
    }
    for b in parent.blobs.iter().filter(|b| !b.subtract && b.bind2.as_ref().is_some_and(|m| m.node == child.id)) {
        d = d.min(ellipsoid_distance(b.center, &b.axes, b.radii, p));
    }
    d
}

/// Every mass must overlap something it is attached to, and every child node's root region
/// must overlap what it is attached to, by `min(2 medium cells, half the thickness)`.
fn detached(graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    if graph.nodes.is_empty() {
        return;
    }
    let extent = (0..3).map(|k| graph.bounds_max[k] - graph.bounds_min[k]).fold(0.0f32, f32::max);
    let two_cells = 2.0 * extent / 80.0;
    for n in &graph.nodes {
        for (k, b) in n.blobs.iter().enumerate() {
            if b.subtract {
                continue;
            }
            let need = overlap_needed(b.radii, two_cells);
            if !mass_attached(b.center, &b.axes, b.radii, need, &|q| attached_distance(&graph.nodes, n, Some(k), q)) {
                out.push(
                    diag("anatomy.detached", format!("mass `{}` of `{}` barely touches what it is attached to", b.name, n.id), &[&n.id])
                        .hint("move the mass into the volume it belongs to"),
                );
            }
        }
        let parent = n.parent.as_deref().and_then(|x| graph.node(x));
        if let (Some(pn), Some(first)) = (parent, n.segments.first()) {
            // The root region: a ball of the root's thickness around the root.
            let r = first.radii_start[0].min(first.radii_start[1]);
            let need = two_cells.min(0.5 * r);
            if root_distance(graph, n, pn, v3(first.start)) - r > -need {
                out.push(diag("anatomy.detached", format!("the root of `{}` is not embedded in its parent `{}`", n.id, pn.id), &[&n.id, &pn.id]));
            }
        }
    }
}

/// Every second binding names an existing bone adjacent to the mass's own bone.
fn bindings(graph: &AnatomyGraph, out: &mut Vec<Diagnostic>) {
    for n in &graph.nodes {
        for b in &n.blobs {
            let Some(m) = &b.bind2 else { continue };
            let adjacent = if m.node == n.id {
                (m.segment as i64 - b.segment as i64).abs() == 1 && (m.segment as usize) < n.segments.len()
            } else if n.parent.as_deref() == Some(m.node.as_str()) {
                let parent_bone = graph.node(&m.node).and_then(|p| p.segments.get(m.segment as usize)).map(|s| s.id.as_str());
                b.segment == 0 && parent_bone.is_some() && parent_bone == n.parent_segment.as_deref()
            } else {
                false
            };
            if !adjacent || !(0.0..=1.0).contains(&m.weight) {
                out.push(diag(
                    "anatomy.binding",
                    format!("mass `{}` of `{}` is bound to `{}` bone {}, which is not adjacent to its own bone", b.name, n.id, m.node, m.segment),
                    &[&n.id],
                ));
            }
        }
    }
}

/// Smallest clearance between the chains of `a` (sampled beyond its root
/// quarter) and `b`; negative when the surfaces interpenetrate.
///
/// Radii are floored at `floor`, the thinnest section mesh synthesis produces.
///
/// A node of a mirrored pair whose chain reaches across the mirror plane meets its mirror image
/// there, however close to its root that happens (the root quarter is not sampled, so a pair that
/// crosses just above the skull would otherwise pass): the clearance is then minus the farthest
/// reach across the plane, which shrinks as the pair opens.
pub(crate) fn clearance(a: &AnatomyNode, b: &AnatomyNode, floor: f32) -> f32 {
    if a.mirror_of.as_deref() == Some(b.id.as_str()) || b.mirror_of.as_deref() == Some(a.id.as_str()) {
        if let Some(reach) = mirror_crossing(a) {
            return -reach;
        }
    }
    let total = a.chain_length().max(1e-9);
    let mut cum = 0.0;
    let mut best = f32::MAX;
    for sa in &a.segments {
        let la = segment_length(sa);
        let fa = segment_frame(sa);
        for k in 0..=4 {
            let s = k as f32 / 4.0;
            if (cum + la * s) / total < 0.25 {
                continue;
            }
            let pa = v3(sa.start).lerp(v3(sa.end), s);
            for sb in &b.segments {
                let (t, pb) = closest_on_segment(v3(sb.start), v3(sb.end), pa);
                let d = (pb - pa).length();
                if d < 1e-9 {
                    return -1.0;
                }
                let w = (pb - pa) / d;
                let ra = ellipse_radius(&fa, radii_at(sa, s), w).max(floor);
                let rb = ellipse_radius(&segment_frame(sb), radii_at(sb, t), -w).max(floor);
                best = best.min(d - ra - rb);
            }
        }
        cum += la;
    }
    best
}

/// How far the chain of a sided node reaches across the mirror plane `x = 0` from its root's side,
/// or `None` when it stays on its own side (or its root sits on the plane).
fn mirror_crossing(n: &AnatomyNode) -> Option<f32> {
    let root = n.segments.first()?.start[0];
    if root.abs() < 1e-5 {
        return None;
    }
    let reach = n.segments.iter().map(|s| -s.end[0] * root.signum()).fold(f32::MIN, f32::max);
    (reach > 0.0).then_some(reach.max(1e-6))
}

/// Thinnest section mesh synthesis produces for this graph.
pub(crate) fn thickness_floor(graph: &AnatomyGraph) -> f32 {
    // Mesh synthesis thickens every thin section to 0.8 cell, with the cell a
    // 48th of the largest bounds extent at low quality.
    let extent = (0..3).map(|k| graph.bounds_max[k] - graph.bounds_min[k]).fold(0.0f32, f32::max);
    0.8 * extent / 48.0
}

/// True when the two nodes are rigid structures (ears, horns) that may not touch.
fn rigid(n: &AnatomyNode) -> bool {
    matches!(n.kind, StructureKind::Ear | StructureKind::Horn)
}

/// Pairs of non-adjacent ears and horns whose surfaces interpenetrate.
pub(crate) fn intersections(graph: &AnatomyGraph) -> Vec<(String, String)> {
    let floor = thickness_floor(graph);
    let nodes: Vec<&AnatomyNode> = graph.nodes.iter().filter(|n| rigid(n)).collect();
    let mut out = Vec::new();
    for (i, a) in nodes.iter().enumerate() {
        for b in &nodes[i + 1..] {
            let adjacent = a.parent.as_deref() == Some(b.id.as_str()) || b.parent.as_deref() == Some(a.id.as_str());
            if adjacent {
                continue;
            }
            if clearance(a, b, floor) <= 0.0 || clearance(b, a, floor) <= 0.0 {
                out.push((a.id.clone(), b.id.clone()));
            }
        }
    }
    out
}
