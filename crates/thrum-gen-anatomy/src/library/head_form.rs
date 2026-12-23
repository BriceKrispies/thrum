//! The anatomy on the head's primary form, for archetypes with a face cage
//! (`thrum_gen_design::head_form`, docs/head-sculpt.md section 3): the one head surface the mesh's
//! face cage is placed on is also where the anatomy seats the ears, where its profile, nose,
//! lip and cheek landmarks lie, and what its attachment and seating checks measure.

use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, Landmark, StructureKind};
use thrum_gen_design::head_form::{self, HeadForm};

/// The graph's head form when its archetype selects the face cage.
pub(crate) fn form(graph: &AnatomyGraph) -> Option<HeadForm> {
    if head_form::selected(graph) {
        HeadForm::from_graph(graph)
    } else {
        None
    }
}

/// How deep an ear's root sits below the cranium's surface, as a fraction of the skull bone's
/// mean radius (the seating band the ear module checks is `0..1`).
const EAR_SINK: f32 = 0.2;

/// Seat the ears and horns on the head form: each ear or horn (with everything hanging from it) moves so its root
/// lies just under the cranium's surface at the same place round the skull the ear builder chose
/// (its angle from the top of the head's section and its station along the head); its
/// `ear_base.*` landmark follows. (The head's own ear anchors stay: they are where the head
/// offers the ear, which the ear's design does not change.)
pub(crate) fn seat_on_skull(graph: &mut AnatomyGraph, face: &BTreeMap<String, f32>) {
    // The graph's face values are written after the build; the form needs them now.
    let mut probe = graph.clone();
    probe.face = face.clone();
    let Some(f) = HeadForm::from_graph(&probe) else { return };
    let Some(head) = graph.nodes.iter().find(|n| n.kind == StructureKind::Head) else { return };
    let sink = EAR_SINK * head.segments.first().map_or(0.0, |s| 0.5 * (s.radii_start[0] + s.radii_start[1]));
    // Ears and horns: both grow out of the skull's surface.
    let ears: Vec<String> = graph.nodes.iter().filter(|n| matches!(n.kind, StructureKind::Ear | StructureKind::Horn)).map(|n| n.id.clone()).collect();
    for ear in ears {
        let Some(root) = graph.node(&ear).and_then(|n| n.segments.first()).map(|s| Vec3::from_array(s.start)) else { continue };
        let target = seat(&f, root, sink);
        let d = target - root;
        if d.length().is_nan() || d.length() <= 0.0 {
            continue;
        }
        // The ear and every node hanging from it.
        let mut moved: Vec<String> = vec![ear.clone()];
        let mut k = 0;
        while k < moved.len() {
            let id = moved[k].clone();
            moved.extend(graph.nodes.iter().filter(|n| n.parent.as_deref() == Some(id.as_str())).map(|n| n.id.clone()));
            k += 1;
        }
        let add = |p: &mut [f32; 3]| {
            *p = (Vec3::from_array(*p) + d).to_array();
        };
        for n in graph.nodes.iter_mut().filter(|n| moved.contains(&n.id)) {
            for s in n.segments.iter_mut() {
                add(&mut s.start);
                add(&mut s.end);
            }
            for b in n.blobs.iter_mut() {
                add(&mut b.center);
            }
            for a in n.anchors.values_mut() {
                add(&mut a.position);
            }
            for p in n.parts.iter_mut() {
                add(&mut p.center);
                for q in p.path.iter_mut() {
                    add(q);
                }
            }
        }
        for l in graph.landmarks.values_mut().filter(|l| moved.contains(&l.node)) {
            add(&mut l.position);
        }
        let side = if ear.ends_with(".right") { "right" } else { "left" };
        let kind = if graph.node(&ear).is_some_and(|n| n.kind == StructureKind::Horn) { "horn" } else { "ear" };
        if let Some(l) = graph.landmarks.get_mut(&format!("{kind}_base.{side}")) {
            l.position = target.to_array();
        }
    }
    let (lo, hi) = crate::build::bounds(&graph.nodes);
    graph.bounds_min = lo;
    graph.bounds_max = hi;
}

