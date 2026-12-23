//! The fixed-topology head cage (docs/organism.md, section 12.3) on head-bearing
//! graphs built from the quadruped fixture: landmarks and eyeball parts added
//! to its head, with two very different head proportions.

use glam::{DVec3, Vec3};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::{AnatomyGraph, Landmark, MeshData, MeshQuality, Part, PartKind, Severity, Tissue};
use thrum_gen_mesh::subdiv::{apply, compose, subdivide, PolyMesh};
use thrum_gen_mesh::{head_cage, synthesize_mesh, synthesize_mesh_with_stats, validate_mesh, HeadCageResult, MeshStats, CAGE_ID};

type V = [f32; 3];

fn v(a: V) -> Vec3 {
    Vec3::from_array(a)
}

/// The quadruped fixture with a caged head: `skull` scales the skull radii, `muzzle` the
/// muzzle radii; landmarks and eyes are placed from those radii.
fn head_graph(skull: f32, muzzle: f32) -> AnatomyGraph {
    let mut g = quadruped_graph(1.0);
    let hi = g.node_index("head").expect("head");
    {
        let head = &mut g.nodes[hi];
        head.segments[0].radii_start = [0.075 * skull, 0.07 * skull];
        head.segments[0].radii_end = [0.07 * skull, 0.065 * skull];
        head.segments[1].radii_start = [0.07 * muzzle, 0.065 * muzzle];
        head.segments[1].radii_end = [0.035 * muzzle, 0.03 * muzzle];
    }
    let (rx, rz) = (0.07 * skull, 0.065 * skull);
    let eye_r = 0.25 * rx;
    let eye = [0.78 * rx, 0.525 + 0.3 * rz, 0.425];
    let mz = |t: f32| -> (V, f32, f32) {
        let a = [0.0, 0.525, 0.43];
        let b = [0.0, 0.495, 0.53];
        let c = [0.0, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
        (c, (0.07 + (0.035 - 0.07) * t) * muzzle, (0.065 + (0.03 - 0.065) * t) * muzzle)
    };
    let (cc, crx, crz) = mz(0.12);
    let corner = [0.8 * crx, cc[1] - 0.55 * crz, cc[2]];
    let (fc, _, frz) = mz(0.7);
    let lip_front = [0.0, fc[1] - 0.85 * frz, fc[2]];
    let chin = [0.0, lip_front[1] - 0.6 * frz, 0.49];
    let nose = [0.0, 0.495, 0.53 + 0.02 * muzzle];
    let ear = [0.05 * skull, 0.58, 0.35];
    let mirror = |p: V| [-p[0], p[1], p[2]];
    let mut add = |name: &str, p: V| {
        g.landmarks.insert(name.to_string(), Landmark { position: p, node: "head".into(), segment: 0 });
    };
    add("eye.left", eye);
    add("eye.right", mirror(eye));
    add("mouth_corner.left", corner);
    add("mouth_corner.right", mirror(corner));
    add("lip_front", lip_front);
    add("chin", chin);
    add("nose", nose);
    add("ear_base.left", ear);
    add("ear_base.right", mirror(ear));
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
    g
}

fn graph_a() -> AnatomyGraph {
    head_graph(1.0, 1.0)
}
fn graph_b() -> AnatomyGraph {
    head_graph(1.3, 0.75)
}

fn cage(g: &AnatomyGraph) -> HeadCageResult {
    head_cage(g, MeshQuality::Low).expect("head cage").expect("the graph has a head")
}

fn cage_a() -> &'static HeadCageResult {
    static C: OnceLock<HeadCageResult> = OnceLock::new();
    C.get_or_init(|| cage(&graph_a()))
}

fn mesh_a() -> &'static (MeshData, MeshStats) {
    static M: OnceLock<(MeshData, MeshStats)> = OnceLock::new();
    M.get_or_init(|| synthesize_mesh_with_stats(&graph_a(), MeshQuality::Low).expect("synthesis"))
}

