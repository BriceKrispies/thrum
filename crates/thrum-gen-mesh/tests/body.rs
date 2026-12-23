//! The designed body cage (`body.v1`, docs/organism.md section 13.3) on synthetic
//! body forms built over the fixture skeletons: a quadruped (trunk, four legs,
//! tail) and a biped (trunk, two legs, two arms, tail), with and without a caged
//! head.

use glam::Vec3;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use thrum_gen_core::fixtures::{biped_graph, quadruped_graph};
use thrum_gen_core::{AnatomyGraph, BodyForm, FormChain, FormSection, Landmark, MeshData, MeshQuality, Part, PartKind, Severity, Tissue};
use thrum_gen_mesh::{body_cage, synthesize_mesh_with_stats, validate_mesh, BodyCageResult, MeshStats, BODY_ID, CAGE_ID};

type P = [f32; 3];

fn v(a: P) -> Vec3 {
    Vec3::from_array(a)
}

/// Designed section shapes.
#[derive(Clone, Copy)]
struct Shape {
    round_top: f32,
    round_bottom: f32,
    taper_top: f32,
    taper_bottom: f32,
    plane: f32,
}

const TRUNK: Shape = Shape { round_top: 2.6, round_bottom: 1.8, taper_top: 0.8, taper_bottom: 0.6, plane: 0.4 };
const LIMB: Shape = Shape { round_top: 2.2, round_bottom: 2.0, taper_top: 0.9, taper_bottom: 0.9, plane: 0.2 };
const ROUND: Shape = Shape { round_top: 2.0, round_bottom: 2.0, taper_top: 1.0, taper_bottom: 1.0, plane: 0.0 };

/// A chain through `pts` (centre, half-width, top, bottom) whose sections' up is `up_ref`
/// made perpendicular to the chain.
fn chain(id: &str, nodes: &[&str], parent: Option<&str>, pts: &[(P, f32, f32, f32)], up_ref: P, shape: Shape) -> FormChain {
    let n = pts.len();
    let sections = (0..n)
        .map(|i| {
            let a = v(pts[i.saturating_sub(1)].0);
            let b = v(pts[(i + 1).min(n - 1)].0);
            let t = (b - a).normalize();
            let u0 = v(up_ref);
            let up = (u0 - t * u0.dot(t)).normalize();
            let (c, hw, top, bottom) = pts[i];
            FormSection {
                center: c,
                tangent: t.to_array(),
                up: up.to_array(),
                half_width: hw,
                top,
                bottom,
                round_top: shape.round_top,
                round_bottom: shape.round_bottom,
                taper_top: shape.taper_top,
                taper_bottom: shape.taper_bottom,
                plane: shape.plane,
            }
        })
        .collect();
    let mut stations = BTreeMap::new();
    stations.insert("root".to_string(), 0u32);
    stations.insert("tip".to_string(), (n - 1) as u32);
    FormChain {
        id: id.to_string(),
        nodes: nodes.iter().map(|s| s.to_string()).collect(),
        sections,
        parent: parent.map(str::to_string),
        joins_at: 0.0,
        stations,
        continues: false,
    }
}

fn mirror(p: P) -> P {
    [-p[0], p[1], p[2]]
}

/// A leg pair: the left chain and its mirror image.
fn pair(base: &str, nodes_base: &str, pts: &[(P, f32, f32, f32)], up_ref: P) -> [FormChain; 2] {
    let right: Vec<(P, f32, f32, f32)> = pts.iter().map(|&(c, a, b, d)| (mirror(c), a, b, d)).collect();
    [
        chain(&format!("{base}.left"), &[&format!("{nodes_base}.left")], Some("trunk"), pts, up_ref, LIMB),
        chain(&format!("{base}.right"), &[&format!("{nodes_base}.right")], Some("trunk"), &right, up_ref, LIMB),
    ]
}

