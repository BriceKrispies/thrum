//! Assembly of the graph: attaching each structure's piece to its parent,
//! standing the body on its supports, naming, truncation and landmarks.
//!
//! Every builder works in model space and produces the left (or centre)
//! version of a node; right nodes are exact mirrors.

use crate::geom::{elevation, normalize_or, v3};
use crate::grammar::{anchor_use, node_ids, AnchorUse};
use crate::library::quadruped_trunk::{keep_masses_above, torso, SupportHeights};
use crate::library::vertebrate_limb::{is_support, limb_height};
use crate::library::{Built, Levels, PartsPass, PartsStage, PieceStage, Stage};
use crate::piece::{Ctx, ParentGeom, Piece, BIND_PARENT, BIND_SELF};
use crate::spec::{category, stiffness, tissue_zone, Params};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::species::{StructureDef, Symmetry};
use thrum_gen_core::{AnatomyGraph, AnatomyNode, DevelopmentState, Landmark, OntogenError, Result, Side, SpeciesDefinition, StructureKind, ANATOMY_SCHEMA};

/// Side information from a build that the graph does not carry.
#[derive(Clone, Debug, Default)]
pub(crate) struct BuildInfo {
    /// Structures whose chain had to be laid along the ground.
    pub draped: BTreeSet<String>,
    /// Masses pulled inward to overlap what they are attached to.
    pub inset: Vec<thrum_gen_core::Repair>,
    /// The line of action's control points in model space.
    pub gesture: Option<[[f32; 3]; 4]>,
    /// Form level of every mass and part, by structure.
    pub levels: Levels,
}

/// Run one graph-wide parts pass with the modules that take part in it; returns its repairs.
fn parts_pass(pass: PartsPass, nodes: &mut [AnatomyNode], ctx: &Ctx, info: &mut BuildInfo) -> Result<Vec<thrum_gen_core::Repair>> {
    let mut stage =
        PartsStage { pass, nodes, designs: ctx.designs, plan: ctx.plan, applied: ctx.applied, face: ctx.face, repairs: Vec::new(), levels: Levels::default() };
    for m in crate::library::parts_modules(ctx.plan, pass) {
        m.build(Stage::Parts(&mut stage))?;
    }
    info.levels.tags.extend(std::mem::take(&mut stage.levels.tags));
    Ok(stage.repairs)
}

fn internal(msg: String, subject: &str) -> OntogenError {
    OntogenError::new("anatomy.build", msg).subject(subject)
}

pub(crate) fn chain_axis_elevation(node: &AnatomyNode) -> f32 {
    match (node.segments.first(), node.segments.last()) {
        (Some(a), Some(b)) => elevation(v3(b.end) - v3(a.start)),
        _ => 0.0,
    }
}

/// A root moved `shift` degrees around the parent's section, away from the midline (toward the
/// side), at the same relative depth. It never passes the side of the section (90 degrees
/// from the top), so it stays on the skull.
pub(crate) fn shifted_root(pg: &ParentGeom, pos: Vec3, shift: f32) -> Vec3 {
    if shift <= 0.0 {
        return pos;
    }
    let o = pos - pg.c;
    let left = pg.left();
    let (ox, oz) = (o.dot(pg.x), o.dot(pg.z));
    let rho = (ox * ox + oz * oz).sqrt();
    if rho < 1e-9 {
        return pos;
    }
    let reach = crate::geom::section_radius(pg.r, &pg.shape, ox / rho, oz / rho).max(1e-9);
    let depth = rho / reach;
    let phi = (ox * left).atan2(oz);
    let side = std::f32::consts::FRAC_PI_2;
    let to = (phi + shift.to_radians()).min(phi.max(side));
    let along = o - pg.x * ox - pg.z * oz;
    pg.surface(left * to.sin(), to.cos(), depth) + along
}