#[test]
fn cage_topology_and_uvs_are_identical_for_different_heads() {
    let (a, b) = (cage_a(), cage(&graph_b()));
    assert_eq!(a.cage.id, CAGE_ID);
    assert_eq!(a.cage.positions.len(), b.cage.positions.len());
    assert_eq!(a.cage.faces, b.cage.faces);
    assert_eq!(a.cage.creases.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(), b.cage.creases.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>());
    assert_eq!(a.cage.mirror, b.cage.mirror);
    assert_eq!(a.cage.uvs, b.cage.uvs, "the UV layout must not depend on the individual");
    assert_eq!(a.cage.groups, b.cage.groups, "face groups are fixed cage vertices, not distances");
    assert_eq!(a.faces, b.faces);
    assert!((300..=450).contains(&a.cage.faces.len()), "{} cage faces", a.cage.faces.len());
    // The heads really differ.
    let moved = a.cage.positions.iter().zip(b.cage.positions.iter()).filter(|(p, q)| (v(**p) - v(**q)).length() > 0.005).count();
    assert!(moved > a.cage.positions.len() / 2, "only {moved} cage vertices moved");
}

#[test]
fn cage_and_uv_layout_are_mirror_symmetric() {
    let c = &cage_a().cage;
    for (i, &m) in c.mirror.iter().enumerate() {
        let m = m as usize;
        assert_eq!(c.mirror[m] as usize, i);
        let (p, q) = (c.positions[i], c.positions[m]);
        assert!((p[0] + q[0]).abs() < 1.0e-5 && (p[1] - q[1]).abs() < 1.0e-5 && (p[2] - q[2]).abs() < 1.0e-5, "vertex {i}: {p:?} vs {q:?}");
        let (u, w) = (c.uvs[i], c.uvs[m]);
        assert!((u[0] + w[0] - 1.0).abs() < 1.0e-6 && (u[1] - w[1]).abs() < 1.0e-6, "uv {i}: {u:?} vs {w:?}");
        assert!(u.iter().all(|x| (0.0..=1.0).contains(x)));
    }
    // Mirrored vertices exist (not everything sits on the midline).
    assert!(c.mirror.iter().enumerate().filter(|(i, m)| *i != **m as usize).count() > c.positions.len() / 2);
}

fn cage_mesh(r: &HeadCageResult) -> PolyMesh {
    PolyMesh { vertex_count: r.cage.positions.len(), faces: r.cage.faces.clone(), creases: r.cage.creases.iter().map(|&(a, b, s)| ((a, b), s)).collect() }
}

#[test]
fn stencils_reproduce_two_levels_of_subdivision() {
    let r = cage_a();
    let mesh = cage_mesh(r);
    let l1 = subdivide(&mesh);
    let l2 = subdivide(&l1.mesh);
    let p0: Vec<DVec3> = r.cage.positions.iter().map(|p| v(*p).as_dvec3()).collect();
    let stepwise = apply(&l2.stencils, &apply(&l1.stencils, &p0));
    let composed = compose(&l2.stencils, &l1.stencils);
    assert_eq!(composed, r.stencils);
    assert_eq!(composed.len(), r.positions.len());
    let direct = apply(&composed, &p0);
    for (k, (a, b)) in stepwise.iter().zip(direct.iter()).enumerate() {
        assert!((*a - *b).length() < 1.0e-5, "vertex {k}: {a:?} vs {b:?}");
    }
    for (k, s) in composed.iter().enumerate() {
        let sum: f32 = s.iter().map(|w| w.1).sum();
        assert!((sum - 1.0).abs() < 1.0e-4, "stencil {k} sums to {sum}");
        assert!(s.iter().all(|w| w.1 > -1.0e-6), "stencil {k} has a negative weight");
    }
}

fn cube(creased: bool) -> PolyMesh {
    let faces = vec![vec![0, 2, 3, 1], vec![4, 5, 7, 6], vec![0, 1, 5, 4], vec![2, 6, 7, 3], vec![0, 4, 6, 2], vec![1, 3, 7, 5]];
    let mut creases = BTreeMap::new();
    if creased {
        // The four edges of the top face (y = +1: vertices 2, 3, 6, 7).
        for (a, b) in [(2u32, 3u32), (3, 7), (6, 7), (2, 6)] {
            creases.insert((a.min(b), a.max(b)), 4.0);
        }
    }
    PolyMesh { vertex_count: 8, faces, creases }
}

fn cube_corners() -> Vec<DVec3> {
    (0..8).map(|i| DVec3::new(if i & 4 != 0 { 1.0 } else { -1.0 }, if i & 2 != 0 { 1.0 } else { -1.0 }, if i & 1 != 0 { 1.0 } else { -1.0 })).collect()
}

fn spread(p: &[DVec3]) -> f64 {
    let r: Vec<f64> = p.iter().map(|q| q.length()).collect();
    r.iter().cloned().fold(0.0, f64::max) / r.iter().cloned().fold(f64::INFINITY, f64::min)
}