/// Where a root at `root` (model space) sits on the form: the same angle from the top of the
/// head's section through it, on the cranium's surface, `sink` below it.
fn seat(f: &HeadForm, root: Vec3, sink: f32) -> Vec3 {
    let h = f.frame.to_head(root);
    let c = f.prim.cranium.c;
    let o = Vec3::new(0.0, h.y, c.z);
    let d = Vec3::new(h.x, 0.0, h.z - c.z).normalize_or(Vec3::Z);
    // On the cranium alone, so only the skull places the ears.
    let cr = f.prim.cranium;
    let t = (0..=400).map(|k| k as f32 * f.reach() / 400.0).find(|&t| cr.sdf(o + d * t) >= 0.0).unwrap_or(cr.ax);
    f.frame.to_world(o + d * (t - sink))
}

/// The face landmarks measured on the form, replacing the head volume's (docs/face-vocabulary.md
/// section 9): profile points, nose pad and nostrils, lip front and mouth corners, chin, cheek peaks.
pub(crate) fn landmarks(graph: &AnatomyGraph) -> Vec<(String, Landmark)> {
    let Some(f) = form(graph) else { return Vec::new() };
    let Some(head) = graph.nodes.iter().find(|n| n.kind == StructureKind::Head) else { return Vec::new() };
    let hid = head.id.clone();
    let w = |p: Vec3| f.frame.to_world(p);
    let mirror = |p: Vec3| Vec3::new(-p.x, p.y, p.z);
    let mut out: Vec<(String, Landmark)> = Vec::new();
    let mut put = |name: &str, p: Vec3, segment: u32| {
        out.push((name.to_string(), Landmark { position: w(p).to_array(), node: hid.clone(), segment }));
    };
    put("stop", f.stop(), 1);
    put("nose.tip", f.nose_tip(true), 1);
    put("nose.top", f.nose_top(true), 1);
    put("nose.bottom", f.nose_bottom(true), 1);
    if let Some(l) = graph.landmarks.get("nostril.left") {
        let mut a = f.frame.to_head(Vec3::from_array(l.position));
        a.x = a.x.abs();
        let nostril = f.nostril_on_pad(a);
        put("nostril.left", nostril, 1);
        put("nostril.right", mirror(nostril), 1);
    }
    put("crown", f.crown(), 0);
    put("occiput", f.occiput(), 0);
    let lf = f.lip_front(true);
    for name in ["lip_front", "lip.front", "philtrum.base"] {
        put(name, lf, 1);
    }
    let corner = f.corner(true);
    for (side, p) in [("left", corner), ("right", mirror(corner))] {
        put(&format!("mouth_corner.{side}"), p, 1);
        put(&format!("mouth.corner.{side}"), p, 1);
    }
    let cheek = f.cheek_peak();
    put("cheek.left.peak", cheek, 0);
    put("cheek.right.peak", mirror(cheek), 0);
    // The jaw's angles on the sides of the face, on the nodes that carry them.
    let jaw = f.jaw_angle_side();
    for (side, p) in [("left", jaw), ("right", mirror(jaw))] {
        let name = format!("jaw.angle.{side}");
        if let Some(l) = graph.landmarks.get(&name) {
            out.push((name, Landmark { position: w(p).to_array(), node: l.node.clone(), segment: l.segment }));
        }
    }
    // The chin keeps the node that carries it (the jaw, when there is one); the anatomy's own chin
    // stays as `chin.bone`, which the form is built from.
    if let Some(bone) = graph.landmarks.get("chin.bone").or_else(|| graph.landmarks.get("chin")).cloned() {
        out.push(("chin.bone".to_string(), bone.clone()));
        out.push(("chin".to_string(), Landmark { position: w(f.chin).to_array(), node: bone.node, segment: bone.segment }));
    }
    out
}