/// The quadruped fixture's body form. `fat` scales the trunk's girth, `legs` the leg girth; with
/// `head_neck` the trunk ends at the fixture's head joint (for a caged head), otherwise it runs
/// on in a long gentle neck and ends in a dome.
fn quadruped_form(fat: f32, legs: f32, head_neck: bool) -> BodyForm {
    let h = 0.30f32;
    let f = fat;
    let mut trunk_pts: Vec<(P, f32, f32, f32)> = vec![
        ([0.0, h + 0.03, -0.27], 0.06 * f, 0.06 * f, 0.06 * f),
        ([0.0, h + 0.025, -0.20], 0.10 * f, 0.11 * f, 0.11 * f),
        ([0.0, h + 0.035, -0.07], 0.105 * f, 0.115 * f, 0.11 * f),
        ([0.0, h + 0.035, 0.07], 0.12 * f, 0.13 * f, 0.135 * f),
    ];
    if head_neck {
        trunk_pts.extend([
            ([0.0, h + 0.04, 0.16], 0.11 * f, 0.125 * f, 0.13 * f),
            ([0.0, h + 0.07, 0.23], 0.085, 0.095, 0.095),
            ([0.0, h + 0.13, 0.275], 0.068, 0.075, 0.075),
            ([0.0, h + 0.21, 0.31], 0.055, 0.065, 0.065),
        ]);
    } else {
        trunk_pts.extend([
            ([0.0, h + 0.035, 0.20], 0.11 * f, 0.125 * f, 0.13 * f),
            ([0.0, h + 0.06, 0.31], 0.08, 0.09, 0.09),
            ([0.0, h + 0.12, 0.39], 0.065, 0.07, 0.07),
            ([0.0, h + 0.19, 0.44], 0.055, 0.06, 0.06),
        ]);
    }
    let trunk = chain("trunk", &["torso", "neck"], None, &trunk_pts, [0.0, 1.0, 0.0], TRUNK);
    let l = legs;
    let fore: Vec<(P, f32, f32, f32)> = vec![
        ([0.05, h + 0.02, 0.17], 0.04 * l, 0.05 * l, 0.05 * l),
        ([0.07, h * 0.8, 0.16], 0.042 * l, 0.05 * l, 0.05 * l),
        ([0.088, h * 0.56, 0.155], 0.028 * l, 0.032 * l, 0.03 * l),
        ([0.09, h * 0.35, 0.16], 0.024 * l, 0.028 * l, 0.026 * l),
        ([0.09, 0.035, 0.18], 0.02 * l, 0.024 * l, 0.022 * l),
    ];
    let hind: Vec<(P, f32, f32, f32)> = vec![
        ([0.05, h + 0.02, -0.18], 0.05 * l, 0.06 * l, 0.06 * l),
        ([0.085, h * 0.85, -0.16], 0.05 * l, 0.06 * l, 0.06 * l),
        ([0.09, h * 0.58, -0.13], 0.032 * l, 0.036 * l, 0.034 * l),
        ([0.092, h * 0.2, -0.20], 0.022 * l, 0.024 * l, 0.024 * l),
        ([0.092, 0.035, -0.17], 0.02 * l, 0.022 * l, 0.022 * l),
    ];
    let tail_pts: Vec<(P, f32, f32, f32)> = vec![
        ([0.0, h + 0.05, -0.22], 0.03, 0.03, 0.03),
        ([0.0, h + 0.07, -0.30], 0.032, 0.032, 0.032),
        ([0.0, h + 0.05, -0.38], 0.025, 0.025, 0.025),
        ([0.0, h + 0.02, -0.46], 0.018, 0.018, 0.018),
        ([0.0, h - 0.01, -0.53], 0.01, 0.01, 0.01),
    ];
    let fwd = [0.0, 0.0, 1.0];
    let mut chains = vec![trunk];
    chains.extend(pair("leg.front", "leg.front", &fore, fwd));
    chains.extend(pair("leg.hind", "leg.hind", &hind, fwd));
    chains.push(chain("tail", &["tail"], Some("trunk"), &tail_pts, [0.0, 1.0, 0.0], ROUND));
    BodyForm { chains }
}

/// The biped fixture's body form (no head: the trunk ends in a dome).
fn biped_form() -> BodyForm {
    let back = [0.0, 0.0, -1.0];
    let trunk_pts: Vec<(P, f32, f32, f32)> = vec![
        ([0.0, 0.36, -0.01], 0.08, 0.05, 0.05),
        ([0.0, 0.44, 0.0], 0.14, 0.09, 0.095),
        ([0.0, 0.58, 0.01], 0.115, 0.085, 0.09),
        ([0.0, 0.72, 0.02], 0.125, 0.09, 0.1),
        ([0.0, 0.82, 0.03], 0.13, 0.085, 0.085),
        ([0.0, 0.89, 0.035], 0.06, 0.055, 0.055),
        ([0.0, 0.95, 0.045], 0.05, 0.05, 0.05),
    ];
    let trunk = chain("trunk", &["torso", "neck"], None, &trunk_pts, back, TRUNK);
    let leg: Vec<(P, f32, f32, f32)> = vec![
        ([0.09, 0.46, 0.0], 0.05, 0.055, 0.055),
        ([0.095, 0.36, 0.01], 0.05, 0.055, 0.055),
        ([0.095, 0.25, 0.02], 0.034, 0.038, 0.036),
        ([0.095, 0.15, 0.0], 0.03, 0.032, 0.032),
        ([0.095, 0.05, -0.01], 0.026, 0.028, 0.028),
    ];
    let arm: Vec<(P, f32, f32, f32)> = vec![
        ([0.11, 0.78, 0.03], 0.035, 0.04, 0.04),
        ([0.16, 0.72, 0.03], 0.036, 0.04, 0.04),
        ([0.175, 0.61, 0.02], 0.026, 0.03, 0.028),
        ([0.18, 0.53, 0.04], 0.024, 0.026, 0.026),
        ([0.185, 0.46, 0.05], 0.02, 0.022, 0.022),
    ];
    let tail_pts: Vec<(P, f32, f32, f32)> = vec![
        ([0.0, 0.43, -0.05], 0.03, 0.03, 0.03),
        ([0.0, 0.42, -0.12], 0.032, 0.032, 0.032),
        ([0.0, 0.40, -0.20], 0.024, 0.024, 0.024),
        ([0.0, 0.39, -0.28], 0.016, 0.016, 0.016),
        ([0.0, 0.385, -0.33], 0.01, 0.01, 0.01),
    ];
    let fwd = [0.0, 0.0, 1.0];
    let mut chains = vec![trunk];
    chains.extend(pair("arm", "arm", &arm, fwd));
    chains.extend(pair("leg", "leg", &leg, fwd));
    chains.push(chain("tail", &["tail"], Some("trunk"), &tail_pts, [0.0, 1.0, 0.0], ROUND));
    BodyForm { chains }
}