#[test]
fn catmull_clark_rounds_a_cube_and_creases_stay_sharp() {
    let l1 = subdivide(&cube(false));
    let l2 = subdivide(&l1.mesh);
    assert_eq!((l1.mesh.vertex_count, l1.mesh.faces.len()), (26, 24));
    assert_eq!((l2.mesh.vertex_count, l2.mesh.faces.len()), (98, 96));
    let p1 = apply(&l1.stencils, &cube_corners());
    let p2 = apply(&l2.stencils, &p1);
    // The radius spread shrinks towards a sphere (level 1 is about 1.10).
    assert!(spread(&p2) < spread(&p1) && spread(&p1) < 1.2, "{} -> {}", spread(&p1), spread(&p2));
    // A creased corner stays further out than the same corner on the smooth cube.
    let c1 = subdivide(&cube(true));
    let c2 = subdivide(&c1.mesh);
    let q2 = apply(&c2.stencils, &apply(&c1.stencils, &cube_corners()));
    for corner in [2usize, 3, 6, 7] {
        assert!(q2[corner].length() > p2[corner].length() + 0.1, "corner {corner}: {} vs {}", q2[corner].length(), p2[corner].length());
    }
    // A corner of the uncreased bottom is unaffected beyond rounding.
    assert!((q2[0].length() - p2[0].length()).abs() < 0.2);
}

fn eye_centers(g: &AnatomyGraph) -> Vec<(Vec3, f32)> {
    g.nodes.iter().flat_map(|n| n.parts.iter()).filter(|p| p.kind == PartKind::Eyeball).map(|p| (v(p.center), p.size[0])).collect()
}

#[test]
fn lid_rims_sit_on_the_eyeballs_and_nothing_is_inside_them() {
    let r = cage_a();
    for (c, rad) in eye_centers(&graph_a()) {
        let d: Vec<f32> = r.cage.positions.iter().map(|p| (v(*p) - c).length() / rad).collect();
        let rim = d.iter().filter(|x| (**x - 1.0).abs() < 0.02).count();
        assert_eq!(rim, 16, "eye at {c:?}: {rim} rim vertices within 2% of the eyeball");
        assert!(d.iter().all(|x| *x >= 1.0), "a cage vertex is inside the eyeball");
        let fin = r.positions.iter().map(|p| (v(*p) - c).length() / rad).fold(f32::INFINITY, f32::min);
        assert!(fin > 0.995, "a subdivided vertex is inside the eyeball ({fin})");
    }
}

#[test]
fn lip_loops_meet_at_the_mouth_corners() {
    let (g, c) = (graph_a(), &cage_a().cage);
    for side in ["left", "right"] {
        let group = &c.groups[&format!("mouth_corner.{side}")];
        let corner = group.iter().fold((0u32, 0.0f32), |b, &(i, w)| if w > b.1 { (i, w) } else { b }).0;
        // The corner is the landmark moved onto the head surface.
        let lm = v(g.landmarks[&format!("mouth_corner.{side}")].position);
        let at = v(c.positions[corner as usize]);
        let eye_r = eye_centers(&g)[0].1;
        assert!((at - lm).length() < 0.5 * eye_r, "{side} corner is {} eye radii from its landmark", (at - lm).length() / eye_r);
        assert!(thrum_gen_mesh::field_distance(&g, at.to_array()).abs() < 0.05 * eye_r, "{side} corner is off the head surface");
        let has = |name: &str| c.groups[name].iter().any(|&(i, _)| i == corner);
        assert!(has("lip.upper") && has("lip.lower"), "the {side} corner is not shared by both lips");
    }
}

fn weld(m: &MeshData) -> Vec<u32> {
    let key = |p: [f32; 3]| p.map(|x| if x == 0.0 { 0u32 } else { x.to_bits() });
    let mut ids: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    m.positions
        .iter()
        .map(|p| {
            let n = ids.len() as u32;
            *ids.entry(key(*p)).or_insert(n)
        })
        .collect()
}