/// Build the piece for a non-root structure attached at `anchor_name` of `parent`: the
/// construction module the body plan picks for the structure builds it (as node `node`).
#[allow(clippy::too_many_arguments)]
fn build_child(s: &StructureDef, p: &Params, parent: &AnatomyNode, parent_params: &Params, anchor_name: &str, node: &str, ctx: &Ctx) -> Result<(Piece, Built)> {
    let anchor = parent.anchors.get(anchor_name).ok_or_else(|| internal(format!("`{}` has no anchor `{anchor_name}`", parent.id), &s.id))?;
    let seg = parent
        .segments
        .get(anchor.segment as usize)
        .ok_or_else(|| internal(format!("anchor `{anchor_name}` of `{}` names a missing segment", parent.id), &s.id))?;
    if matches!(s.kind, StructureKind::Torso | StructureKind::Digit) {
        return Err(internal(format!("a {:?} cannot be built as a child", s.kind), &s.id));
    }
    let module = ctx.plan.module_of(&s.id).ok_or_else(|| internal(format!("no construction module realizes `{}`", s.id), &s.id))?;
    let pg = ParentGeom::at(seg, v3(anchor.position));
    let mut stage = PieceStage { structure: s, params: p, parent, parent_params, anchor_name, anchor, segment: seg, pg: &pg, node, ctx, out: None };
    let mut built = module.build(Stage::Piece(&mut stage))?;
    built.tags.extend(crate::library::refine_piece(&mut stage)?.tags);
    let piece = stage.out.ok_or_else(|| internal(format!("module `{}` built no piece for `{}`", module.id(), s.id), &s.id))?;
    Ok((piece, built))
}