/// A fixture graph without its head (and what hangs from it), carrying `form`.
fn headless(mut g: AnatomyGraph, form: BodyForm) -> AnatomyGraph {
    g.nodes.retain(|n| n.id != "head" && n.parent.as_deref() != Some("head"));
    g.form = Some(form);
    g
}

/// The quadruped fixture with a caged head (landmarks and eyeballs, as in `tests/head.rs`).
fn headed_quadruped(form: BodyForm) -> AnatomyGraph {
    let mut g = quadruped_graph(1.0);
    let hi = g.node_index("head").expect("head");
    let (rx, rz) = (0.07f32, 0.065f32);
    let eye_r = 0.25 * rx;
    let eye = [0.78 * rx, 0.525 + 0.3 * rz, 0.425];
    let corner = [0.8 * 0.0658, 0.5214 - 0.55 * 0.0608, 0.442];
    let lip_front = [0.0, 0.504 - 0.85 * 0.0405, 0.5];
    let nose = [0.0, 0.495, 0.55];
    let mut add = |name: &str, p: P| {
        g.landmarks.insert(name.to_string(), Landmark { position: p, node: "head".into(), segment: 0 });
    };
    add("eye.left", eye);
    add("eye.right", mirror(eye));
    add("mouth_corner.left", corner);
    add("mouth_corner.right", mirror(corner));
    add("lip_front", lip_front);
    add("chin", [0.0, lip_front[1] - 0.025, 0.49]);
    add("nose", nose);
    for (name, sx) in [("eye.left", 1.0f32), ("eye.right", -1.0)] {
        let gaze = v([0.6 * sx, 0.1, 0.8]).normalize();
        let up = (Vec3::Y - gaze * gaze.y).normalize();
        let x = gaze.cross(up);
        let c = if sx > 0.0 { eye } else { mirror(eye) };
        g.nodes[hi].parts.push(Part {
            name: name.into(),
            kind: PartKind::Eyeball,
            segment: 0,
            center: c,
            axes: [x.to_array(), gaze.to_array(), up.to_array()],
            size: [eye_r; 3],
            tissue: Tissue::Eye,
            zone: "eye".into(),
            params: [0.6, 0.3, 0.0, 0.0],
            design: String::new(),
            path: Vec::new(),
            sections: Vec::new(),
            profile: Vec::new(),
        });
    }
    g.form = Some(form);
    g
}

fn quad() -> &'static AnatomyGraph {
    static G: OnceLock<AnatomyGraph> = OnceLock::new();
    G.get_or_init(|| headless(quadruped_graph(1.0), quadruped_form(1.0, 1.0, false)))
}

fn quad_mesh() -> &'static (MeshData, MeshStats) {
    static M: OnceLock<(MeshData, MeshStats)> = OnceLock::new();
    M.get_or_init(|| synthesize_mesh_with_stats(quad(), MeshQuality::Low).expect("quadruped synthesis"))
}

fn biped_mesh() -> &'static (MeshData, MeshStats) {
    static M: OnceLock<(MeshData, MeshStats)> = OnceLock::new();
    M.get_or_init(|| synthesize_mesh_with_stats(&headless(biped_graph(), biped_form()), MeshQuality::Low).expect("biped synthesis"))
}

fn quad_cage() -> &'static BodyCageResult {
    static C: OnceLock<BodyCageResult> = OnceLock::new();
    C.get_or_init(|| body_cage(quad(), MeshQuality::Low).expect("body cage").expect("the graph has a form"))
}

fn fallback(s: &MeshStats) -> Vec<String> {
    s.diagnostics.iter().filter(|d| d.code.ends_with("_fallback")).map(|d| format!("{}: {}", d.code, d.message)).collect()
}

fn assert_closed(name: &str, m: &MeshData) {
    let r = validate_mesh(m);
    let errors: Vec<String> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| format!("{}: {}", d.code, d.message)).collect();
    assert!(errors.is_empty(), "{name}: {errors:?}");
    assert_eq!((r.boundary_edges, r.non_manifold_edges, r.non_manifold_vertices, r.inconsistent_winding), (0, 0, 0, 0), "{name}");
    assert_eq!(r.connected_components as usize, 1 + m.parts.len(), "{name}");
    assert!(r.volume > 0.0, "{name}: the body is wound inward");
}

#[test]
fn quadruped_body_is_one_closed_manifold() {
    let (m, s) = quad_mesh();
    assert!(fallback(s).is_empty(), "{:?}", fallback(s));
    assert_eq!(m.topology.as_deref(), Some(BODY_ID));
    assert_closed("quadruped", m);
    // One group per chain.
    for id in ["trunk", "leg.front.left", "leg.front.right", "leg.hind.left", "leg.hind.right", "tail"] {
        assert!(m.groups.contains_key(&format!("chain.{id}")), "no group for chain {id}");
    }
}

