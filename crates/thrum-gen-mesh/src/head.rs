//! The head-cage pipeline (docs/organism.md, section 12.3): fields restricted to
//! the head group, the neck seam, cage subdivision with re-projection, the body
//! extracted with an open neck, the stitch between them and the head's chart.

use crate::cage::{self, Cage, HeadInputs, Seam, VClass};
use crate::cleanup::{self, project, CleanStats};
use crate::extract;
use crate::field::{any_perpendicular, MeshField};
use crate::morph;
use crate::subdiv::{self, PolyMesh, Stencil};
use glam::{DVec3, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{AnatomyGraph, MeshQuality, OntogenError, Result, StructureKind, Tissue};

fn fail(m: impl Into<String>) -> OntogenError {
    OntogenError::new("mesh.head_cage", m.into())
}

/// Which nodes belong where when the head cage is active.
pub(crate) struct Masks {
    /// Head, jaw and brows: their field defines the head's form.
    pub head_group: Vec<bool>,
    /// Everything meshed by the grid (the head group, eyes and lids excluded).
    pub body: Vec<bool>,
    /// Nodes under the head meshed by the grid as their own components (ears, horns, crests).
    pub attachment: Vec<bool>,
}

fn descends_from(graph: &AnatomyGraph, mut i: usize, ancestor: usize) -> bool {
    for _ in 0..graph.nodes.len() {
        let Some(p) = graph.nodes[i].parent.as_deref().and_then(|p| graph.node_index(p)) else { return false };
        if p == ancestor {
            return true;
        }
        i = p;
    }
    false
}

pub(crate) fn masks(graph: &AnatomyGraph, head: usize) -> Masks {
    let n = graph.nodes.len();
    let mut m = Masks { head_group: vec![false; n], body: vec![false; n], attachment: vec![false; n] };
    for (i, node) in graph.nodes.iter().enumerate() {
        let under = descends_from(graph, i, head);
        let group = i == head || (under && matches!(node.kind, StructureKind::Jaw | StructureKind::Brow));
        let skip = under && matches!(node.kind, StructureKind::Eye | StructureKind::Eyelid);
        m.head_group[i] = group;
        m.body[i] = !group && !skip;
        m.attachment[i] = under && !group && !skip;
    }
    m
}

/// The neck seam: a plane across the neck, far enough below the head that the head group no
/// longer reaches it.
fn find_seam(graph: &AnatomyGraph, inp: &HeadInputs, hg: &MeshField) -> Result<Seam> {
    let neck = &graph.nodes[inp.neck];
    let last = neck.segments.last().ok_or_else(|| fail("the neck has no segments"))?;
    let a = Vec3::from_array(last.end);
    let n = (a - Vec3::from_array(last.start)).try_normalize().ok_or_else(|| fail("the neck's last bone has no length"))?;
    let r_neck = neck.segments.iter().flat_map(|s| [s.radii_start, s.radii_end]).flat_map(|r| r.into_iter()).fold(0.0f32, f32::max);
    let limit = 0.85 * neck.chain_length();
    let e1 = any_perpendicular(n);
    let e2 = n.cross(e1);
    let mut own = vec![0.0f32; hg.node_count()];
    let mut depth = limit;
    for k in 0..40 {
        let d = (r_neck * (0.5 + 0.25 * k as f32)).min(limit);
        let o = a - n * d;
        let clear = [0.0f32, 1.3, 2.5, 3.5].iter().all(|&rho| {
            (0..16).all(|j| {
                let t = 2.0 * std::f32::consts::PI * j as f32 / 16.0;
                hg.eval(o + (e1 * t.cos() + e2 * t.sin()) * (rho * r_neck), &mut own) > 0.15 * r_neck
            })
        });
        if clear || d >= limit {
            depth = d;
            break;
        }
    }
    Ok(Seam { origin: a - n * depth, normal: n, reach: 3.5 * r_neck })
}

/// The cage subdivided twice, re-projected after each level.
pub(crate) struct Subdivided {
    pub positions: Vec<Vec3>,
    pub faces: Vec<Vec<u32>>,
    /// Level-2 vertices in terms of cage vertices.
    pub stencils: Vec<Stencil>,
    /// The jaw's pose when the face sets an open mouth: `positions` are then the rest pose (the
    /// jaw turned by the rest gape) and this keeps the closed mesh and the jaw's weights.
    pub jaw: Option<crate::mouth::JawPose>,
}

fn propagate(class: &[VClass], stencils: &[Stencil]) -> Vec<VClass> {
    stencils
        .iter()
        .enumerate()
        .map(|(k, s)| {
            // Mostly body (the designed body cage and the neck ring joined to it): designed.
            // Otherwise the body's share is ignored and the head's rules apply.
            let body: f32 = s.iter().filter(|&&(v, _)| class[v as usize] == VClass::Body).map(|&(_, w)| w).sum();
            if body >= 0.5 - 1.0e-6 {
                return VClass::Body;
            }
            let own: Stencil;
            let s = if body > 0.0 {
                own = s.iter().copied().filter(|&(v, _)| class[v as usize] != VClass::Body).collect();
                &own
            } else {
                s
            };
            // A vertex point (same index as its parent) of a mouth corner stays a corner.
            if class.get(k) == Some(&VClass::Surface) {
                return VClass::Surface;
            }
            // Anything touching the nose pad keeps its designed (subdivided) shape.
            if s.iter().any(|&(v, _)| class[v as usize] == VClass::Pad)
                && s.iter().all(|&(v, _)| matches!(class[v as usize], VClass::Pad | VClass::Tip | VClass::Fixed | VClass::Free))
            {
                return VClass::Pad;
            }
            // Anything touching the tip rings that would be re-projected is re-projected outward
            // from the muzzle axis instead.
            let tip = s.iter().any(|&(v, _)| class[v as usize] == VClass::Tip);
            if tip
                && s.iter().all(|&(v, _)| matches!(class[v as usize], VClass::Tip | VClass::Free | VClass::Fixed))
                && s.iter().any(|&(v, _)| class[v as usize] != VClass::Fixed)
            {
                return VClass::Tip;
            }
            let first = s.first().map(|&(v, _)| class[v as usize]).unwrap_or(VClass::Free);
            let eye_side = |c: VClass| match c {
                VClass::Rim(s) | VClass::Sack(s) => Some(s),
                _ => None,
            };
            if s.iter().all(|&(v, _)| class[v as usize] == first) {
                first
            } else if let Some(side) = eye_side(first).filter(|&sd| s.iter().all(|&(v, _)| eye_side(class[v as usize]) == Some(sd))) {
                // Between the rim and the sack: the lining behind the lid stays clear of the eyeball.
                VClass::Sack(side)
            } else if s.iter().all(|&(v, _)| class[v as usize] != VClass::Free) {
                VClass::Fixed
            } else {
                VClass::Free
            }
        })
        .collect()
}

/// Mirror partner of every vertex of a subdivision level, from its stencil and the mirror of
/// the level above: the partner's stencil is this one with every vertex mirrored. A vertex
/// whose stencil is not unique is its own partner.
fn level_mirror(stencils: &[Stencil], prev: &[u32]) -> Vec<u32> {
    // Weights are compared rounded: mirrored stencils sum the same terms in another order.
    let key = |s: &Stencil, map: &dyn Fn(u32) -> u32| -> Vec<(u32, i64)> {
        let mut k: Vec<(u32, i64)> = s.iter().map(|&(v, w)| (map(v), (w as f64 * 1.0e6).round() as i64)).collect();
        k.sort_unstable();
        k
    };
    let mut index: BTreeMap<Vec<(u32, i64)>, u32> = BTreeMap::new();
    let mut ambiguous: BTreeSet<Vec<(u32, i64)>> = BTreeSet::new();
    for (i, s) in stencils.iter().enumerate() {
        let k = key(s, &|v| v);
        if index.insert(k.clone(), i as u32).is_some() {
            ambiguous.insert(k);
        }
    }
    stencils
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let k = key(s, &|v| prev.get(v as usize).copied().unwrap_or(v));
            if ambiguous.contains(&k) {
                i as u32
            } else {
                index.get(&k).copied().unwrap_or(i as u32)
            }
        })
        .collect()
}