/// Solve the torso pitch and position so every supporting foot rests on y = 0.
fn place_root(species: &SpeciesDefinition, params: &[Option<Params>], root_index: usize, removed: &BTreeSet<&str>, ctx: &Ctx) -> Piece {
    let structures = &species.body_plan.structures;
    let Some(p) = params[root_index].as_ref() else {
        return Piece::default();
    };
    let root_id = &structures[root_index].id;
    let pitch = p.get("pitch");

    // (standing height, anchor name) of each present supporting limb.
    let mut legs: Vec<(f32, String)> = Vec::new();
    let mut sup = SupportHeights::default();
    for (i, s) in structures.iter().enumerate() {
        let Some(sp) = params[i].as_ref() else { continue };
        if s.kind != StructureKind::Limb || s.parent.as_deref() != Some(root_id.as_str()) || !is_support(&s.role) {
            continue;
        }
        let Some(AnchorUse::Pair(left, _) | AnchorUse::Single(left)) = s.anchor.as_deref().and_then(|a| anchor_use(StructureKind::Torso, s.symmetry, a)) else {
            continue;
        };
        if node_ids(&s.id, s.symmetry).iter().all(|id| removed.contains(id.as_str())) {
            continue;
        }
        let h = limb_height(sp, &s.role, ctx);
        if left.starts_with("shoulder") {
            sup.front = Some(sup.front.map_or(h, |f: f32| f.min(h)));
        } else if left.starts_with("flank") {
            // A middle pair stands at its socket's own height (below).
        } else {
            sup.hind = Some(sup.hind.map_or(h, |f: f32| f.min(h)));
        }
        legs.push((h, left));
    }

    let design = torso(p, pitch, ctx, sup);
    let supports: Vec<(f32, Vec3, String)> = legs.iter().filter_map(|(h, name)| design.anchors.get(name).map(|a| (*h, v3(a.position), name.clone()))).collect();

    let mut phi = 0.0f32;
    if let (Some(front), Some(hind)) =
        (supports.iter().reduce(|a, b| if b.1.z > a.1.z { b } else { a }), supports.iter().reduce(|a, b| if b.1.z < a.1.z { b } else { a }))
    {
        let dh = front.0 - hind.0;
        let a = front.1.y - hind.1.y;
        let b = front.1.z - hind.1.z;
        if b > 1e-4 && dh.abs() > 1e-6 {
            // a cos(phi) + b sin(phi) = dh, smallest |phi|.
            let r = (a * a + b * b).sqrt();
            let alpha = b.atan2(a);
            let c = (dh / r).clamp(-1.0, 1.0).acos();
            let wrap = |v: f32| {
                let tau = std::f32::consts::TAU;
                let w = (v + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
                if w.is_finite() {
                    w
                } else {
                    0.0
                }
            };
            let (p1, p2) = (wrap(alpha - c), wrap(alpha + c));
            phi = if p1.abs() <= p2.abs() { p1 } else { p2 };
        }
    }

    let elev = pitch + phi.to_degrees();
    let mut piece = torso(p, elev, ctx, sup);
    let (first, last) = (piece.segments.first().map(|s| v3(s.start)), piece.segments.last().map(|s| v3(s.end)));
    let mid_z = match (first, last) {
        (Some(a), Some(b)) => 0.5 * (a.z + b.z),
        _ => 0.0,
    };
    let reference = supports.first().and_then(|(h, _, name)| piece.anchors.get(name).map(|a| h - a.position[1]));
    let base_y = if let Some(y) = reference {
        y
    } else {
        // No supports: rest the lowest point of the body on the ground.
        let mut low = f32::MAX;
        for (i, _) in piece.segments.iter().enumerate() {
            for s in [0.0, 1.0] {
                let seg = &piece.segments[i];
                low = low.min(v3(seg.start).lerp(v3(seg.end), s).y - crate::geom::section_drop(seg, s));
            }
        }
        for b in &piece.blobs {
            low = low.min(crate::geom::ellipsoid_low(b.center, &b.axes, b.radii));
        }
        if low.is_finite() {
            -low
        } else {
            0.0
        }
    };
    piece.translate(Vec3::new(0.0, base_y, -mid_z));
    // A middle pair's socket sits at exactly its leg's standing height: the spine's pitch is solved
    // between the front and hind supports only, so a third pair between them would otherwise stand
    // a little above or below the ground.
    for (h, name) in &legs {
        if name.starts_with("flank") {
            for side in [name.clone(), name.replace(".left", ".right")] {
                if let Some(a) = piece.anchors.get_mut(&side) {
                    a.position[1] = *h;
                }
            }
        }
    }
    if let Some(h) = legs.iter().map(|l| l.0).reduce(f32::min) {
        keep_masses_above(&mut piece, (0.15 * h).max(0.005));
    }
    piece
}

struct NodeSpec<'a> {
    id: String,
    s: &'a StructureDef,
    side: Side,
    mirror_of: Option<String>,
    parent: Option<(&'a AnatomyNode, String)>,
}

/// Name the piece's segments, resolve its binding placeholders and landmarks.
fn assemble(spec: NodeSpec, piece: Piece, growth: f32) -> (AnatomyNode, Vec<(String, Landmark)>) {
    let role = match spec.side {
        Side::Center => spec.s.role.clone(),
        Side::Left => format!("{}.left", spec.s.role),
        Side::Right => format!("{}.right", spec.s.role),
    };
    let collision_radius = piece.max_radius();
    let mut segments = piece.segments;
    for (seg, name) in segments.iter_mut().zip(&piece.names) {
        seg.id = format!("{}/{name}", spec.id);
    }
    let (parent, attach_anchor, parent_segment, parent_seg_index, parent_kind) = match &spec.parent {
        Some((pn, anchor)) => {
            let si = pn.anchors.get(anchor).map(|a| a.segment);
            let ps = si.and_then(|i| pn.segments.get(i as usize)).map(|s| s.id.clone());
            (Some(pn.id.clone()), Some(anchor.clone()), ps, si, Some(pn.kind))
        }
        None => (None, None, None, None, None),
    };
    let mut blobs = piece.blobs;
    for b in &mut blobs {
        let resolved = match b.bind2.as_ref().map(|m| m.node.as_str()) {
            Some(BIND_SELF) => Some(spec.id.clone()),
            Some(BIND_PARENT) => parent.clone(),
            _ => None,
        };
        let parent_bind = b.bind2.as_ref().is_some_and(|m| m.node == BIND_PARENT);
        match (resolved, b.bind2.as_mut()) {
            (Some(node), Some(m)) => {
                m.node = node;
                if parent_bind {
                    m.segment = parent_seg_index.unwrap_or(0);
                }
            }
            (None, Some(_)) => b.bind2 = None,
            _ => {}
        }
    }
    let landmarks = piece
        .landmarks
        .into_iter()
        .map(|(name, pos, seg)| {
            let full = if name == "foot" {
                format!("foot.{}", spec.id)
            } else if let Some(i) = name.strip_prefix("toe.") {
                format!("toe.{}.{i}", spec.id)
            } else {
                match spec.side {
                    Side::Center => name,
                    Side::Left => format!("{name}.left"),
                    Side::Right => format!("{name}.right"),
                }
            };
            (full, Landmark { position: pos.to_array(), node: spec.id.clone(), segment: seg })
        })
        .collect();
    let (tissue, zone) = tissue_zone(spec.s.kind, parent_kind);
    let node = AnatomyNode {
        id: spec.id,
        structure: spec.s.id.clone(),
        kind: spec.s.kind,
        role,
        category: category(spec.s.kind),
        parent,
        attach_anchor,
        parent_segment,
        side: spec.side,
        mirror_of: spec.mirror_of,
        segments,
        blobs,
        anchors: piece.anchors,
        blend: piece.blend,
        stiffness: stiffness(spec.s.kind),
        growth,
        truncation: 1.0,
        collision_radius,
        tissue,
        zone: zone.to_string(),
        parts: piece.parts,
    };
    (node, landmarks)
}

/// Cut a node's chain at `fraction` of its arc length.
pub(crate) fn truncate(node: &mut AnatomyNode, fraction: f32) {
    let f = fraction.clamp(0.05, 1.0);
    node.truncation = f;
    if f >= 1.0 || node.segments.is_empty() {
        return;
    }
    let total = node.chain_length();
    let target = total * f;
    // A cut leaves no stub: the final segment keeps at least this much length.
    let min_len = (0.02 * total).max(1e-3);
    let mut cum = 0.0;
    let mut keep = node.segments.len();
    let mut cut_at: Option<(usize, f32)> = None;
    for (i, seg) in node.segments.iter().enumerate() {
        let l = crate::geom::segment_length(seg);
        if cum + l >= target || i + 1 == node.segments.len() {
            let rem = (target - cum).min(l);
            if i > 0 && rem < min_len {
                // Just past a joint: end the chain at the previous joint.
                keep = i;
            } else {
                let rem = if i == 0 { rem.max(min_len.min(l)) } else { rem };
                keep = i + 1;
                cut_at = Some((i, if l > 0.0 { (rem / l).clamp(0.0, 1.0) } else { 1.0 }));
            }
            break;
        }
        cum += l;
    }
    if let Some((i, s)) = cut_at {
        let seg = &mut node.segments[i];
        let a = v3(seg.start);
        let radii = crate::geom::radii_at(seg, s);
        let shape = crate::geom::shape_at(seg, s);
        seg.end = a.lerp(v3(seg.end), s).to_array();
        seg.radii_end = radii;
        seg.shape_end = shape;
    }
    node.segments.truncate(keep);
    // Masses and parts of the last kept segment that lie beyond the new tip would float free of the chain.
    let (tip_a, tip_b) = {
        let l = &node.segments[keep - 1];
        (v3(l.start), v3(l.end))
    };
    let axis = tip_b - tip_a;
    let axis_len2 = axis.length_squared().max(1e-12);
    let keeps = |segment: u32, center: [f32; 3]| {
        if (segment as usize) >= keep {
            return false;
        }
        if segment as usize + 1 < keep {
            return true;
        }
        (v3(center) - tip_a).dot(axis) / axis_len2 <= 1.0
    };
    node.blobs.retain(|b| keeps(b.segment, b.center));
    node.parts.retain(|p| keeps(p.segment, p.center));
    let last = &node.segments[keep - 1];
    let (tip, dir) = (last.end, normalize_or(v3(last.end) - v3(last.start), Vec3::Y).to_array());
    for (name, a) in node.anchors.iter_mut() {
        if a.segment as usize >= keep || name == "tip" {
            a.segment = (keep - 1) as u32;
            a.position = tip;
            a.direction = dir;
        }
    }
    node.collision_radius = node.segments.iter().flat_map(|s| s.radii_start.into_iter().chain(s.radii_end)).fold(0.0, f32::max);
}

/// Compile the active structures into nodes, in declaration order.
pub(crate) fn build_graph(species: &SpeciesDefinition, params: &[Option<Params>], state: &DevelopmentState, ctx: &Ctx) -> Result<(AnatomyGraph, BuildInfo)> {
    let structures = &species.body_plan.structures;
    let removed: BTreeSet<&str> = state.removed.iter().map(String::as_str).collect();
    let mut nodes: Vec<AnatomyNode> = Vec::new();
    let mut landmarks: BTreeMap<String, Landmark> = BTreeMap::new();
    let mut info = BuildInfo::default();

    let mut push = |nodes: &mut Vec<AnatomyNode>, (mut node, marks): (AnatomyNode, Vec<(String, Landmark)>)| {
        if removed.contains(node.id.as_str()) {
            return;
        }
        let mut cut = false;
        if let Some(fr) = state.truncated.get(&node.id) {
            truncate(&mut node, fr.to_f32());
            cut = node.truncation < 1.0;
        }
        for (name, mut l) in marks {
            let n = node.segments.len();
            if cut && (l.segment as usize >= n || name == "tail_tip") {
                if let Some(last) = node.segments.last() {
                    l.position = last.end;
                    l.segment = (n - 1) as u32;
                }
            }
            landmarks.insert(name, l);
        }
        nodes.push(node);
    };

    for (si, s) in structures.iter().enumerate() {
        let Some(p) = params[si].as_ref() else { continue };
        let Some(parent_id) = &s.parent else {
            let mut piece = place_root(species, params, si, &removed, ctx);
            if let (Some(g), Some(first)) = (ctx.gesture, piece.segments.first()) {
                let (frame_elev, len) = ctx.frame.get();
                let (d, u) = (crate::geom::sag(frame_elev), crate::geom::sag(frame_elev + 90.0));
                let (o, _) = g.at(crate::design::PELVIS_ARC);
                let base = v3(first.start);
                info.gesture = Some(g.control().map(|c| (base + d * ((c[0] - o[0]) * len) + u * ((c[1] - o[1]) * len)).to_array()));
            }
            if let Some(a) = piece.anchors.get("tail").map(|a| v3(a.position)) {
                piece.landmark("tail_root", a, 0);
                piece.landmark("tail_tip", a, 0);
            }
            info.levels.add(&s.id, crate::library::quadruped_trunk::MODULE.torso_levels(&piece));
            let spec = NodeSpec { id: s.id.clone(), s, side: Side::Center, mirror_of: None, parent: None };
            push(&mut nodes, assemble(spec, piece, ctx.growth));
            continue;
        };
        let Some(pi) = nodes.iter().position(|n| &n.id == parent_id) else { continue };
        let parent = nodes[pi].clone();
        let parent_params = structures.iter().position(|o| &o.id == parent_id).and_then(|i| params[i].as_ref()).cloned().unwrap_or_default();
        let anchor = s.anchor.as_deref().unwrap_or("");
        let Some(usage) = anchor_use(parent.kind, s.symmetry, anchor) else {
            return Err(OntogenError::new("anatomy.grammar.anchor", format!("`{parent_id}` offers no anchor `{anchor}`")).subject(s.id.clone()));
        };
        match usage {
            AnchorUse::Single(name) => {
                let (piece, built) = match name.strip_suffix(".right") {
                    Some(base) => {
                        let (piece, built) = build_child(s, p, &parent, &parent_params, &format!("{base}.left"), &s.id, ctx)?;
                        (piece.mirrored(), built)
                    }
                    None => build_child(s, p, &parent, &parent_params, &name, &s.id, ctx)?,
                };
                info.levels.add(&s.id, built);
                if piece.draped {
                    info.draped.insert(s.id.clone());
                }
                info.inset.extend(piece.repairs.iter().cloned());
                let spec = NodeSpec { id: s.id.clone(), s, side: Side::Center, mirror_of: None, parent: Some((&parent, name)) };
                push(&mut nodes, assemble(spec, piece, ctx.growth));
            }
            AnchorUse::Pair(left_anchor, right_anchor) => {
                debug_assert_eq!(s.symmetry, Symmetry::Pair);
                let (left, built) = build_child(s, p, &parent, &parent_params, &left_anchor, &format!("{}.left", s.id), ctx)?;
                info.levels.add(&s.id, built);
                if left.draped {
                    info.draped.insert(s.id.clone());
                }
                info.inset.extend(left.repairs.iter().cloned());
                let right = left.mirrored();
                let (lid, rid) = (format!("{}.left", s.id), format!("{}.right", s.id));
                let lspec = NodeSpec { id: lid.clone(), s, side: Side::Left, mirror_of: Some(rid.clone()), parent: Some((&parent, left_anchor)) };
                let rspec = NodeSpec { id: rid, s, side: Side::Right, mirror_of: Some(lid), parent: Some((&parent, right_anchor)) };
                push(&mut nodes, assemble(lspec, left, ctx.growth));
                push(&mut nodes, assemble(rspec, right, ctx.growth));
            }
        }
    }

    // The cages enter the bounds that size the thinness floors; they are rebuilt once the feet
    // are final, so the floors and the final bounds agree.
    parts_pass(PartsPass::FootCages, &mut nodes, ctx, &mut info)?;
    resolve_thin(&mut nodes);
    // The embedding's notes join the pieces' own (a pendant ear shortened to clear the ground),
    // which were recorded while the pieces were built.
    let embedded = parts_pass(PartsPass::Embed, &mut nodes, ctx, &mut info)?;
    info.inset.extend(embedded);
    parts_pass(PartsPass::Ground, &mut nodes, ctx, &mut info)?;
    if ctx.designs.is_some() {
        parts_pass(PartsPass::Lofts, &mut nodes, ctx, &mut info)?;
    }
    parts_pass(PartsPass::FootCages, &mut nodes, ctx, &mut info)?;
    let (bounds_min, bounds_max) = bounds(&nodes);
    let graph = AnatomyGraph {
        form: None,
        design: None,
        schema: ANATOMY_SCHEMA.to_string(),
        family: species.family.clone(),
        nodes,
        bounds_min,
        bounds_max,
        landmarks,
        repairs: Vec::new(),
        mass_kg: 0.0,
        center_of_mass: [0.0; 3],
        art: BTreeMap::new(),
        face: BTreeMap::new(),
        sculpt: Vec::new(),
        junctions: ctx.face.junctions().clone(),
    };
    Ok((graph, info))
}

/// Smallest radius any section or mass may have: a section must be at least one grid
/// cell (a 80th of the largest extent at medium quality) thick.
pub(crate) fn min_radius(nodes: &[AnatomyNode]) -> f32 {
    floor_extent(nodes) / 160.0
}

/// The largest extent of the creature's bounds without its ears, which every thinness floor
/// scales with. The ears are left out so that an ear (a design swap, a longer pendant leaf, an
/// upright ear standing past the nose) never moves the floor of every other part; they are thin
/// sheets lofted on their own and are floored at 1.5 of it like any other ear.
pub(crate) fn floor_extent(nodes: &[AnatomyNode]) -> f32 {
    let body: Vec<AnatomyNode> = nodes.iter().filter(|n| n.kind != StructureKind::Ear).cloned().collect();
    let (lo, hi) = bounds(if body.is_empty() { nodes } else { &body });
    (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max)
}

/// Nodes whose bones may be thinner than a grid cell: declared thin tissue (ears, fins),
/// hidden control bones, tapering horn tips.
pub(crate) fn thin_node(kind: StructureKind) -> bool {
    matches!(
        kind,
        StructureKind::Ear | StructureKind::Fin | StructureKind::Eye | StructureKind::Eyelid | StructureKind::Brow | StructureKind::Jaw | StructureKind::Horn
    )
}

/// Masses that may be thinner than a grid cell: cartilage, membranes and the flat foot pads.
pub(crate) fn thin_tissue(t: thrum_gen_core::Tissue) -> bool {
    matches!(t, thrum_gen_core::Tissue::Cartilage | thrum_gen_core::Tissue::Membrane | thrum_gen_core::Tissue::Pad)
}

/// Half-thickness ears keep everywhere, rim and tip included: 1.5 medium cells.
pub(crate) fn ear_radius(nodes: &[AnatomyNode]) -> f32 {
    min_radius(nodes) * 1.5
}

/// Raise every section and mass that the surface grid could not resolve to one cell,
/// and every part of an ear to 1.5 cells.
fn resolve_thin(nodes: &mut [AnatomyNode]) {
    if nodes.is_empty() {
        return;
    }
    let floor = min_radius(nodes);
    let ear = ear_radius(nodes);
    for n in nodes.iter_mut() {
        if n.kind == StructureKind::Ear {
            for s in &mut n.segments {
                for r in s.radii_start.iter_mut().chain(s.radii_end.iter_mut()) {
                    *r = r.max(ear);
                }
            }
            for b in n.blobs.iter_mut().filter(|b| !b.subtract) {
                for r in &mut b.radii {
                    *r = r.max(ear);
                }
            }
            continue;
        }
        if !thin_node(n.kind) {
            for s in &mut n.segments {
                for r in s.radii_start.iter_mut().chain(s.radii_end.iter_mut()) {
                    *r = r.max(floor);
                }
            }
        }
        for b in n.blobs.iter_mut().filter(|b| !b.subtract && !thin_tissue(b.tissue)) {
            for r in &mut b.radii {
                *r = r.max(floor);
            }
        }
    }
}

/// Number of path points of a loft for a chain of `n` bones.
pub(crate) fn loft_points(n: usize) -> usize {
    (2 * n + 1).clamp(5, 9)
}

/// The designed loft of an ear, horn, fin or tail (docs/geometry.md, "Lofts"): computed for
/// the left (or centre) version and mirrored for the right so pairs stay exact mirrors.
pub(crate) fn loft(node: &AnatomyNode, design: &str, section: &dyn Fn(f32, f32, f32) -> [f32; 2]) -> Option<thrum_gen_core::Part> {
    let right = node.side == Side::Right;
    let segs: Vec<thrum_gen_core::Segment> = node
        .segments
        .iter()
        .map(|s| {
            let mut s = s.clone();
            if right {
                s.start = crate::geom::mirror(s.start);
                s.end = crate::geom::mirror(s.end);
                s.up = crate::geom::mirror(s.up);
            }
            s
        })
        .collect();
    let total: f32 = segs.iter().map(crate::geom::segment_length).sum();
    if segs.is_empty() || total <= 1e-6 {
        return None;
    }
    let k = loft_points(segs.len());
    let mut path = Vec::with_capacity(k);
    let mut sections = Vec::with_capacity(k);
    for j in 0..k {
        let target = total * j as f32 / (k - 1) as f32;
        let mut cum = 0.0;
        let mut at = (segs.len() - 1, 1.0);
        for (i, s) in segs.iter().enumerate() {
            let l = crate::geom::segment_length(s);
            if target <= cum + l || i + 1 == segs.len() {
                at = (i, if l > 0.0 { ((target - cum) / l).clamp(0.0, 1.0) } else { 0.0 });
                break;
            }
            cum += l;
        }
        let s = &segs[at.0];
        let r = crate::geom::radii_at(s, at.1);
        let sh = crate::geom::shape_at(s, at.1);
        path.push(v3(s.start).lerp(v3(s.end), at.1));
        let t = j as f32 / (k - 1) as f32;
        let (w, h) = (r[0], r[1] * sh.dorsal.max(sh.ventral));
        // Sections are `[half width, half thickness]`, by the module's own rule.
        let sec = section(t, w, h);
        sections.push(sec);
    }
    let (first, last) = (path[0], path[k - 1]);
    let axes = crate::geom::basis(last - first, v3(segs[0].up));
    let half = 0.5 * (last - first).length();
    let size = [sections.iter().map(|q| q[0]).fold(1e-4, f32::max), half.max(1e-4), sections.iter().map(|q| q[1]).fold(1e-4, f32::max)];
    let fix = |v: Vec3| if right { crate::geom::mirror_v(v) } else { v };
    let zone = if node.zone.is_empty() { crate::spec::tissue_zone(node.kind, None).1.to_string() } else { node.zone.clone() };
    let zone = if zone.is_empty() && node.kind == StructureKind::Tail { "tail".to_string() } else { zone };
    Some(thrum_gen_core::Part {
        name: "loft".to_string(),
        kind: thrum_gen_core::PartKind::Loft,
        segment: 0,
        center: fix(first.lerp(last, 0.5)).to_array(),
        axes: [fix(axes[0]).to_array(), fix(axes[1]).to_array(), fix(axes[2]).to_array()],
        size,
        tissue: node.tissue,
        zone,
        // params[3] = 1: replaces the node's field surface once lofts are tessellated.
        params: [0.0, 0.0, 0.0, 1.0],
        design: design.to_string(),
        path: path.into_iter().map(|q| fix(q).to_array()).collect(),
        sections,
        profile: Vec::new(),
    })
}

/// Box enclosing every segment end (with its largest reach), every mass and every part.
pub(crate) fn bounds(nodes: &[AnatomyNode]) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let mut grow = |c: [f32; 3], r: f32| {
        for k in 0..3 {
            lo[k] = lo[k].min(c[k] - r);
            hi[k] = hi[k].max(c[k] + r);
        }
    };
    for n in nodes {
        for s in &n.segments {
            let reach = |r: [f32; 2], sh: &thrum_gen_core::SectionShape| r[0].max(r[1] * sh.dorsal.max(sh.ventral)) * crate::geom::corner_factor(sh.square);
            grow(s.start, reach(s.radii_start, &s.shape_start));
            grow(s.end, reach(s.radii_end, &s.shape_end));
        }
        for b in &n.blobs {
            grow(b.center, b.radii[0].max(b.radii[1]).max(b.radii[2]));
        }
        for p in &n.parts {
            if matches!(p.kind, thrum_gen_core::PartKind::Loft | thrum_gen_core::PartKind::Clump) && !p.path.is_empty() {
                // A loft lies along its path, within its sections (never wider than its bones).
                for (q, sec) in p.path.iter().zip(&p.sections) {
                    grow(*q, sec[0].max(sec[1]));
                }
            } else {
                grow(p.center, p.size[0].max(p.size[1]).max(p.size[2]));
            }
        }
    }
    if nodes.is_empty() {
        return ([0.0; 3], [0.0; 3]);
    }
    (lo, hi)
}