#[test]
fn biped_body_is_one_closed_manifold() {
    let (m, s) = biped_mesh();
    assert!(fallback(s).is_empty(), "{:?}", fallback(s));
    assert_eq!(m.topology.as_deref(), Some(BODY_ID));
    assert_closed("biped", m);
}

#[test]
fn bodies_do_not_intersect_themselves() {
    for (name, (m, _)) in [("quadruped", quad_mesh()), ("biped", biped_mesh())] {
        let r = validate_mesh(m);
        assert_eq!(r.self_intersections, 0, "{name}: {} intersecting triangle pairs", r.self_intersections);
        let surface = r.diagnostics.iter().find(|d| d.code == "mesh.self_intersection_surface");
        assert!(surface.is_none(), "{name}: {surface:?}");
    }
}

#[test]
fn short_limbs_and_stub_tails_are_caged() {
    // Front legs buried in a deep body for most of their length and a stub tail inside the rump.
    let mut form = quadruped_form(1.0, 1.0, false);
    for ch in form.chains.iter_mut() {
        if ch.id.starts_with("leg.front") {
            let n = ch.sections.len();
            // Pull the leg up into the body: only its last section stays below the belly.
            for (i, s) in ch.sections.iter_mut().enumerate() {
                let f = i as f32 / (n - 1) as f32;
                s.center[1] = 0.33 - 0.12 * f * f;
            }
        }
        if ch.id == "tail" {
            ch.sections.truncate(2);
        }
    }
    let g = headless(quadruped_graph(1.0), form);
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert!(fallback(&s).is_empty(), "{:?}", fallback(&s));
    assert_eq!(m.topology.as_deref(), Some(BODY_ID));
    assert_closed("short limbs", &m);
    let (q, _) = quad_mesh();
    assert_eq!((m.positions.len(), m.indices.len()), (q.positions.len(), q.indices.len()), "counts follow the plan, not the lengths");
}

#[test]
fn counts_depend_only_on_the_body_plan() {
    let other = headless(quadruped_graph(1.0), quadruped_form(1.25, 0.8, false));
    let (a, _) = quad_mesh();
    let (b, sb) = synthesize_mesh_with_stats(&other, MeshQuality::Low).expect("synthesis");
    assert!(fallback(&sb).is_empty(), "{:?}", fallback(&sb));
    assert_eq!(a.positions.len(), b.positions.len());
    assert_eq!(a.indices.len(), b.indices.len());
    let moved = a.positions.iter().zip(b.positions.iter()).filter(|(p, q)| (v(**p) - v(**q)).length() > 1.0e-3).count();
    assert!(moved > a.positions.len() / 4, "the two forms should differ in shape");
    let (ca, cb) = (quad_cage(), body_cage(&other, MeshQuality::Low).expect("cage").expect("form"));
    assert_eq!(ca.cage.positions.len(), cb.cage.positions.len());
    assert_eq!(ca.cage.faces.len(), cb.cage.faces.len());
    assert_eq!(ca.faces.len(), cb.faces.len());
    // Every quality gives the same body: the designed cage does not depend on the grid.
    let (c, _) = synthesize_mesh_with_stats(quad(), MeshQuality::Medium).expect("medium");
    assert_eq!(a.positions.len(), c.positions.len());
}

/// Superellipse level of `p` against a designed section (the contract's outline formula).
fn level(s: &FormSection, p: Vec3) -> f32 {
    let t = v(s.tangent).normalize();
    let up = (v(s.up) - t * v(s.up).dot(t)).normalize();
    let left = up.cross(t);
    let d = p - v(s.center);
    let (x, y) = (d.dot(left), d.dot(up));
    let (h, r, tp) = if y >= 0.0 { (s.top, s.round_top, s.taper_top) } else { (s.bottom, s.round_bottom, s.taper_bottom) };
    let yn = y.abs() / h;
    let w = s.half_width * (1.0 + (tp - 1.0) * yn.min(1.0));
    (x.abs() / w).powf(r) + yn.powf(r)
}