#[test]
fn stitched_mesh_is_one_closed_manifold_plus_parts() {
    let (m, s) = mesh_a();
    assert!(s.diagnostics.iter().all(|d| d.code != "mesh.head_cage_fallback"), "{:?}", s.diagnostics);
    assert_eq!(m.topology.as_deref(), Some(CAGE_ID));
    let r = validate_mesh(m);
    let errors: Vec<&str> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| d.code.as_str()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((r.boundary_edges, r.non_manifold_edges, r.non_manifold_vertices, r.inconsistent_winding), (0, 0, 0, 0));
    assert_eq!(r.connected_components as usize, 1 + m.parts.len());
    // The eyeballs stay parts; no eyelid shells are emitted.
    assert_eq!(m.parts.iter().filter(|p| p.name.ends_with("eye.left") || p.name.ends_with("eye.right")).count(), 2);
    assert!(m.parts.iter().all(|p| !p.name.contains("lid")));
    // The cage group lists every level-2 head vertex.
    assert_eq!(m.groups["cage"].len(), cage_a().positions.len());
    for zone in ["eyelid", "lips", "nose", "muzzle", "face", "crown", "mouth"] {
        assert!(m.zone_names.iter().any(|z| z == zone), "zone {zone} missing from {:?}", m.zone_names);
    }
}

fn normal(m: &MeshData, t: usize) -> Vec3 {
    let p = |k: usize| v(m.positions[m.indices[3 * t + k] as usize]);
    (p(1) - p(0)).cross(p(2) - p(0)).normalize_or_zero()
}

#[test]
fn neck_seam_has_no_sharp_crease() {
    let m = &mesh_a().0;
    let w = weld(m);
    let head: BTreeSet<u32> = m.groups["cage"].iter().map(|&(i, _)| w[i as usize]).collect();
    let nt = m.indices.len() / 3;
    let tri = |t: usize| [w[m.indices[3 * t] as usize], w[m.indices[3 * t + 1] as usize], w[m.indices[3 * t + 2] as usize]];
    // Seam triangles join head vertices to body vertices.
    let seam: Vec<usize> = (0..nt).filter(|&t| tri(t).iter().any(|x| head.contains(x)) && tri(t).iter().any(|x| !head.contains(x))).collect();
    assert!(seam.len() >= 40, "only {} seam triangles", seam.len());
    let near: BTreeSet<u32> = seam.iter().flat_map(|&t| tri(t)).collect();
    let mut edges: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    for t in 0..nt {
        let k = tri(t);
        if !k.iter().any(|x| near.contains(x)) {
            continue;
        }
        for e in 0..3 {
            let (a, b) = (k[e], k[(e + 1) % 3]);
            edges.entry((a.min(b), a.max(b))).or_default().push(t);
        }
    }
    let mut worst = 0.0f32;
    for ts in edges.values().filter(|ts| ts.len() == 2) {
        let c = normal(m, ts[0]).dot(normal(m, ts[1])).clamp(-1.0, 1.0);
        worst = worst.max(c.acos().to_degrees());
    }
    assert!(worst < 70.0, "dihedral of {worst} degrees at the neck seam");
}

#[test]
fn face_groups_are_bounded_and_mirrored() {
    let m = &mesh_a().0;
    let names = [
        "lid.upper.left",
        "lid.upper.right",
        "lid.lower.left",
        "lid.lower.right",
        "lip.upper",
        "lip.lower",
        "mouth_corner.left",
        "mouth_corner.right",
        "brow.left",
        "brow.right",
        "cheek.left",
        "cheek.right",
        "nose",
        "jaw",
        "ear_base.left",
        "ear_base.right",
    ];
    for name in names {
        let g = m.groups.get(name).unwrap_or_else(|| panic!("group {name} missing"));
        assert!(!g.is_empty(), "{name} is empty");
        assert!(g.iter().all(|&(i, w)| (i as usize) < m.vertex_count() && w > 0.0 && w <= 1.0), "{name}");
    }
    let summary = |name: &str| {
        let g = &m.groups[name];
        let total: f32 = g.iter().map(|w| w.1).sum();
        let c = g.iter().fold(Vec3::ZERO, |acc, &(i, w)| acc + v(m.positions[i as usize]) * w) / total;
        (total, c)
    };
    for base in ["lid.upper", "lid.lower", "mouth_corner", "brow", "cheek", "ear_base"] {
        let (tl, cl) = summary(&format!("{base}.left"));
        let (tr, cr) = summary(&format!("{base}.right"));
        assert!((tl - tr).abs() < 1.0e-3 * tl.max(1.0), "{base}: {tl} vs {tr}");
        assert!((cl.x + cr.x).abs() < 1.0e-4 && (cl.y - cr.y).abs() < 1.0e-4 && (cl.z - cr.z).abs() < 1.0e-4, "{base}: {cl:?} vs {cr:?}");
        assert!(cl.x > 0.0, "{base}.left is on the right");
    }
    // The jaw group drives the jaw region, which lies below the upper lip.
    let (_, jaw) = summary("jaw");
    let (_, upper) = summary("lip.upper");
    let head = g_index(m, "head");
    assert!(jaw.y < upper.y, "jaw centroid {jaw:?} above the upper lip {upper:?}");
    assert!(m.groups["cage"].iter().all(|&(i, _)| m.regions[i as usize] as usize == head));
}