/// Which vertex of each mirror pair is placed (the one on the left, +X of the head); the other
/// is its exact mirror image. Midline vertices are their own partners.
fn primaries(cage: &Cage, p: &[Vec3], mirror: &[u32], class: &[VClass]) -> Vec<bool> {
    (0..p.len())
        .map(|i| {
            let j = mirror[i] as usize;
            // Body vertices are never placed by the head's rules, nor overwritten by a mirror.
            if class[i] == VClass::Body || class.get(j) == Some(&VClass::Body) {
                return false;
            }
            if j == i {
                return true;
            }
            let (xi, xj) = (cage.frame.to_head(p[i]).x, cage.frame.to_head(p[j]).x);
            xi > xj || (xi == xj && i < j)
        })
        .collect()
}

/// Copy each placed vertex's mirror image onto its partner; midline vertices land on x = 0.
fn mirror_positions(cage: &Cage, p: &mut [Vec3], mirror: &[u32], primary: &[bool]) {
    let f = cage.frame;
    if cage.id != cage::CAGE_ID {
        // Face cages reflect in model space, so mirroring twice changes nothing: how often a
        // level is mirrored (the untangle passes depend on folds anywhere on the head) never
        // reaches unrelated vertices.
        for i in 0..p.len() {
            if !primary[i] {
                continue;
            }
            let j = mirror[i] as usize;
            let d = (p[i] - f.o).dot(f.x);
            if j == i {
                if d != 0.0 && d.abs() < 1.0e-3 * cage.eyes[0].1 {
                    p[i] -= f.x * d;
                }
            } else {
                p[j] = p[i] - f.x * (2.0 * d);
            }
        }
        return;
    }
    for i in 0..p.len() {
        if !primary[i] {
            continue;
        }
        let j = mirror[i] as usize;
        let mut hp = f.to_head(p[i]);
        if j == i {
            // A vertex without a partner off the midline (an ambiguous stencil) stays put.
            if hp.x.abs() < 1.0e-3 * cage.eyes[0].1 {
                hp.x = 0.0;
                p[i] = f.to_world(hp);
            }
        } else {
            hp.x = -hp.x;
            p[j] = f.to_world(hp);
        }
    }
}

/// True when a quad folds over itself: for one of its two diagonal splits the two triangles
/// face opposite ways (a bow-tie, or a dart whose reflex corner crossed a diagonal).
fn quad_folds(p: &[Vec3], f: &[u32]) -> bool {
    if f.len() != 4 {
        return false;
    }
    let q = |k: usize| p[f[k] as usize];
    let split = |a: usize, b: usize, c: usize, d: usize| {
        let n1 = (q(b) - q(a)).cross(q(c) - q(a));
        let n2 = (q(c) - q(a)).cross(q(d) - q(a));
        n1.dot(n2) < 0.0
    };
    split(0, 1, 2, 3) || split(1, 2, 3, 0)
}

/// Untangle folded quads: every vertex of a folded quad (lid rims, the lining behind the eye and
/// the neck ring excepted) moves to the average of its neighbours, free vertices are projected
/// back onto the head, and the pass repeats while folds remain. Only primary vertices move; the
/// caller mirrors them.
fn untangle(cage: &Cage, proj: &MeshField, own: &mut [f32], p: &mut [Vec3], faces: &[Vec<u32>], class: &[VClass], primary: &[bool], mirror: &[u32]) {
    let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); p.len()];
    for f in faces {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            nbrs[a as usize].push(b);
            nbrs[b as usize].push(a);
        }
    }
    for n in nbrs.iter_mut() {
        n.sort_unstable();
        n.dedup();
    }
    // A face cage averages from the positions the pass started with, so a vertex's result never
    // depends on how far a chain of folds reaches across the head.
    let start: Vec<Vec3> = p.to_vec();
    let face = cage.id != cage::CAGE_ID;
    for _ in 0..6 {
        let mut flagged = vec![false; p.len()];
        let mut any = false;
        for f in faces.iter().filter(|f| quad_folds(p, f)) {
            for &v in f {
                // Fold on the right half: fix its mirror on the left (a face cage only trusts a
                // partner that really is the mirror image).
                let v = if primary[v as usize] { v } else { mirror[v as usize] };
                if cage.id != cage::CAGE_ID && !primary[v as usize] {
                    continue;
                }
                flagged[v as usize] = true;
                any = true;
            }
        }
        if !any {
            return;
        }
        let before: Vec<Vec3> = p.to_vec();
        for v in 0..p.len() {
            if !flagged[v] || !primary[v] || nbrs[v].is_empty() {
                continue;
            }
            if matches!(class[v], VClass::Rim(_) | VClass::Sack(_) | VClass::Neck | VClass::Body) {
                continue;
            }
            let from = if face { &start } else { &before };
            let c = nbrs[v].iter().fold(Vec3::ZERO, |acc, &u| acc + from[u as usize]) / nbrs[v].len() as f32;
            p[v] = match class[v] {
                VClass::Free | VClass::Surface => project(proj, c, 2, own),
                _ => c,
            };
            clear_eyes(&cage.eyes, &mut p[v]);
        }
        if cage.id == cage::CAGE_ID {
            mirror_positions(cage, p, mirror, primary);
        } else {
            // Face cages mirror only what this pass moved, so how many passes the head needs
            // (folds anywhere) never touches vertices outside the folds.
            let moved: Vec<bool> = (0..p.len()).map(|v| p[v] != before[v]).collect();
            let only: Vec<bool> = (0..p.len()).map(|v| primary[v] && moved[v]).collect();
            mirror_positions(cage, p, mirror, &only);
        }
    }
}

/// Close the mouth by construction: every final vertex on the upper lip edge is placed at its
/// partner on the lower lip edge (the vertex with the same stencil, upper-lip cage vertices
/// replaced by their lower partners) plus the cage's own small offset between the two edges
/// pushed through the stencil. Whatever moved the lower edge, the upper edge follows.
fn close_lips(cage: &Cage, stencils: &[Stencil], p: &mut [Vec3]) {
    let partner: BTreeMap<u32, u32> = cage.lip_pairs.iter().copied().collect();
    let corners: BTreeSet<u32> = ["mouth_corner.left", "mouth_corner.right"]
        .iter()
        .filter_map(|g| cage.groups.get(*g))
        .flat_map(|g| g.iter().filter(|x| x.1 >= 1.0).map(|x| x.0))
        .collect();
    let key = |s: &Stencil, map: &dyn Fn(u32) -> u32| -> Vec<(u32, i64)> {
        let mut k: Vec<(u32, i64)> = s.iter().map(|&(v, w)| (map(v), (w as f64 * 1.0e6).round() as i64)).collect();
        k.sort_unstable();
        k
    };
    let index: BTreeMap<Vec<(u32, i64)>, u32> = stencils.iter().enumerate().map(|(i, s)| (key(s, &|v| v), i as u32)).collect();
    let n = p.len().min(stencils.len());
    for k in 0..n {
        let s = &stencils[k];
        let on_edge = s.iter().all(|(v, _)| partner.contains_key(v) || corners.contains(v)) && s.iter().any(|(v, _)| partner.contains_key(v));
        if !on_edge {
            continue;
        }
        let lower = key(s, &|v| partner.get(&v).copied().unwrap_or(v));
        let Some(&j) = index.get(&lower) else { continue };
        let offset = s.iter().fold(Vec3::ZERO, |acc, &(v, w)| match partner.get(&v) {
            Some(&l) => acc + (cage.positions[v as usize] - cage.positions[l as usize]) * w,
            None => acc,
        });
        p[k] = p[j as usize] + offset;
    }
}