#[test]
fn ring_outlines_follow_their_sections() {
    let c = quad_cage();
    let mut checked = 0;
    for ch in &c.cage.chains {
        assert_eq!(ch.rings.len(), ch.sections.len(), "{}", ch.id);
        for (ri, (ring, sec)) in ch.rings.iter().zip(ch.sections.iter()).enumerate() {
            assert_eq!(ring.len(), ch.columns as usize, "{}", ch.id);
            // Ring spacing here, for rings that the ordering guard at tight bends moved.
            let near = |k: usize| v(ch.sections[k].center);
            let spacing = [ri.checked_sub(1), (ri + 1 < ch.sections.len()).then_some(ri + 1)]
                .iter()
                .flatten()
                .map(|&k| (near(k) - v(sec.center)).length())
                .fold(f32::INFINITY, f32::min);
            let t = v(sec.tangent).normalize();
            let offs: Vec<f32> = ring.iter().filter(|&&vi| vi != u32::MAX).map(|&vi| (v(c.cage.positions[vi as usize]) - v(sec.center)).dot(t).abs()).collect();
            let moved = offs.iter().any(|&o| o >= 1.0e-4)
                || ring.iter().filter(|&&vi| vi != u32::MAX).any(|&vi| (level(sec, v(c.cage.positions[vi as usize])) - 1.0).abs() >= 5.0e-3);
            for (&vi, &off) in ring.iter().filter(|&&vi| vi != u32::MAX).zip(offs.iter()) {
                let p = v(c.cage.positions[vi as usize]);
                // The ring lies in its section's plane (rings the guard moved: within a quarter of
                // the ring spacing), on the superellipse pair when projected into that plane.
                if moved {
                    assert!(off <= 0.25 * spacing + 1.0e-4, "{}: ring {ri} vertex is {off} m off its plane (spacing {spacing})", ch.id);
                } else {
                    assert!(off < 1.0e-4, "{}: a ring vertex is {off} m off its section plane", ch.id);
                }
                let l = level(sec, p);
                if moved {
                    // At a tight bend the inner side may draw in (a crease), never out.
                    assert!(l > 0.15 && l < 1.0 + 5.0e-3, "{}: ring {ri} vertex has outline level {l}", ch.id);
                } else {
                    assert!((l - 1.0).abs() < 5.0e-3, "{}: ring {ri} vertex has outline level {l}", ch.id);
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 500, "{checked} ring vertices checked");
    // Fixed column counts per chain kind.
    let cols: BTreeMap<&str, u32> = c.cage.chains.iter().map(|ch| (ch.id.as_str(), ch.columns)).collect();
    assert_eq!(cols["trunk"], thrum_gen_mesh::TRUNK_COLUMNS as u32);
    assert_eq!(cols["leg.front.left"], thrum_gen_mesh::LIMB_COLUMNS as u32);
    assert_eq!(cols["tail"], thrum_gen_mesh::TAIL_COLUMNS as u32);
}

#[test]
fn junction_bridges_flare_outside_trunk_and_limb() {
    let c = quad_cage();
    assert_eq!(c.cage.junctions.len(), 5, "four legs and the tail join the trunk");
    let trunk = c.cage.chains.iter().find(|ch| ch.id == "trunk").expect("trunk");
    let first = &trunk.sections[0];
    let last = &trunk.sections[trunk.sections.len() - 1];
    for j in &c.cage.junctions {
        let limb = c.cage.chains.iter().find(|ch| ch.id == j.chain).expect("limb");
        let n = limb.columns as usize;
        assert_eq!((j.patch.len(), j.middle.len(), j.root.len()), (n, n, n), "{}", j.chain);
        let pos = |i: u32| v(c.cage.positions[i as usize]);
        let centroid = |ids: &[u32]| ids.iter().fold(Vec3::ZERO, |a, &i| a + pos(i)) / ids.len() as f32;
        let root_c = centroid(&j.root);
        let axis = (centroid(&limb.rings[1]) - root_c).normalize();
        let radial = |p: Vec3| {
            let d = p - root_c;
            (d - axis * d.dot(axis)).length()
        };
        for k in 0..n {
            let m = pos(j.middle[k]);
            // Outside the limb's root outline.
            assert!(radial(m) > radial(pos(j.root[k])), "{}: bridge vertex {k} lies inside the limb", j.chain);
            // Outside the trunk: against the trunk section whose plane is nearest.
            let within = (m - v(first.center)).dot(v(first.tangent)) > 0.0 && (m - v(last.center)).dot(v(last.tangent)) < 0.0;
            if within {
                let sec = trunk
                    .sections
                    .iter()
                    .min_by(|a, b| {
                        let da = (m - v(a.center)).dot(v(a.tangent).normalize()).abs();
                        let db = (m - v(b.center)).dot(v(b.tangent).normalize()).abs();
                        da.total_cmp(&db)
                    })
                    .expect("sections");
                assert!(level(sec, m) > 1.0, "{}: bridge vertex {k} lies inside the trunk (level {})", j.chain, level(sec, m));
            }
            // The bridge's first band rises off the trunk: the step from the opening to the
            // middle ring has a positive share along the trunk's outward normal there. (Openings
            // on the trunk tube only; the tail leaves through the rear grid.)
            let b = pos(j.patch[k]);
            let on_tube = (b - v(first.center)).dot(v(first.tangent)) > 0.0 && (b - v(last.center)).dot(v(last.tangent)) < 0.0;
            if j.patch_rings != [0, 0] && on_tube {
                let sec = trunk
                    .sections
                    .iter()
                    .min_by(|x, y| {
                        let dx = (b - v(x.center)).dot(v(x.tangent).normalize()).abs();
                        let dy = (b - v(y.center)).dot(v(y.tangent).normalize()).abs();
                        dx.total_cmp(&dy)
                    })
                    .expect("sections");
                let e = 1.0e-4;
                let grad = Vec3::new(
                    level(sec, b + Vec3::X * e) - level(sec, b - Vec3::X * e),
                    level(sec, b + Vec3::Y * e) - level(sec, b - Vec3::Y * e),
                    level(sec, b + Vec3::Z * e) - level(sec, b - Vec3::Z * e),
                );
                let t = v(sec.tangent).normalize();
                let nrm = (grad - t * grad.dot(t)).normalize();
                assert!((m - b).dot(nrm) > 0.0, "{}: the bridge's first band at column {k} runs back over the trunk", j.chain);
            }
        }
    }
}

#[test]
fn symmetric_forms_give_mirror_symmetric_meshes() {
    let (m, _) = quad_mesh();
    let cell = 2.0e-3f32;
    let key = |p: P| ((p[0] / cell).round() as i64, (p[1] / cell).round() as i64, (p[2] / cell).round() as i64);
    let mut grid: BTreeMap<(i64, i64, i64), Vec<usize>> = BTreeMap::new();
    for (i, p) in m.positions.iter().enumerate() {
        grid.entry(key(*p)).or_default().push(i);
    }
    assert!(m.positions.iter().all(|p| p.iter().all(|x| x.is_finite())), "non-finite positions");
    let mut worst = (0.0f32, [0.0f32; 3]);
    for p in &m.positions {
        let q = mirror(*p);
        let (kx, ky, kz) = key(q);
        let mut best = f32::INFINITY;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(list) = grid.get(&(kx + dx, ky + dy, kz + dz)) {
                        for &i in list {
                            best = best.min((v(m.positions[i]) - v(q)).length());
                        }
                    }
                }
            }
        }
        if !best.is_finite() {
            // Farther than the search cells: measure it exactly for the report.
            best = m.positions.iter().map(|o| (v(*o) - v(q)).length()).fold(f32::INFINITY, f32::min);
        }
        if best > worst.0 {
            worst = (best, *p);
        }
    }
    assert!(worst.0 < 1.0e-4, "the mirror image of vertex {:?} is {} m from the nearest vertex", worst.1, worst.0);
}