fn g_index(m: &MeshData, id: &str) -> usize {
    m.region_names.iter().position(|n| n == id).expect("region")
}

#[test]
fn missing_landmarks_fall_back_to_the_implicit_head_with_a_warning() {
    let mut g = graph_a();
    g.landmarks.remove("mouth_corner.left");
    assert!(head_cage(&g, MeshQuality::Low).is_err());
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    let w = s.diagnostics.iter().find(|d| d.code == "mesh.head_cage_fallback").expect("fallback warning");
    assert_eq!(w.severity, Severity::Warning);
    assert_eq!(m.topology, None);
    assert!(m.groups.is_empty());
    let r = validate_mesh(&m);
    assert!(r.diagnostics.iter().all(|d| d.severity != Severity::Error), "{:?}", r.diagnostics);
}

#[test]
fn caged_synthesis_is_deterministic() {
    let again = synthesize_mesh(&graph_a(), MeshQuality::Low).expect("synthesis");
    assert_eq!(again.geometry_hash(), mesh_a().0.geometry_hash());
    assert_eq!(again, mesh_a().0);
}

// ------------------------------------------------------------ face blend shapes

/// Names the emotions write into `Pose.morphs` (ontogen-animation, emotion.rs).
const EMOTION_MORPHS: [&str; 16] = [
    "brow_up.left",
    "brow_up.right",
    "smile",
    "squint.left",
    "squint.right",
    "wide.left",
    "wide.right",
    "snarl",
    "sneer.left",
    "sneer.right",
    "brow_down.left",
    "brow_down.right",
    "blink.left",
    "blink.right",
    "jaw_open",
    "cheek_puff",
];

fn morph<'a>(m: &'a MeshData, name: &str) -> &'a thrum_gen_core::MorphTarget {
    m.morphs.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("morph {name} missing"))
}

/// Positions with a morph applied at weight 1.
fn morphed(m: &MeshData, name: &str) -> Vec<Vec3> {
    let mut p: Vec<Vec3> = m.positions.iter().map(|q| v(*q)).collect();
    let t = morph(m, name);
    for (i, d) in t.indices.iter().zip(t.d_pos.iter()) {
        p[*i as usize] += v(*d);
    }
    p
}

#[test]
fn every_face_shape_exists_and_moves_something() {
    let m = &mesh_a().0;
    let names: Vec<&str> = m.morphs.iter().map(|t| t.name.as_str()).collect();
    for want in [
        "blink.left",
        "blink.right",
        "squint.left",
        "squint.right",
        "wide.left",
        "wide.right",
        "brow_up.left",
        "brow_up.right",
        "brow_down.left",
        "brow_down.right",
        "jaw_open",
        "smile",
        "frown",
        "snarl",
        "pucker",
        "cheek_puff",
    ]
    .iter()
    .chain(EMOTION_MORPHS.iter())
    {
        assert!(names.contains(want), "{want} missing from {names:?}");
    }
    for t in &m.morphs {
        assert!(!t.indices.is_empty(), "{} is empty", t.name);
        assert_eq!((t.indices.len(), t.d_pos.len(), t.d_nrm.len()), (t.indices.len(), t.indices.len(), t.indices.len()));
        assert!(t.indices.windows(2).all(|w| w[0] < w[1]), "{} indices are not sorted", t.name);
        assert!(t.indices.iter().all(|&i| (i as usize) < m.vertex_count()));
        // Shapes act on the head only.
        let head: BTreeSet<u32> = m.groups["cage"].iter().map(|x| x.0).collect();
        assert!(t.indices.iter().all(|i| head.contains(i)), "{} moves a vertex outside the head", t.name);
        let largest = t.d_pos.iter().map(|d| v(*d).length()).fold(0.0f32, f32::max);
        assert!(largest > 1.0e-4, "{} barely moves ({largest})", t.name);
    }
    assert_eq!(names, thrum_gen_mesh::morph_names().iter().map(|s| s.as_str()).collect::<Vec<_>>());
}