/// Place subdivided vertices by class; free vertices take `steps` Newton steps onto the head.
/// Only the `primary` vertices are placed; the caller mirrors them onto their partners.
fn place(cage: &Cage, proj: &MeshField, own: &mut [f32], p: &mut [Vec3], class: &[VClass], steps: usize, primary: &[bool]) {
    let seam = cage.seam;
    for ((v, c), &on) in p.iter_mut().zip(class.iter()).zip(primary.iter()) {
        if !on {
            continue;
        }
        match *c {
            VClass::Body => continue,
            VClass::Fixed | VClass::Pad => {}
            VClass::Free => {
                *v = project(proj, *v, steps, own);
                for &(ce, r) in &cage.eyes {
                    let d = *v - ce;
                    if d.length() < 1.15 * r {
                        *v = ce + d.try_normalize().unwrap_or(Vec3::Y) * (1.15 * r);
                    }
                }
            }
            VClass::Rim(s) => {
                let (ce, r) = cage.eyes[s as usize];
                // (A face cage's rim sits on its socket, clear of the eyeball's own surface.)
                let k = if cage.id == cage::CAGE_ID { 1.01 } else { crate::face_cage::RIM_RADIUS };
                *v = ce + (*v - ce).try_normalize().unwrap_or(Vec3::Y) * (k * r);
            }
            VClass::Sack(s) => {
                let (ce, r) = cage.eyes[s as usize];
                // A face cage keeps the lining just off the eyeball, inside the lid's outer
                // surface, so the lid margin never folds through itself.
                let k = if cage.id == cage::CAGE_ID { 1.04 } else { 1.012 };
                let d = *v - ce;
                if d.length() < k * r {
                    *v = ce + d.try_normalize().unwrap_or(Vec3::Y) * (k * r);
                }
            }
            VClass::Surface => {
                *v = project(proj, *v, 8, own);
            }
            VClass::Tip => {
                let (a, b) = cage.tip_axis;
                let ab = b - a;
                let t = if ab.length_squared() > 0.0 { ((*v - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                let c = a + ab * t;
                let d = *v - c;
                if let Some(dir) = d.try_normalize() {
                    if let Some(r) = cage::ray_outermost(proj, own, c, dir, 3.0 * d.length()) {
                        *v = c + dir * r;
                    }
                }
            }
            VClass::Neck => {
                let d = *v - seam.origin;
                let d = d - seam.normal * d.dot(seam.normal);
                if let Some(dir) = d.try_normalize() {
                    if let Some(t) = cage::ray_outermost(proj, own, seam.origin, dir, seam.reach) {
                        *v = seam.origin + dir * t;
                    } else {
                        *v = seam.origin + d;
                    }
                }
                continue;
            }
        }
        // Whatever the class, nothing ends inside an eyeball: subdivision averages vertices of
        // the lid fold and the socket, and those averages can cut a chord through the sphere.
        clear_eyes(&cage.eyes, v);
    }
}

/// Head vertices next to the designed body keep part of their subdivided (designed) position:
/// the more of a vertex's stencil is body, the less it follows the head field, so the head runs
/// smoothly into the neck instead of stepping at the join.
fn blend_near_body(p: &mut [Vec3], raw: &[Vec3], prev: &[VClass], stencils: &[Stencil], class: &[VClass]) {
    for (k, s) in stencils.iter().enumerate() {
        if class[k] == VClass::Body {
            continue;
        }
        let share: f32 = s.iter().filter(|&&(v, _)| prev[v as usize] == VClass::Body).map(|&(_, w)| w).sum();
        if share > 0.0 {
            let x = (share / 0.5).clamp(0.0, 1.0);
            p[k] = p[k].lerp(raw[k], x * x * (3.0 - 2.0 * x));
        }
    }
}

/// Smallest distance from an eye centre, relative to its radius, that any head vertex keeps.
pub(crate) const EYE_CLEARANCE: f32 = 1.01;

/// Push `v` out to [`EYE_CLEARANCE`] radii from every eye centre it is closer to.
pub(crate) fn clear_eyes(eyes: &[(Vec3, f32); 2], v: &mut Vec3) {
    for &(ce, r) in eyes {
        let d = *v - ce;
        if d.length() < EYE_CLEARANCE * r {
            *v = ce + d.try_normalize().unwrap_or(Vec3::Y) * (EYE_CLEARANCE * r);
        }
    }
}

pub(crate) fn subdivide_cage(cage: &Cage, proj: &MeshField) -> Subdivided {
    let mesh0 = PolyMesh { vertex_count: cage.positions.len(), faces: cage.faces.clone(), creases: cage.creases.clone() };
    subdivide_with(cage, mesh0, &cage.positions, &cage.class, &cage.mirror, proj)
}

/// The head cage joined to the designed body cage (`body.v1`), subdivided together: head
/// vertices follow the head's placement rules, body vertices (class `Body`) keep their
/// subdivided positions. The head cage's vertices come first in `positions`.
pub(crate) fn subdivide_joined(
    cage: &Cage,
    positions: &[Vec3],
    faces: &[Vec<u32>],
    creases: &BTreeMap<(u32, u32), f32>,
    class: &[VClass],
    mirror: &[u32],
    proj: &MeshField,
) -> Subdivided {
    let mesh0 = PolyMesh { vertex_count: positions.len(), faces: faces.to_vec(), creases: creases.clone() };
    subdivide_with(cage, mesh0, positions, class, mirror, proj)
}

/// The sculpt stack's operators of `level` on a subdivided level (face cages only), then the
/// mirror (unless a one-sided operator has acted by this level) and the eyeball clearance.
fn sculpt_level(cage: &Cage, level: u8, p: &mut [Vec3], faces: &[Vec<u32>], stencils: &[Stencil], class: &[VClass], mirror: &[u32], primary: &[bool]) {
    let Some(run) = cage.sculpt.as_ref() else { return };
    pin_corners(cage, p);
    let movable: Vec<bool> = class.iter().map(|c| !matches!(c, VClass::Body | VClass::Neck | VClass::Rim(_) | VClass::Sack(_))).collect();
    let mesh = crate::sculpt::LevelMesh { faces, stencils: Some(stencils), movable: &movable };
    let before: Vec<Vec3> = p.to_vec();
    let _ = crate::sculpt::apply_level(run, level, p, &mesh);
    pocket_follows_lips(cage, stencils, &before, p);
    if run.one_sided_from().is_none_or(|l| l > level) {
        mirror_positions(cage, p, mirror, primary);
    }
    for (v, c) in p.iter_mut().zip(class.iter()) {
        if !matches!(c, VClass::Body | VClass::Rim(_) | VClass::Sack(_)) {
            clear_eyes(&cage.eyes, v);
        }
    }
}

/// Face cages: the mouth's interior (the pocket behind the closed lips) moves with the lip edge
/// it hangs from, whatever a level's operators did to it. An operator's push along the normal
/// there points across the slit, and a groove that sinks the lip edge would otherwise drive the
/// edge into the pocket rows right behind it: either way the lips folded through each other.
/// Each final vertex keeps its own displacement for the part of its stencil that is not pocket,
/// and takes its lip edge's displacement (upper row: the upper edge, lower row: the lower edge,
/// middle row: both) for the part that is.
fn pocket_follows_lips(cage: &Cage, stencils: &[Stencil], before: &[Vec3], p: &mut [Vec3]) {
    if cage.id == cage::CAGE_ID || cage.lip_pairs.len() != 5 {
        return;
    }
    // Cage pocket vertex -> the cage lip edge vertices it follows.
    let mut edge: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    for (i, k) in cage.keys.iter().enumerate() {
        if let cage::Key::Pocket(row, m) = *k {
            let Some(&(up, lo)) = usize::try_from(i32::from(m) + 2).ok().and_then(|j| cage.lip_pairs.get(j)) else { continue };
            edge.insert(
                i as u32,
                match row {
                    0 => (up, up),
                    2 => (lo, lo),
                    _ => (up, lo),
                },
            );
        }
    }
    if edge.is_empty() {
        return;
    }
    // A cage vertex's own final vertex has the same index (vertex points come first).
    let moved = |v: u32| -> Vec3 { p.get(v as usize).zip(before.get(v as usize)).map_or(Vec3::ZERO, |(a, b)| *a - *b) };
    let mut out: Vec<(usize, Vec3)> = Vec::new();
    for (k, s) in stencils.iter().enumerate().take(p.len()) {
        let wp: f32 = s.iter().filter(|(v, _)| edge.contains_key(v)).map(|(_, w)| *w).sum();
        if wp <= 0.0 {
            continue;
        }
        let follow = s.iter().filter_map(|(v, w)| edge.get(v).map(|&(a, b)| (moved(a) + moved(b)) * (0.5 * *w))).fold(Vec3::ZERO, |acc, d| acc + d);
        let own = p[k] - before[k];
        out.push((k, before[k] + own * (1.0 - wp).max(0.0) + follow));
    }
    for (k, q) in out {
        p[k] = q;
    }
}

/// Face cages: the mouth corners stay where the cage (and the anatomy's corner landmark) put
/// them; subdivision and untangling would pull them in towards the pocket behind them.
fn pin_corners(cage: &Cage, p: &mut [Vec3]) {
    if cage.sculpt.is_none() {
        return;
    }
    for side in ["left", "right"] {
        if let Some(&(v, _)) = cage.groups.get(&format!("mouth_corner.{side}")).and_then(|g| g.iter().find(|x| x.1 >= 1.0)) {
            if let Some(q) = p.get_mut(v as usize) {
                *q = cage.positions[v as usize];
            }
        }
    }
}

fn subdivide_with(cage: &Cage, mesh0: PolyMesh, positions: &[Vec3], class: &[VClass], mirror: &[u32], proj: &MeshField) -> Subdivided {
    let mut own = vec![0.0f32; proj.node_count()];
    let l1 = subdiv::subdivide(&mesh0);
    let c1 = propagate(class, &l1.stencils);
    let mut p1: Vec<Vec3> = subdiv::apply(&l1.stencils, &cage::as_dvec(positions)).iter().map(|v| v.as_vec3()).collect();
    // The left half is placed and mirrored, so the head is symmetric by construction.
    let m1 = level_mirror(&l1.stencils, mirror);
    let pr1 = primaries(cage, &p1, &m1, &c1);
    let raw1 = p1.clone();
    place(cage, proj, &mut own, &mut p1, &c1, 3, &pr1);
    mirror_positions(cage, &mut p1, &m1, &pr1);
    blend_near_body(&mut p1, &raw1, class, &l1.stencils, &c1);
    sculpt_level(cage, 1, &mut p1, &l1.mesh.faces, &l1.stencils, &c1, &m1, &pr1);
    untangle(cage, proj, &mut own, &mut p1, &l1.mesh.faces, &c1, &pr1, &m1);
    pin_corners(cage, &mut p1);
    let l2 = subdiv::subdivide(&l1.mesh);
    let c2 = propagate(&c1, &l2.stencils);
    let mut p2: Vec<Vec3> = subdiv::apply(&l2.stencils, &cage::as_dvec(&p1)).iter().map(|v| v.as_vec3()).collect();
    // Level 2 starts from re-projected level-1 positions, so one step lands it on the head.
    let m2 = level_mirror(&l2.stencils, &m1);
    let pr2 = primaries(cage, &p2, &m2, &c2);
    let raw2 = p2.clone();
    place(cage, proj, &mut own, &mut p2, &c2, 1, &pr2);
    mirror_positions(cage, &mut p2, &m2, &pr2);
    blend_near_body(&mut p2, &raw2, &c1, &l2.stencils, &c2);
    let stencils = subdiv::compose(&l2.stencils, &l1.stencils);
    sculpt_level(cage, 2, &mut p2, &l2.mesh.faces, &stencils, &c2, &m2, &pr2);
    untangle(cage, proj, &mut own, &mut p2, &l2.mesh.faces, &c2, &pr2, &m2);
    pin_corners(cage, &mut p2);
    close_lips(cage, &stencils, &mut p2);
    // The open mouth: the closed mesh turned to the rest gape (no rig: unchanged).
    let jaw = crate::mouth::pose_head(cage, &stencils, &l2.mesh.faces, &mut p2);
    Subdivided { positions: p2, faces: l2.mesh.faces, stencils, jaw }
}

/// Directed boundary edges of a polygon soup as one ordered cycle (each vertex followed by the
/// next one in the direction the faces traverse it). Fails unless the boundary is one simple loop.
fn boundary_cycle(faces: &[Vec<u32>]) -> Result<Vec<u32>> {
    let mut directed: BTreeSet<(u32, u32)> = BTreeSet::new();
    for f in faces {
        for i in 0..f.len() {
            directed.insert((f[i], f[(i + 1) % f.len()]));
        }
    }
    let mut next: BTreeMap<u32, u32> = BTreeMap::new();
    for &(a, b) in &directed {
        if !directed.contains(&(b, a)) && next.insert(a, b).is_some() {
            return Err(fail("the boundary touches itself"));
        }
    }
    let Some((&start, _)) = next.iter().next() else { return Err(fail("there is no boundary to stitch")) };
    let mut cycle = vec![start];
    let mut cur = next[&start];
    while cur != start {
        if cycle.len() > next.len() {
            return Err(fail("the boundary does not close"));
        }
        cycle.push(cur);
        cur = *next.get(&cur).ok_or_else(|| fail("the boundary is open"))?;
    }
    if cycle.len() != next.len() {
        return Err(fail("the boundary has more than one loop"));
    }
    Ok(cycle)
}

fn wrap(a: f32) -> f32 {
    let tau = 2.0 * std::f32::consts::PI;
    let mut a = a % tau;
    if a > std::f32::consts::PI {
        a -= tau;
    } else if a < -std::f32::consts::PI {
        a += tau;
    }
    a
}

/// Order a cycle by increasing angle about the seam axis, starting at its smallest angle.
/// Returns the reordered vertices, their unwrapped angles and whether the cycle was reversed.
fn by_angle(cycle: &[u32], angle: &dyn Fn(u32) -> f32) -> Result<(Vec<u32>, Vec<f32>, bool)> {
    let n = cycle.len();
    let total: f32 = (0..n).map(|k| wrap(angle(cycle[(k + 1) % n]) - angle(cycle[k]))).sum();
    if total.abs() < std::f32::consts::PI {
        return Err(fail("a seam loop does not go around the neck"));
    }
    let mut c: Vec<u32> = cycle.to_vec();
    let reversed = total < 0.0;
    if reversed {
        c.reverse();
    }
    let start = (0..n).min_by(|&a, &b| angle(c[a]).total_cmp(&angle(c[b])).then(a.cmp(&b))).unwrap_or(0);
    c.rotate_left(start);
    let mut ang = vec![angle(c[0])];
    for k in 1..n {
        let prev = ang[k - 1];
        ang.push(prev + wrap(angle(c[k]) - angle(c[k - 1])));
    }
    Ok((c, ang, reversed))
}

/// Triangle strip between two loops ordered by increasing angle (combined vertex ids).
fn zipper(a: &[u32], aa: &[f32], b: &[u32], ba: &[f32]) -> Vec<[u32; 3]> {
    let (k, l) = (a.len(), b.len());
    let tau = 2.0 * std::f32::consts::PI;
    let alpha = |i: usize| if i < k { aa[i] } else { aa[0] + tau };
    let beta = |j: usize| if j < l { ba[j] } else { ba[0] + tau };
    let (mut i, mut j) = (0usize, 0usize);
    let mut out = Vec::with_capacity(k + l);
    while i < k || j < l {
        let adv_a = if i == k {
            false
        } else if j == l {
            true
        } else {
            alpha(i + 1) <= beta(j + 1)
        };
        if adv_a {
            out.push([a[i], a[(i + 1) % k], b[j % l]]);
            i += 1;
        } else {
            out.push([a[i % k], b[(j + 1) % l], b[j]]);
            j += 1;
        }
    }
    out
}

/// The body's grid samples, kept so that a fallback to the all-implicit surface only samples
/// again where the head makes the two fields differ.
pub(crate) struct SampleCache {
    pub samples: extract::Samples,
    pub differ: Vec<(Vec3, Vec3)>,
}

/// The body surface with an open neck.
pub(crate) struct Body {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// Triangles `0..main_tris` form the body; the rest are attachment and stray components.
    pub main_tris: usize,
    /// `(node, triangle range)` of each attachment component, in triangle order.
    pub attachments: Vec<(usize, std::ops::Range<usize>)>,
    /// Components that are neither the body nor an attachment.
    pub strays: usize,
    pub boundary: Vec<u32>,
    pub dims: [u32; 3],
    pub filled_pockets: u32,
    pub extracted: u32,
    pub clean: CleanStats,
}

fn components(n: usize, tris: &[[u32; 3]]) -> Vec<u32> {
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(p: &mut [u32], mut x: u32) -> u32 {
        while p[x as usize] != x {
            let g = p[p[x as usize] as usize];
            p[x as usize] = g;
            x = g;
        }
        x
    }
    for t in tris {
        let mut r0 = find(&mut parent, t[0]);
        for &v in &t[1..] {
            let r = find(&mut parent, v);
            if r != r0 {
                let (lo, hi) = (r.min(r0), r.max(r0));
                parent[hi as usize] = lo;
                r0 = lo;
            }
        }
    }
    tris.iter().map(|t| find(&mut parent, t[0])).collect()
}

/// Boxes outside of which the body's field and the full field (`full`) agree: every node the
/// body leaves out and both ends of any bridge between the two sets, each grown by the culling
/// distance.
fn differ_boxes(graph: &AnatomyGraph, m: &Masks, full: &MeshField) -> Vec<(Vec3, Vec3)> {
    let grow = Vec3::splat(full.cutoff() + 2.0 * full.cell_size());
    let mut pick = vec![false; graph.nodes.len()];
    for (i, node) in graph.nodes.iter().enumerate() {
        if !m.body[i] {
            pick[i] = true;
        }
        for b in &node.blobs {
            let Some(j) = b.bind2.as_ref().and_then(|bd| graph.node_index(&bd.node)) else { continue };
            if m.body[i] != m.body[j] {
                pick[i] = true;
                pick[j] = true;
            }
        }
    }
    (0..graph.nodes.len()).filter(|&i| pick[i]).filter_map(|i| full.node_bounds(i)).map(|(lo, hi)| (lo - grow, hi + grow)).collect()
}

/// Directed edges of `tris` whose reverse no triangle has, sorted.
fn open_edges<'a>(tris: impl Iterator<Item = &'a [u32; 3]>) -> Vec<(u32, u32)> {
    let mut directed: Vec<(u32, u32)> = Vec::new();
    for t in tris {
        for e in 0..3 {
            directed.push((t[e], t[(e + 1) % 3]));
        }
    }
    directed.sort_unstable();
    directed.dedup();
    directed.iter().copied().filter(|&(a, b)| directed.binary_search(&(b, a)).is_err()).collect()
}

/// Every boundary loop of a triangle soup whose boundary vertices each have one outgoing
/// boundary edge, in order of their smallest vertex.
fn boundary_loops(tris: &[[u32; 3]]) -> Result<Vec<Vec<u32>>> {
    let mut next: BTreeMap<u32, u32> = BTreeMap::new();
    for (a, b) in open_edges(tris.iter()) {
        if next.insert(a, b).is_some() {
            return Err(fail("the boundary touches itself"));
        }
    }
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut loops = Vec::new();
    for &start in next.keys() {
        if seen.contains(&start) {
            continue;
        }
        let mut cycle = vec![start];
        seen.insert(start);
        let mut cur = next[&start];
        while cur != start {
            if !seen.insert(cur) {
                return Err(fail("the boundary does not close"));
            }
            cycle.push(cur);
            cur = *next.get(&cur).ok_or_else(|| fail("the boundary is open"))?;
        }
        loops.push(cycle);
    }
    Ok(loops)
}

/// Largest radius of the neck's own surface in the cut plane through `origin` (normal `n`),
/// over 16 directions, searched out to `reach`; `None` when the plane misses the neck.
fn neck_radius(field: &MeshField, neck: usize, origin: Vec3, n: Vec3, reach: f32) -> Option<f32> {
    const STEPS: usize = 64;
    let e1 = any_perpendicular(n);
    let e2 = n.cross(e1);
    let inside = |p: Vec3| field.node_distance(neck, p.to_array()) < 0.0;
    let mut best: Option<f32> = None;
    for j in 0..16 {
        let a = 2.0 * std::f32::consts::PI * j as f32 / 16.0;
        let d = e1 * a.cos() + e2 * a.sin();
        let dt = reach / STEPS as f32;
        // Outermost crossing, searched from the far end.
        let Some(k) = (0..=STEPS).rev().find(|&k| inside(origin + d * (k as f32 * dt))) else { continue };
        let (mut lo, mut hi) = (k as f32 * dt, ((k + 1) as f32 * dt).min(reach));
        for _ in 0..20 {
            let mid = 0.5 * (lo + hi);
            if inside(origin + d * mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let r = 0.5 * (lo + hi);
        best = Some(best.map_or(r, |b: f32| b.max(r)));
    }
    best
}

/// Signed number of turns a loop makes about the axis through `origin` along `n`.
fn turns(pos: &[Vec3], l: &[u32], origin: Vec3, n: Vec3) -> f32 {
    let e1 = any_perpendicular(n);
    let e2 = n.cross(e1);
    let ang = |v: u32| {
        let d = pos[v as usize] - origin;
        d.dot(e2).atan2(d.dot(e1))
    };
    let total: f32 = (0..l.len()).map(|k| wrap(ang(l[(k + 1) % l.len()]) - ang(l[k]))).sum();
    total / (2.0 * std::f32::consts::PI)
}

/// The body surface (everything but the head group, eyes and lids) with the neck opened.
///
/// The surface is extracted whole; the neck beyond the cut plane is removed by a flood fill
/// over the mesh from the vertex nearest the head end of the neck, through vertices beyond the
/// plane and within 1.6 neck radii of the neck axis. Whatever else crosses the plane (the chest
/// under a low head, a mane) is only reached through that cylinder, so the removed set's
/// boundary is one loop around the axis; any other small hole is closed with a fan.
fn body(
    graph: &AnatomyGraph,
    m: &Masks,
    attr: &MeshField,
    seam: &Seam,
    neck: usize,
    full: &MeshField,
    frame: extract::GridFrame,
    cache: &mut Option<SampleCache>,
) -> Result<Body> {
    let h = attr.cell_size();
    let n = seam.normal;
    let origin = seam.origin - n * (1.5 * h);
    let samples = extract::sample(attr, frame, None);
    let ex = extract::polygonize(&samples);
    *cache = Some(SampleCache { samples, differ: differ_boxes(graph, m, full) });
    let extracted = ex.triangles.len() as u32;
    let mut pos = ex.positions;
    let mut tris = ex.triangles;
    let cs = cleanup::clean(attr, &mut pos, &mut tris)?;
    if tris.is_empty() {
        return Err(fail("the body produced no surface"));
    }
    // The body is the component with the largest area.
    let comp = components(pos.len(), &tris);
    let mut area: BTreeMap<u32, f32> = BTreeMap::new();
    for (t, c) in tris.iter().zip(comp.iter()) {
        let a = (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]).length();
        *area.entry(*c).or_insert(0.0) += a;
    }
    let main = area.iter().fold((0u32, -1.0f32), |b, (c, a)| if *a > b.1 { (*c, *a) } else { b }).0;

    // The cut: beyond the plane and within the neck cylinder, connected to the neck's head end.
    let r_neck = graph.nodes[neck].segments.iter().flat_map(|s| [s.radii_start, s.radii_end]).flat_map(|r| r.into_iter()).fold(0.0f32, f32::max);
    let r_cut = neck_radius(attr, neck, origin, n, seam.reach).unwrap_or(r_neck);
    let big_r = 1.6 * r_cut;
    let along = |v: Vec3| (v - origin).dot(n);
    let radial = |v: Vec3| {
        let d = v - origin;
        (d - n * d.dot(n)).length()
    };
    let beyond = |v: Vec3| along(v) > 0.0 && radial(v) < big_r;
    let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); pos.len()];
    let mut in_main = vec![false; pos.len()];
    for (t, c) in tris.iter().zip(comp.iter()) {
        if *c != main {
            continue;
        }
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            nbrs[a as usize].push(b);
            in_main[a as usize] = true;
        }
    }
    let tip = graph.nodes[neck].segments.last().map(|s| Vec3::from_array(s.end)).unwrap_or(seam.origin);
    let seed = (0..pos.len())
        .filter(|&v| in_main[v] && beyond(pos[v]))
        .min_by(|&a, &b| (pos[a] - tip).length_squared().total_cmp(&(pos[b] - tip).length_squared()).then(a.cmp(&b)))
        .ok_or_else(|| fail("no surface lies beyond the neck cut"))?;
    let mut removed = vec![false; pos.len()];
    removed[seed] = true;
    let mut stack = vec![seed as u32];
    while let Some(v) = stack.pop() {
        for &u in &nbrs[v as usize] {
            if !removed[u as usize] && beyond(pos[u as usize]) {
                removed[u as usize] = true;
                stack.push(u);
            }
        }
    }
    let mut keep: Vec<bool> = tris.iter().zip(comp.iter()).map(|(t, c)| !(*c == main && t.iter().any(|&v| removed[v as usize]))).collect();
    // Where the opened boundary would pass through one vertex twice, open that vertex's fan too.
    for _ in 0..8 {
        let mut outgoing: BTreeMap<u32, u32> = BTreeMap::new();
        for (a, _) in open_edges(tris.iter().zip(keep.iter()).filter(|(_, k)| **k).map(|(t, _)| t)) {
            *outgoing.entry(a).or_insert(0) += 1;
        }
        let pinched: BTreeSet<u32> = outgoing.iter().filter(|(_, n)| **n > 1).map(|(v, _)| *v).collect();
        if pinched.is_empty() {
            break;
        }
        for ((t, c), k) in tris.iter().zip(comp.iter()).zip(keep.iter_mut()) {
            if *c == main && t.iter().any(|v| pinched.contains(v)) {
                *k = false;
            }
        }
    }
    let mut main_tris: Vec<[u32; 3]> = Vec::new();
    let mut groups: BTreeMap<u32, Vec<[u32; 3]>> = BTreeMap::new();
    for ((t, c), k) in tris.iter().zip(comp.iter()).zip(keep.iter()) {
        if !*k {
            continue;
        }
        if *c == main {
            main_tris.push(*t);
        } else {
            groups.entry(*c).or_default().push(*t);
        }
    }
    // Slivers the cut separated from the body are dropped with the neck end.
    let sub_comp = components(pos.len(), &main_tris);
    let mut sub_area: BTreeMap<u32, f32> = BTreeMap::new();
    for (t, c) in main_tris.iter().zip(sub_comp.iter()) {
        *sub_area.entry(*c).or_insert(0.0) += (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]).length();
    }
    let biggest = sub_area.iter().fold((0u32, -1.0f32), |b, (c, a)| if *a > b.1 { (*c, *a) } else { b }).0;
    let mut main_tris: Vec<[u32; 3]> = main_tris.iter().zip(sub_comp.iter()).filter(|(_, c)| **c == biggest).map(|(t, _)| *t).collect();
    // The neck opening is the longest loop that turns once about the neck axis.
    let loops = boundary_loops(&main_tris)?;
    let length = |l: &[u32]| (0..l.len()).map(|k| (pos[l[(k + 1) % l.len()] as usize] - pos[l[k] as usize]).length()).sum::<f32>();
    let neck_loop = (0..loops.len())
        .filter(|&i| turns(&pos, &loops[i], origin, n).abs() > 0.5)
        .max_by(|&a, &b| length(&loops[a]).total_cmp(&length(&loops[b])).then(b.cmp(&a)))
        .ok_or_else(|| fail("no boundary loop goes around the neck"))?;
    let fans: Vec<(usize, Vec3)> = loops
        .iter()
        .enumerate()
        .filter(|(li, _)| *li != neck_loop)
        .map(|(li, l)| (li, l.iter().fold(Vec3::ZERO, |acc, &v| acc + pos[v as usize]) / l.len().max(1) as f32))
        .collect();
    for (li, at) in fans {
        let l = &loops[li];
        let c = pos.len() as u32;
        pos.push(at);
        for k in 0..l.len() {
            let (a, b) = (l[k], l[(k + 1) % l.len()]);
            main_tris.push([b, a, c]);
        }
    }
    let boundary = loops[neck_loop].clone();
    // Attachments are the other components dominated by an attachment node.
    let mut out = main_tris;
    let main_len = out.len();
    let mut attachments = Vec::new();
    let mut strays = 0usize;
    let mut stray_tris = Vec::new();
    for (_, g) in groups {
        let mut votes: BTreeMap<usize, usize> = BTreeMap::new();
        let verts: BTreeSet<u32> = g.iter().flatten().copied().collect();
        for v in &verts {
            *votes.entry(attr.dominant(pos[*v as usize]).node).or_insert(0) += 1;
        }
        let node = votes.iter().fold((usize::MAX, 0usize), |b, (n, c)| if *c > b.1 { (*n, *c) } else { b }).0;
        if node != usize::MAX && m.attachment.get(node).copied().unwrap_or(false) && !attachments.iter().any(|(n, _)| *n == node) {
            let s = out.len();
            out.extend(g);
            attachments.push((node, s..out.len()));
        } else {
            strays += 1;
            stray_tris.extend(g);
        }
    }
    // Strays stay part of the surface block (validation reports them as before).
    let mut tris_final: Vec<[u32; 3]> = out[..main_len].to_vec();
    tris_final.extend(stray_tris);
    let shift = tris_final.len() - main_len;
    let attachments: Vec<(usize, std::ops::Range<usize>)> = attachments.into_iter().map(|(n, r)| (n, r.start + shift..r.end + shift)).collect();
    tris_final.extend(out[main_len..].iter().copied());
    Ok(Body {
        pos,
        tris: tris_final,
        main_tris: main_len,
        attachments,
        strays,
        boundary,
        dims: ex.dims,
        filled_pockets: ex.filled_pockets,
        extracted,
        clean: cs,
    })
}