#[test]
fn neck_ring_is_the_head_cage_ring() {
    let g = headed_quadruped(quadruped_form(1.0, 1.0, true));
    let c = body_cage(&g, MeshQuality::Low).expect("body cage").expect("form");
    assert_eq!(c.cage.neck_ring.len(), CAGE_COLS);
    assert_eq!(c.cage.neck_ring, c.cage.head_neck_ring, "the trunk's last ring must be the head's neck ring");
    assert!(c.cage.neck_ring.iter().all(|&i| i < c.cage.head_vertices));
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert!(fallback(&s).is_empty(), "{:?}", fallback(&s));
    assert_eq!(m.topology.as_deref(), Some(format!("{BODY_ID}+{CAGE_ID}").as_str()));
    let r = validate_mesh(&m);
    assert_eq!((r.boundary_edges, r.non_manifold_edges, r.non_manifold_vertices, r.inconsistent_winding), (0, 0, 0, 0));
    assert_eq!(r.connected_components as usize, 1 + m.parts.len(), "head and body are one surface");
    assert_eq!(m.morphs.len(), thrum_gen_mesh::morph_names().len());
    assert!(m.groups.contains_key("cage") && m.groups.contains_key("lid.upper.left"));
}

const CAGE_COLS: usize = thrum_gen_mesh::CAGE_COLUMNS;

#[test]
fn graphs_without_a_form_keep_the_field_path() {
    let g = quadruped_graph(1.0);
    assert!(g.form.is_none());
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    let note = s.diagnostics.iter().find(|d| d.code == "mesh.body_form_missing").expect("note");
    assert_eq!(note.severity, Severity::Info);
    assert_ne!(m.topology.as_deref().map(|t| t.starts_with(BODY_ID)), Some(true));
    assert!(body_cage(&g, MeshQuality::Low).expect("no error").is_none());
    let r = validate_mesh(&m);
    assert_eq!(r.boundary_edges, 0);
}

/// Segment `p`-`q` against triangle `a b c` (interior hits).
fn segment_hits(p: Vec3, q: Vec3, a: Vec3, b: Vec3, c: Vec3) -> bool {
    let d = q - p;
    let (e1, e2) = (b - a, c - a);
    let h = d.cross(e2);
    let det = e1.dot(h);
    if det.abs() < 1.0e-12 {
        return false;
    }
    let s = p - a;
    let u = s.dot(h) / det;
    if !(1.0e-6..=1.0 - 1.0e-6).contains(&u) {
        return false;
    }
    let qv = s.cross(e1);
    let w = d.dot(qv) / det;
    if w < 1.0e-6 || u + w > 1.0 - 1.0e-6 {
        return false;
    }
    let t = e2.dot(qv) / det;
    t > 1.0e-6 && t < 1.0 - 1.0e-6
}