#[test]
fn blink_closes_the_lids_over_the_eyeball_without_entering_it() {
    let (g, m) = (graph_a(), &mesh_a().0);
    for (side, (c, rad)) in ["left", "right"].iter().zip(eye_centers(&g)) {
        // eye_centers lists the left eye first.
        let rim = |lid: &str| -> Vec<u32> {
            m.groups[&format!("lid.{lid}.{side}")]
                .iter()
                .filter(|&&(i, w)| w >= 0.99 && (v(m.positions[i as usize]) - c).length() < 1.03 * rad)
                .map(|x| x.0)
                .collect()
        };
        let (upper, lower) = (rim("upper"), rim("lower"));
        assert!(upper.len() >= 3 && lower.len() >= 3, "{side}: {} upper and {} lower rim vertices", upper.len(), lower.len());
        let gap = |p: &[Vec3]| {
            upper.iter().flat_map(|&a| lower.iter().map(move |&b| (a, b))).map(|(a, b)| (p[a as usize] - p[b as usize]).length()).fold(f32::INFINITY, f32::min)
        };
        let rest: Vec<Vec3> = m.positions.iter().map(|q| v(*q)).collect();
        let closed = morphed(m, &format!("blink.{side}"));
        assert!(gap(&rest) > 0.6 * rad, "{side}: the eye is not open at rest ({})", gap(&rest) / rad);
        assert!(gap(&closed) < 0.25 * rad, "{side}: blink leaves a gap of {} eye radii", gap(&closed) / rad);
        // Nothing of the head ends inside either eyeball, for any shape.
        for t in &m.morphs {
            let p = morphed(m, &t.name);
            for (ec, er) in eye_centers(&g) {
                let inside = m.groups["cage"].iter().map(|&(i, _)| (p[i as usize] - ec).length() / er).fold(f32::INFINITY, f32::min);
                assert!(inside > 0.999, "{}: a vertex ends inside an eyeball ({inside})", t.name);
            }
        }
    }
}

#[test]
fn left_and_right_shapes_are_mirror_images() {
    let m = &mesh_a().0;
    let head: Vec<u32> = m.groups["cage"].iter().map(|x| x.0).collect();
    let mirror_of = |i: u32| -> Option<u32> {
        let p = v(m.positions[i as usize]);
        let q = Vec3::new(-p.x, p.y, p.z);
        // The nearest vertex to the mirrored position (vertices crowd near the mouth corner).
        head.iter()
            .copied()
            .map(|j| ((v(m.positions[j as usize]) - q).length(), j))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .filter(|(d, _)| *d < 1.0e-4)
            .map(|(_, j)| j)
    };
    for base in ["blink", "squint", "wide", "brow_up", "brow_down", "sneer"] {
        let (l, r) = (morph(m, &format!("{base}.left")), morph(m, &format!("{base}.right")));
        let right: BTreeMap<u32, Vec3> = r.indices.iter().zip(r.d_pos.iter()).map(|(i, d)| (*i, v(*d))).collect();
        let mut checked = 0;
        for (i, d) in l.indices.iter().zip(l.d_pos.iter()) {
            let d = v(*d);
            if d.length() < 1.0e-5 {
                continue;
            }
            let j = mirror_of(*i).unwrap_or_else(|| panic!("{base}: vertex {i} has no mirror"));
            let e = right.get(&j).copied().unwrap_or(Vec3::ZERO);
            assert!((Vec3::new(-d.x, d.y, d.z) - e).length() < 1.0e-4, "{base}: vertex {i} moves {d:?}, its mirror {j} moves {e:?}");
            checked += 1;
        }
        assert!(checked > 0, "{base}.left moves nothing");
        // A one-sided shape keeps to its side.
        let lx: f32 = l.indices.iter().zip(l.d_pos.iter()).map(|(i, d)| m.positions[*i as usize][0] * v(*d).length()).sum();
        assert!(lx > 0.0, "{base}.left acts mostly on the right side");
    }
}

#[test]
fn shape_names_do_not_depend_on_the_individual() {
    let b = synthesize_mesh(&graph_b(), MeshQuality::Low).expect("synthesis");
    let names = |m: &MeshData| m.morphs.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&mesh_a().0), names(&b));
    assert!(!b.morphs.is_empty());
}