/// The head part of the final mesh, as an extra UV chart.
pub(crate) struct HeadChart {
    pub node: usize,
    /// Level-2 head vertices (copies of body boundary vertices follow them in `uvs` and `tris`).
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// Metric chart coordinates of head vertices, then of the copies.
    pub uvs: Vec<[f64; 2]>,
    pub tris: Vec<[u32; 3]>,
    /// Body vertex of each copy.
    pub copies: Vec<u32>,
    pub regions: Vec<u16>,
    pub region_t: Vec<f32>,
    pub tissue: Vec<u8>,
    pub zones: Vec<&'static str>,
    pub flow: Vec<Vec3>,
    /// Groups on head vertex indices.
    pub groups: BTreeMap<String, Vec<(u32, f32)>>,
    /// Face blend shapes on head vertex indices.
    pub morphs: Vec<morph::HeadMorph>,
    /// Topology id of the head cage.
    pub topology: &'static str,
}

/// Material zone of a subdivided head vertex. The nose pad, the lips and the mouth are narrow
/// features: a vertex takes one of them only when that zone's cage vertices carry nearly all of
/// its stencil (the pad and anything on the pad outline, the lip line and the band right next
/// to it, the pocket behind the lips). Everything else takes the zone of its heaviest cage
/// vertex among the coat zones.
pub(crate) fn vertex_zone(zones: &[&'static str], stencil: &Stencil) -> &'static str {
    let sum = |name: &str| stencil.iter().filter(|&&(v, _)| zones[v as usize] == name).map(|&(_, w)| w).sum::<f32>();
    if sum("nose") >= 0.95 {
        return "nose";
    }
    if sum("mouth") >= 0.6 {
        return "mouth";
    }
    if sum("lips") >= 0.7 {
        return "lips";
    }
    let special = |z: &str| matches!(z, "nose" | "mouth" | "lips");
    stencil
        .iter()
        .filter(|&&(v, _)| !special(zones[v as usize]))
        .fold((None, f32::MIN), |b: (Option<&'static str>, f32), &(v, w)| if w > b.1 { (Some(zones[v as usize]), w) } else { b })
        .0
        .unwrap_or("muzzle")
}

/// Everything the assembly needs from a successful head-cage run.
pub(crate) struct HeadRun {
    pub body: Body,
    pub chart: HeadChart,
    /// The body's field: normals, regions and UV charts of body vertices.
    pub attr: MeshField,
}

/// Public view of a head cage, for packages that compute deltas on it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeadCage {
    /// Topology id (`head.v1`).
    pub id: String,
    pub frame: cage::HeadFrame,
    /// Cage vertex positions (model space).
    pub positions: Vec<[f32; 3]>,
    /// Faces (quads, and the triangles at the mouth corners), outward wound.
    pub faces: Vec<Vec<u32>>,
    /// Crease edges `(a, b, sharpness)` with `a < b`.
    pub creases: Vec<(u32, u32, f32)>,
    /// Mirror partner of each vertex.
    pub mirror: Vec<u32>,
    /// Fixed UV layout (identical for every individual).
    pub uvs: Vec<[f32; 2]>,
    /// Material zone of each vertex.
    pub zones: Vec<String>,
    /// Named weighted groups on cage vertices.
    pub groups: BTreeMap<String, Vec<(u32, f32)>>,
    /// What each cage vertex is (`Grid(ring, column) Free`, `Loop(side, loop, k) Rim(0)`, ...):
    /// where it sits in the layout and how it is placed after subdivision. For diagnostics.
    #[serde(default)]
    pub labels: Vec<String>,
}

/// A head cage and its subdivision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeadCageResult {
    pub cage: HeadCage,
    /// Level-2 (final) head vertex positions, after re-projection.
    pub positions: Vec<[f32; 3]>,
    /// Level-2 quads.
    pub faces: Vec<[u32; 4]>,
    /// Level-2 vertex `k` as a linear combination of cage vertices. A cage-space delta `d`
    /// moves final vertex `k` by `Σ w · d[v]`. In `MeshData`, level-2 vertex `k` is
    /// `groups["cage"][k].0`.
    pub stencils: Vec<Vec<(u32, f32)>>,
}

pub(crate) struct Prepared {
    pub inputs: HeadInputs,
    pub masks: Masks,
    pub proj: MeshField,
    pub cage: Cage,
    pub sub: Subdivided,
}

/// The head cage before subdivision, with the fields it was built against.
pub(crate) struct HeadBase {
    pub inputs: HeadInputs,
    pub masks: Masks,
    /// Head group and neck: the field head vertices are projected onto.
    pub proj: MeshField,
    pub cage: Cage,
}

/// Build the head cage (no subdivision, no body).
pub(crate) fn prepare_base(graph: &AnatomyGraph, quality: MeshQuality, inputs: HeadInputs) -> Result<HeadBase> {
    let masks = masks(graph, inputs.head);
    let hg = MeshField::masked(graph, quality, &masks.head_group);
    let mut pm = masks.head_group.clone();
    pm[inputs.neck] = true;
    let proj = MeshField::masked(graph, quality, &pm);
    let seam = find_seam(graph, &inputs, &hg)?;
    let cage = if let Some(build) = crate::face_cage::builder(graph) { build(graph, &inputs, &proj, seam)? } else { cage::build(graph, &inputs, &proj, seam)? };
    if cage.missed * 5 > cage.projected {
        return Err(fail(format!("{} of {} cage projections missed the head", cage.missed, cage.projected)));
    }
    Ok(HeadBase { inputs, masks, proj, cage })
}

/// Build the cage and its subdivision (no body).
pub(crate) fn prepare(graph: &AnatomyGraph, quality: MeshQuality, inputs: HeadInputs) -> Result<Prepared> {
    let HeadBase { inputs, masks, proj, cage } = prepare_base(graph, quality, inputs)?;
    let sub = subdivide_cage(&cage, &proj);
    Ok(Prepared { inputs, masks, proj, cage, sub })
}

pub(crate) fn public_result(p: &Prepared) -> HeadCageResult {
    let c = &p.cage;
    HeadCageResult {
        cage: HeadCage {
            id: c.id.to_string(),
            frame: c.frame.public(),
            positions: c.positions.iter().map(|v| v.to_array()).collect(),
            faces: c.faces.clone(),
            creases: c.creases.iter().map(|(&(a, b), &s)| (a, b, s)).collect(),
            mirror: c.mirror.clone(),
            uvs: c.uvs.clone(),
            zones: c.zones.iter().map(|z| z.to_string()).collect(),
            groups: c.groups.clone(),
            labels: c.keys.iter().zip(c.class.iter()).map(|(k, cl)| format!("{k:?} {cl:?}")).collect(),
        },
        positions: p.sub.positions.iter().map(|v| v.to_array()).collect(),
        faces: p.sub.faces.iter().map(|f| [f[0], f[1], f[2], f[3]]).collect(),
        stencils: p.sub.stencils.clone(),
    }
}

/// Run the whole head path: cage, body with an open neck, stitch, relaxation and the head chart.
pub(crate) fn run(
    graph: &AnatomyGraph,
    quality: MeshQuality,
    prep: Prepared,
    whole: &MeshField,
    frame: extract::GridFrame,
    cache: &mut Option<SampleCache>,
) -> Result<HeadRun> {
    let Prepared { inputs, masks, proj, cage, sub } = prep;
    let mut attr = MeshField::masked(graph, quality, &masks.body);
    // The full field's culling distance, so a fallback can reuse the body's samples.
    attr.set_cutoff(whole.cutoff());
    let full_mask: Vec<bool> = masks.body.iter().zip(masks.head_group.iter()).map(|(a, b)| *a || *b).collect();
    let full = &MeshField::masked(graph, quality, &full_mask);
    let mut body = body(graph, &masks, &attr, &cage.seam, inputs.neck, whole, frame, cache)?;
    let nb = body.pos.len() as u32;
    let nh = sub.positions.len();

    // Head triangles (quads split along the shorter diagonal).
    let mut head_tris: Vec<[u32; 3]> = Vec::with_capacity(sub.faces.len() * 2);
    for f in &sub.faces {
        let p = |k: usize| sub.positions[f[k] as usize];
        if (p(0) - p(2)).length_squared() <= (p(1) - p(3)).length_squared() {
            head_tris.push([f[0], f[1], f[2]]);
            head_tris.push([f[0], f[2], f[3]]);
        } else {
            head_tris.push([f[0], f[1], f[3]]);
            head_tris.push([f[1], f[2], f[3]]);
        }
    }
    let head_cycle = boundary_cycle(&sub.faces)?;

    // Stitch: one strip between the body's neck loop and the cage's neck ring.
    let seam = cage.seam;
    let u0 = cage.ring0_up;
    let xl = cage.frame.x;
    let mut all: Vec<Vec3> = body.pos.clone();
    all.extend(sub.positions.iter().copied());
    let angle = |v: u32| {
        let d = all[v as usize] - seam.origin;
        d.dot(xl).atan2(d.dot(u0))
    };
    let head_ring: Vec<u32> = head_cycle.iter().map(|v| v + nb).collect();
    let (a, aa, a_rev) = by_angle(&body.boundary, &angle)?;
    let (b, ba, b_rev) = by_angle(&head_ring, &angle)?;
    if a_rev == b_rev {
        return Err(fail("the body and the head disagree on orientation at the seam"));
    }
    let mut strip = zipper(&a, &aa, &b, &ba);
    if !a_rev {
        for t in strip.iter_mut() {
            t.swap(1, 2);
        }
    }

    // Relax a few rings on both sides of the seam: tangential smoothing, then projection onto
    // the full field.
    let mut combined: Vec<[u32; 3]> = body.tris[..body.main_tris].to_vec();
    combined.extend(head_tris.iter().map(|t| [t[0] + nb, t[1] + nb, t[2] + nb]));
    combined.extend(strip.iter().copied());
    let nv = all.len();
    // Vertex neighbours as sorted, deduplicated pairs in compressed rows.
    let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(combined.len() * 6);
    for t in &combined {
        for e in 0..3 {
            let (p, q) = (t[e], t[(e + 1) % 3]);
            pairs.push((p, q));
            pairs.push((q, p));
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    let mut off = vec![0usize; nv + 1];
    for &(p, _) in &pairs {
        off[p as usize + 1] += 1;
    }
    for i in 0..nv {
        off[i + 1] += off[i];
    }
    let adj: Vec<u32> = pairs.iter().map(|&(_, q)| q).collect();
    let nbrs = |v: usize| &adj[off[v]..off[v + 1]];
    let mut depth = vec![u32::MAX; nv];
    let mut frontier: Vec<u32> = a.iter().chain(b.iter()).copied().collect();
    for &v in &frontier {
        depth[v as usize] = 0;
    }
    for d in 1..=3u32 {
        let mut next = Vec::new();
        for &v in &frontier {
            for &u in nbrs(v as usize) {
                if depth[u as usize] == u32::MAX {
                    depth[u as usize] = d;
                    next.push(u);
                }
            }
        }
        frontier = next;
    }
    let relax: Vec<usize> = (0..nv).filter(|&v| depth[v] != u32::MAX).collect();
    let mut own = vec![0.0f32; full.node_count()];
    for _ in 0..3 {
        let mut normal = vec![Vec3::ZERO; nv];
        for t in &combined {
            let fn_ = (all[t[1] as usize] - all[t[0] as usize]).cross(all[t[2] as usize] - all[t[0] as usize]);
            for &v in t {
                normal[v as usize] += fn_;
            }
        }
        let mut next = all.clone();
        for &v in &relax {
            let nb_ = nbrs(v);
            if nb_.is_empty() {
                continue;
            }
            let c = nb_.iter().fold(Vec3::ZERO, |acc, &u| acc + all[u as usize]) / nb_.len() as f32;
            let lap = c - all[v];
            let n = normal[v].normalize_or_zero();
            next[v] = project(full, all[v] + (lap - n * n.dot(lap)) * 0.5, 2, &mut own);
        }
        all = next;
    }
    body.pos.copy_from_slice(&all[..nb as usize]);
    let head_pos: Vec<Vec3> = all[nb as usize..].to_vec();

    // Head chart: head vertices then copies of the body's seam loop.
    let copies: Vec<u32> = a.clone();
    let copy_index: BTreeMap<u32, u32> = copies.iter().enumerate().map(|(i, &v)| (v, (nh + i) as u32)).collect();
    let local = |v: u32| if v >= nb { v - nb } else { copy_index[&v] };
    let mut tris: Vec<[u32; 3]> = head_tris.clone();
    tris.extend(strip.iter().map(|t| [local(t[0]), local(t[1]), local(t[2])]));
    let extra: Vec<Vec3> = copies.iter().map(|&v| body.pos[v as usize]).collect();
    let normals = morph::head_normals(&head_pos, &extra, &tris, cage.frame.o);
    let morphs = morph::face_morphs(&cage, &sub.stencils, &head_pos, &normals, &extra, &tris, sub.jaw.as_ref());

    // Per-vertex attributes from the cage through the stencils.
    let st = &sub.stencils;
    let cage_uv: Vec<DVec3> = cage.uvs.iter().map(|u| DVec3::new(u[0] as f64, u[1] as f64, 0.0)).collect();
    let layout: Vec<DVec3> = subdiv::apply(st, &cage_uv);
    let flow_c: Vec<DVec3> = cage.flow.iter().map(|f| f.as_dvec3()).collect();
    let flow_s = subdiv::apply(st, &flow_c);
    let mut gw: BTreeMap<String, Vec<(u32, f32)>> = BTreeMap::new();
    for (name, list) in &cage.groups {
        let w: BTreeMap<u32, f32> = list.iter().copied().collect();
        let mut out = Vec::new();
        for (k, s) in st.iter().enumerate() {
            let v: f32 = s.iter().map(|&(c, ws)| ws * w.get(&c).copied().unwrap_or(0.0)).sum();
            if v > 1.0e-3 {
                out.push((k as u32, v.min(1.0)));
            }
        }
        if !out.is_empty() {
            gw.insert(name.clone(), out);
        }
    }
    // A mouth corner group peaks at exactly one vertex, the corner itself: subdivision keeps a
    // cage vertex's index for its vertex point, and averaging would otherwise let a pocket
    // vertex next to it carry as much weight.
    for side in ["left", "right"] {
        let name = format!("mouth_corner.{side}");
        let Some(corner) = cage.groups.get(&name).and_then(|g| g.iter().copied().find(|&(_, w)| w >= 1.0)).map(|(v, _)| v) else {
            continue;
        };
        if let Some(list) = gw.get_mut(&name) {
            for (v, w) in list.iter_mut() {
                *w = if *v == corner { 1.0 } else { w.min(0.95) };
            }
            if !list.iter().any(|&(v, _)| v == corner) {
                list.push((corner, 1.0));
                list.sort_by_key(|x| x.0);
            }
        }
    }
    gw.insert("cage".to_string(), (0..nh as u32).map(|k| (k, 1.0)).collect());
    // The head form's regions and junction bands (a face cage's head is built on the form).
    if cage.id == crate::face_cage::FACE_ID {
        for (name, list) in crate::face_cage::form_groups(graph, &head_pos) {
            gw.entry(name).or_insert(list);
        }
    }
    let jaw_w: BTreeMap<u32, f32> = gw.get("jaw").map(|l| l.iter().copied().collect()).unwrap_or_default();
    let mut regions = Vec::with_capacity(nh);
    let mut region_t = Vec::with_capacity(nh);
    let mut tissue = Vec::with_capacity(nh);
    let mut zones = Vec::with_capacity(nh);
    let mut flow = Vec::with_capacity(nh);
    for k in 0..nh {
        let node = match inputs.jaw {
            Some(j) if jaw_w.get(&(k as u32)).copied().unwrap_or(0.0) > 0.5 => j,
            _ => inputs.head,
        };
        regions.push(node as u16);
        region_t.push(proj.chain_t(node, head_pos[k]));
        let z = vertex_zone(&cage.zones, &st[k]);
        zones.push(z);
        tissue.push(if z == "nose" { Tissue::Pad.index() } else { Tissue::Soft.index() });
        flow.push(flow_s[k].as_vec3());
    }

    // Metric chart: the fixed layout scaled to the head's size; the copies continue the
    // layout just outside the neck ring.
    let (mut l3, mut luv) = (0.0f64, 0.0f64);
    for t in &head_tris {
        for e in 0..3 {
            let (p, q) = (t[e] as usize, t[(e + 1) % 3] as usize);
            l3 += (head_pos[p] - head_pos[q]).length() as f64;
            luv += (layout[p] - layout[q]).length();
        }
    }
    let scale = if luv > 0.0 { l3 / luv } else { 1.0 };
    let mut uvs: Vec<[f64; 2]> = layout.iter().map(|u| [u.x * scale, u.y * scale]).collect();
    for &v in &copies {
        let d = body.pos[v as usize] - seam.origin;
        let phi = d.dot(xl).atan2(d.dot(u0)) as f64;
        let mut u = 0.5 + 0.5 * phi.sin();
        if cage.uv_flipped {
            u = 1.0 - u;
        }
        uvs.push([u * scale, (0.5 - 0.5 * phi.cos()) * scale]);
    }
    Ok(HeadRun {
        body,
        attr,
        chart: HeadChart {
            node: inputs.head,
            positions: head_pos,
            normals,
            uvs,
            tris,
            copies,
            regions,
            region_t,
            tissue,
            zones,
            flow,
            groups: gw,
            morphs,
            topology: cage.id,
        },
    })
}