#[test]
fn rings_of_a_sharply_bent_short_leg_do_not_cross() {
    // A short hind leg that folds forward at the stifle and back at the hock within a few
    // centimetres, mostly buried in the body.
    let h = 0.30f32;
    let mut form = quadruped_form(1.0, 1.0, false);
    for ch in form.chains.iter_mut() {
        if !ch.id.starts_with("leg.hind") {
            continue;
        }
        let sx = if ch.id.ends_with("left") { 1.0 } else { -1.0 };
        let pts: [(P, f32); 5] = [
            ([0.05 * sx, h + 0.02, -0.18], 0.05),
            ([0.085 * sx, h - 0.06, -0.15], 0.055),
            ([0.09 * sx, h - 0.11, -0.10], 0.04),
            ([0.092 * sx, h - 0.15, -0.17], 0.03),
            ([0.092 * sx, h - 0.19, -0.14], 0.025),
        ];
        let fresh = chain(&ch.id, &[], Some("trunk"), &pts.iter().map(|&(c, r)| (c, r, r * 1.1, r * 1.05)).collect::<Vec<_>>(), [0.0, 0.0, 1.0], LIMB);
        ch.sections = fresh.sections;
    }
    let g = headless(quadruped_graph(1.0), form);
    let c = body_cage(&g, MeshQuality::Low).expect("body cage").expect("form");
    for ch in c.cage.chains.iter().filter(|ch| ch.id != "trunk") {
        let rings: Vec<Vec<Vec3>> = ch.rings.iter().map(|r| r.iter().map(|&i| v(c.cage.positions[i as usize])).collect()).collect();
        for (qi, rq) in rings.iter().enumerate() {
            let centre = rq.iter().fold(Vec3::ZERO, |a, p| a + *p) / rq.len() as f32;
            for (ri, rr) in rings.iter().enumerate().skip(qi + 1) {
                for e in 0..rr.len() {
                    let (p0, p1) = (rr[e], rr[(e + 1) % rr.len()]);
                    for k in 0..rq.len() {
                        let (a, b) = (rq[k], rq[(k + 1) % rq.len()]);
                        assert!(!segment_hits(p0, p1, centre, a, b), "{}: ring {ri} crosses ring {qi}", ch.id);
                    }
                }
            }
        }
    }
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert!(fallback(&s).is_empty(), "{:?}", fallback(&s));
    assert_closed("bent short leg", &m);
}

// ------------------------------------------------------------------ semantic parts

fn mirrored_id(id: &str) -> String {
    if id.contains(".left") {
        id.replace(".left", ".right")
    } else {
        id.replace(".right", ".left")
    }
}

fn assert_parts_well_formed(name: &str, m: &MeshData) {
    assert_eq!(m.vertex_part.len(), m.positions.len(), "{name}: one part index per vertex");
    assert!(!m.part_ids.is_empty(), "{name}: empty part table");
    assert!(m.part_ids.windows(2).all(|w| w[0] < w[1]), "{name}: the part table is sorted and has no duplicates");
    assert!(m.part_ids.iter().all(|id| !id.is_empty() && id.split('/').all(|s| !s.is_empty())), "{name}: malformed part id");
    let bad = m.vertex_part.iter().filter(|&&i| i as usize >= m.part_ids.len()).count();
    assert_eq!(bad, 0, "{name}: {bad} vertices index past the part table");
}

fn part_counts(m: &MeshData) -> BTreeMap<&str, usize> {
    let mut c: BTreeMap<&str, usize> = BTreeMap::new();
    for &i in &m.vertex_part {
        *c.entry(m.part_ids[i as usize].as_str()).or_default() += 1;
    }
    c
}

/// Every vertex whose mirror image is a vertex carries the mirrored part id there.
fn assert_parts_mirror(name: &str, m: &MeshData) {
    let cell = 2.0e-3f32;
    let key = |p: P| ((p[0] / cell).round() as i64, (p[1] / cell).round() as i64, (p[2] / cell).round() as i64);
    let mut grid: BTreeMap<(i64, i64, i64), Vec<usize>> = BTreeMap::new();
    for (i, p) in m.positions.iter().enumerate() {
        grid.entry(key(*p)).or_default().push(i);
    }
    let mut checked = 0;
    for (i, p) in m.positions.iter().enumerate() {
        if p[0].abs() < 1.0e-3 {
            continue;
        }
        let q = mirror(*p);
        let (kx, ky, kz) = key(q);
        let mut found: Vec<&str> = Vec::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &j in grid.get(&(kx + dx, ky + dy, kz + dz)).into_iter().flatten() {
                        if (v(m.positions[j]) - v(q)).length() < 1.0e-4 {
                            found.push(&m.part_ids[m.vertex_part[j] as usize]);
                        }
                    }
                }
            }
        }
        if found.is_empty() {
            continue;
        }
        let want = mirrored_id(&m.part_ids[m.vertex_part[i] as usize]);
        assert!(found.contains(&want.as_str()), "{name}: vertex {i} is `{}` but its mirror image is {found:?}", m.part_ids[m.vertex_part[i] as usize]);
        checked += 1;
    }
    assert!(checked > m.positions.len() / 2, "{name}: only {checked} mirrored vertex pairs found");
}

#[test]
fn quadruped_vertices_carry_the_body_plan_parts() {
    let (m, _) = quad_mesh();
    assert_parts_well_formed("quadruped", m);
    let counts = part_counts(m);
    let mut want: Vec<String> =
        ["body/trunk/pelvis", "body/trunk/waist", "body/trunk/ribcage", "body/neck", "tail/root", "tail", "tail/tip"].iter().map(|s| s.to_string()).collect();
    for side in ["left", "right"] {
        for p in ["shoulder", "upper", "elbow", "lower", "wrist"] {
            want.push(format!("limb.fore.{side}/{p}"));
        }
        for p in ["hip", "upper", "knee", "lower", "ankle"] {
            want.push(format!("limb.hind.{side}/{p}"));
        }
    }
    for id in &want {
        assert!(counts.get(id.as_str()).copied().unwrap_or(0) > 0, "no vertex carries `{id}`; parts: {:?}", counts.keys().collect::<Vec<_>>());
    }
    assert!(counts.values().all(|&n| n < m.positions.len()), "one part owns every vertex");
    let z_of = |id: &str| -> Vec<f32> { m.vertex_part.iter().zip(&m.positions).filter(|(&i, _)| m.part_ids[i as usize] == id).map(|(_, p)| p[2]).collect() };
    let mean = |l: Vec<f32>| l.iter().sum::<f32>() / l.len() as f32;
    assert!(mean(z_of("body/trunk/pelvis")) < mean(z_of("body/trunk/ribcage")), "the pelvis lies behind the ribcage");
    assert!(mean(z_of("tail/root")) > mean(z_of("tail/tip")), "the tail root lies in front of its tip");
}

#[test]
fn biped_vertices_carry_the_body_plan_parts() {
    let (m, _) = biped_mesh();
    assert_parts_well_formed("biped", m);
    let counts = part_counts(m);
    for side in ["left", "right"] {
        for p in ["hip", "upper", "knee", "lower", "ankle"] {
            let id = format!("limb.leg.{side}/{p}");
            assert!(counts.get(id.as_str()).copied().unwrap_or(0) > 0, "no vertex carries `{id}`");
        }
        for p in ["shoulder", "upper", "elbow", "lower", "wrist"] {
            let id = format!("limb.arm.{side}/{p}");
            assert!(counts.get(id.as_str()).copied().unwrap_or(0) > 0, "no vertex carries `{id}`");
        }
    }
}

#[test]
fn mirror_vertices_carry_mirrored_parts() {
    assert_parts_mirror("headless quadruped", &quad_mesh().0);
    let g = headed_quadruped(quadruped_form(1.0, 1.0, true));
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert!(fallback(&s).is_empty(), "{:?}", fallback(&s));
    assert_parts_well_formed("headed quadruped", &m);
    assert_parts_mirror("headed quadruped", &m);
}

#[test]
fn caged_head_vertices_carry_head_parts() {
    let g = headed_quadruped(quadruped_form(1.0, 1.0, true));
    let (m, _) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    let counts = part_counts(&m);
    let mut want: Vec<String> = [
        "head/skull",
        "head/forehead",
        "head/stop",
        "head/muzzle",
        "head/muzzle/bridge",
        "head/nose",
        "head/mouth/lip.upper",
        "head/mouth/lip.lower",
        "head/mouth/interior",
        "head/jaw",
        "head/chin",
        "body/neck",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for side in ["left", "right"] {
        want.push(format!("head/brow.{side}"));
        want.push(format!("head/cheek.{side}"));
        want.push(format!("head/eye.{side}/lid.upper"));
        want.push(format!("head/eye.{side}/lid.lower"));
        want.push(format!("head/eye.{side}/canthus.inner"));
        want.push(format!("head/eye.{side}/canthus.outer"));
        want.push(format!("head/eye.{side}"));
        want.push(format!("head/muzzle/whisker_pad.{side}"));
        want.push(format!("head/nose/nostril.{side}"));
        want.push(format!("head/mouth/corner.{side}"));
    }
    for id in &want {
        assert!(counts.get(id.as_str()).copied().unwrap_or(0) > 0, "no vertex carries `{id}`; parts: {:?}", counts.keys().collect::<Vec<_>>());
    }
    // An eyeball part is entirely its own id.
    for part in m.parts.iter().filter(|p| p.name.ends_with(":eye.left")) {
        let ids: std::collections::BTreeSet<&str> =
            (part.first_vertex..part.first_vertex + part.vertex_count).map(|i| m.part_ids[m.vertex_part[i as usize] as usize].as_str()).collect();
        assert_eq!(ids.into_iter().collect::<Vec<_>>(), vec!["head/eye.left"]);
    }
}

#[test]
fn field_path_vertices_carry_node_parts() {
    let mut g = quadruped_graph(1.0);
    g.form = None;
    let (m, _) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert_parts_well_formed("field quadruped", &m);
    let counts = part_counts(&m);
    for id in ["body/trunk", "limb.fore.left", "limb.hind.right", "tail"] {
        assert!(counts.get(id).copied().unwrap_or(0) > 0, "no vertex carries `{id}`; parts: {:?}", counts.keys().collect::<Vec<_>>());
    }
}

#[test]
fn part_table_does_not_depend_on_proportions() {
    let a = &quad_mesh().0;
    let g = headless(quadruped_graph(1.0), quadruped_form(1.3, 0.8, false));
    let (b, _) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert_eq!(a.part_ids, b.part_ids);
}
