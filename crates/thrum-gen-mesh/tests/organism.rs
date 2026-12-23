//! Organism-model surface features on graphs built from the fixtures: shaped
//! sections, bridge masses, tissue-dependent edges, art softness, pocket
//! filling, analytic parts, per-vertex tissue, zone and flow, and the
//! parallel-transported UV seam.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use thrum_gen_core::fixtures::{biped_graph, quadruped_graph};
use thrum_gen_core::{AnatomyGraph, Blob, MassBinding, MeshData, MeshQuality, Part, PartKind, SectionShape, Segment, Severity, Tissue};
use thrum_gen_mesh::{eyelid_closing_angle, field_distance, synthesize_mesh, synthesize_mesh_with_stats, validate_mesh, ChartKind, MeshField};

type V = [f32; 3];

const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
const EYE_CENTER: V = [0.06, 0.545, 0.43];
const EYE_RADIUS: f32 = 0.012;
/// Eye frame: gaze +Y along the creature's forward, +Z up, X = Y × Z.
const EYE_AXES: [[f32; 3]; 3] = [[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V, s: f32) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: V) -> f32 {
    dot(a, a).sqrt()
}
fn lerp3(a: V, b: V, t: f32) -> V {
    add(a, scale(sub(b, a), t))
}

fn mass(name: &str, segment: u32, center: V, radii: V, blend: f32, tissue: Tissue, bind2: Option<(&str, u32)>) -> Blob {
    Blob {
        name: name.into(),
        segment,
        center,
        radii,
        axes: IDENTITY,
        blend,
        subtract: false,
        tissue,
        zone: String::new(),
        bind2: bind2.map(|(node, segment)| MassBinding { node: node.into(), segment, weight: 0.5 }),
    }
}

fn errors(m: &MeshData) -> Vec<String> {
    validate_mesh(m).diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| format!("{}: {}", d.code, d.message)).collect()
}

fn assert_valid(name: &str, m: &MeshData) {
    let r = validate_mesh(m);
    let e = errors(m);
    assert!(e.is_empty(), "{name}: {e:?}");
    assert_eq!(r.connected_components as usize, m.parts.len() + 1, "{name}");
    assert!(r.volume > 0.0, "{name}: volume {}", r.volume);
}

// ------------------------------------------------------------ shaped sections

fn keel() -> SectionShape {
    SectionShape { dorsal: 1.0, ventral: 1.5, square: 0.0, pinch_top: 0.6, pinch_bottom: 0.6 }
}

fn torso_vertices(m: &MeshData) -> Vec<V> {
    m.positions.iter().zip(m.regions.iter()).filter(|(_, r)| **r == 0).map(|(p, _)| *p).collect()
}

/// Widest |x| of the torso's mid-body vertices within 5 cm of its top.
fn top_width(m: &MeshData) -> f32 {
    let mid: Vec<V> = torso_vertices(m).into_iter().filter(|p| p[2].abs() < 0.08).collect();
    let top = mid.iter().map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max);
    mid.iter().filter(|p| p[1] > top - 0.05).map(|p| p[0].abs()).fold(0.0f32, f32::max)
}

#[test]
fn keeled_chest_is_deeper_and_narrower_on_top() {
    let base = quadruped_graph(1.0);
    let mut g = base.clone();
    for s in g.nodes[0].segments.iter_mut() {
        s.shape_start = keel();
        s.shape_end = keel();
    }
    let m0 = synthesize_mesh(&base, MeshQuality::Medium).expect("default shapes");
    let m1 = synthesize_mesh(&g, MeshQuality::Medium).expect("keeled shapes");
    assert_valid("keeled chest", &m1);
    let low = |m: &MeshData| torso_vertices(m).iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
    // Ventral 1.5 lowers the bottom of the 0.135 m chest by about 7 cm.
    assert!(low(&m1) < low(&m0) - 0.03, "lowest torso vertex {} -> {}", low(&m0), low(&m1));
    let (w0, w1) = (top_width(&m0), top_width(&m1));
    assert!(w1 < 0.85 * w0, "top width {w0} -> {w1}");
}

// ------------------------------------------------------------ masses

fn shoulder_graph(bridge: bool) -> AnatomyGraph {
    let mut g = quadruped_graph(1.0);
    let bind = if bridge { Some(("leg.front.left", 0)) } else { None };
    g.nodes[0].blobs.push(mass("shoulder.left", 2, [0.10, 0.27, 0.16], [0.05, 0.07, 0.05], 0.03, Tissue::Muscle, bind));
    g
}

#[test]
fn shoulder_bridge_fuses_trunk_and_limb() {
    let g = shoulder_graph(true);
    let plain = quadruped_graph(1.0);
    // From inside the trunk above the shoulder, down and out into the limb.
    let (p0, p1) = ([0.10, 0.36, 0.16], [0.1165, 0.234, 0.1625]);
    for k in 0..=40 {
        let p = lerp3(p0, p1, k as f32 / 40.0);
        let d = field_distance(&g, p);
        assert!(d < 0.0, "gap at {p:?}: field {d}");
    }
    let mid = lerp3(p0, p1, 0.5);
    assert!(field_distance(&g, mid) < field_distance(&plain, mid) - 0.005);

    // The bridge is part of the limb's own field too, not only the trunk's.
    let leg = g.node_index("leg.front.left").expect("leg");
    let lateral = [0.135, 0.27, 0.16];
    assert!(MeshField::exact(&g).node_distance(leg, lateral) < 0.0);
    assert!(MeshField::exact(&shoulder_graph(false)).node_distance(leg, lateral) > 0.0);

    let m = synthesize_mesh(&g, MeshQuality::Low).expect("synthesis");
    assert_valid("shoulder bridge", &m);
}

fn hump(tissue: Tissue) -> AnatomyGraph {
    let mut g = quadruped_graph(1.0);
    g.nodes[0].blobs.push(mass("hump", 1, [0.0, 0.46, 0.0], [0.05, 0.04, 0.06], 0.03, tissue, None));
    g
}

#[test]
fn hard_tissue_keeps_a_crisper_junction_than_soft() {
    let soft = MeshField::exact(&hump(Tissue::Soft));
    let hard = MeshField::exact(&hump(Tissue::Keratin));
    let mut lowest = 0.0f32;
    for i in 0..=30 {
        for j in 0..=25 {
            let p = [i as f32 * 0.004, 0.42 + j as f32 * 0.004, 0.0];
            let d = soft.distance(p) - hard.distance(p);
            // A wider fillet only ever adds material.
            assert!(d <= 1.0e-6, "{p:?}: soft {} hard {}", soft.distance(p), hard.distance(p));
            lowest = lowest.min(d);
        }
    }
    assert!(lowest < -0.003, "the fillets differ by at most {lowest}");
}

#[test]
fn art_softness_widens_junction_fillets() {
    let field = |s: f32| {
        let mut g = quadruped_graph(1.0);
        g.art.insert("form.softness".into(), s);
        MeshField::exact(&g)
    };
    let (tight, soft) = (field(0.5), field(1.5));
    let mut lowest = 0.0f32;
    for i in 0..=30 {
        for j in 0..=45 {
            let p = [0.04 + i as f32 * 0.004, 0.18 + j as f32 * 0.004, 0.17];
            let d = soft.distance(p) - tight.distance(p);
            assert!(d <= 1.0e-6, "{p:?}: softness 1.5 gives {} vs {}", soft.distance(p), tight.distance(p));
            lowest = lowest.min(d);
        }
    }
    assert!(lowest < -0.003, "the shoulder fillets differ by at most {lowest}");
}

// ------------------------------------------------------------ cavities

#[test]
fn enclosed_pocket_is_filled_instead_of_meshed() {
    let mut g = quadruped_graph(1.0);
    let c = [0.0, 0.335, 0.0];
    let mut void = mass("void", 1, c, [0.04, 0.04, 0.04], 0.01, Tissue::Soft, None);
    void.subtract = true;
    g.nodes[0].blobs.push(void);
    // The field really has a sealed pocket in the trunk.
    assert!(field_distance(&g, c) > 0.0);
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert!(s.filled_pocket_samples > 0);
    assert_eq!(s.dropped_components, 0);
    assert_valid("pocket", &m);
    assert!(m.positions.iter().all(|p| len(sub(*p, c)) > 0.06));
}

// ------------------------------------------------------------ parts

#[allow(clippy::too_many_arguments)]
fn part(name: &str, kind: PartKind, segment: u32, center: V, axes: [[f32; 3]; 3], size: V, tissue: Tissue, params: [f32; 4]) -> Part {
    Part {
        design: String::new(),
        path: Vec::new(),
        sections: Vec::new(),
        profile: Vec::new(),
        name: name.into(),
        kind,
        segment,
        center,
        axes,
        size,
        tissue,
        zone: String::new(),
        params,
    }
}

fn parts_graph() -> AnatomyGraph {
    let mut g = quadruped_graph(1.0);
    let head = g.node_index("head").expect("head");
    let r = [EYE_RADIUS; 3];
    let eye = &mut g.nodes[head].parts;
    eye.push(part("eye.left", PartKind::Eyeball, 0, EYE_CENTER, EYE_AXES, r, Tissue::Eye, [0.7, 0.35, 0.0, 0.0]));
    eye.push(part("lid.upper.left", PartKind::EyelidUpper, 0, EYE_CENTER, EYE_AXES, r, Tissue::Soft, [0.3, 1.4, 0.0, 0.0]));
    eye.push(part("lid.lower.left", PartKind::EyelidLower, 0, EYE_CENTER, EYE_AXES, r, Tissue::Soft, [0.2, 1.0, 0.0, 0.0]));
    let n = (0.3f32 * 0.3 + 0.95 * 0.95).sqrt();
    let claw_axes = [[-1.0, 0.0, 0.0], [0.0, -0.3 / n, 0.95 / n], [0.0, 0.95 / n, 0.3 / n]];
    let front = g.node_index("leg.front.left").expect("leg");
    for k in 0..4 {
        let c = [0.075 + 0.01 * k as f32, 0.01, 0.215];
        g.nodes[front].parts.push(part(&format!("claw.{k}"), PartKind::Claw, 2, c, claw_axes, [0.003, 0.01, 0.004], Tissue::Keratin, [0.6, 0.0, 0.0, 0.0]));
    }
    let hind = g.node_index("leg.hind.left").expect("leg");
    let hoof_axes = [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]];
    g.nodes[hind].parts.push(part("hoof", PartKind::Hoof, 2, [0.092, 0.015, -0.15], hoof_axes, [0.025, 0.012, 0.025], Tissue::Keratin, [0.0; 4]));
    g
}

fn parts_mesh() -> &'static MeshData {
    static MESH: OnceLock<MeshData> = OnceLock::new();
    MESH.get_or_init(|| synthesize_mesh(&parts_graph(), MeshQuality::Low).expect("synthesis with parts"))
}

fn weld_key(p: V) -> [u32; 3] {
    let k = |v: f32| if v == 0.0 { 0u32 } else { v.to_bits() };
    [k(p[0]), k(p[1]), k(p[2])]
}

#[test]
fn parts_are_closed_outward_components_with_exact_ranges() {
    let m = parts_mesh();
    let names: Vec<&str> = m.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "head:eye.left",
            "head:lid.upper.left",
            "head:lid.lower.left",
            "leg.front.left:claw.0",
            "leg.front.left:claw.1",
            "leg.front.left:claw.2",
            "leg.front.left:claw.3",
            "leg.hind.left:hoof"
        ]
    );
    let bones: Vec<&str> = m.parts.iter().map(|p| p.bone.as_str()).collect();
    assert_eq!(bones[..3], ["head/skull"; 3]);
    assert_eq!(bones[3..7], ["leg.front.left/foot"; 4]);
    assert_eq!(bones[7], "leg.hind.left/foot");
    assert_valid("parts", m);
    assert_eq!(validate_mesh(m).connected_components, 9);

    // Ranges are contiguous after the surface and cover exactly the part vertices and triangles.
    let surface_end = m.parts[0].first_vertex as usize;
    let mut next_v = surface_end;
    let mut next_i = m.parts[0].first_index as usize;
    assert!(m.indices[..next_i].iter().all(|&i| (i as usize) < surface_end));
    for p in &m.parts {
        assert_eq!((p.first_vertex as usize, p.first_index as usize), (next_v, next_i), "{}", p.name);
        let (v0, v1) = (next_v, next_v + p.vertex_count as usize);
        next_v = v1;
        next_i += p.index_count as usize;
        let idx = &m.indices[p.first_index as usize..next_i];
        assert!(idx.iter().all(|&i| (v0..v1).contains(&(i as usize))), "{}", p.name);

        // Closed and consistently wound: every welded directed edge has its reverse exactly once.
        let mut ids: BTreeMap<[u32; 3], u32> = BTreeMap::new();
        let mut weld = |v: u32| {
            let n = ids.len() as u32;
            *ids.entry(weld_key(m.positions[v as usize])).or_insert(n)
        };
        let mut directed: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        let mut volume = 0.0f64;
        let c = m.positions[v0];
        for t in idx.chunks_exact(3) {
            let w = [weld(t[0]), weld(t[1]), weld(t[2])];
            for e in 0..3 {
                *directed.entry((w[e], w[(e + 1) % 3])).or_insert(0) += 1;
            }
            let q = |k: usize| sub(m.positions[t[k] as usize], c);
            volume += dot(q(0), cross(q(1), q(2))) as f64 / 6.0;
        }
        for (&(a, b), &count) in &directed {
            assert_eq!(count, 1, "{}: edge used twice in one direction", p.name);
            assert_eq!(directed.get(&(b, a)), Some(&1), "{}: open edge", p.name);
        }
        assert!(volume > 0.0, "{}: volume {volume}", p.name);
    }
    assert_eq!(next_v, m.vertex_count());
    assert_eq!(next_i, m.indices.len());
}

#[test]
fn iris_and_pupil_zones_surround_the_forward_pole() {
    let m = parts_mesh();
    let zone = |name: &str| m.zone_names.iter().position(|z| z == name).unwrap_or_else(|| panic!("zone {name}")) as u16;
    let (iris, pupil, eye) = (zone("iris"), zone("pupil"), zone("eye"));
    let ball = &m.parts[0];
    let range = ball.first_vertex as usize..(ball.first_vertex + ball.vertex_count) as usize;
    let forward = EYE_AXES[1];
    let mut counts = [0usize; 3];
    for v in 0..m.vertex_count() {
        let z = m.zones[v];
        if z != iris && z != pupil {
            continue;
        }
        assert!(range.contains(&v), "vertex {v} outside the eyeball has zone {}", m.zone_names[z as usize]);
        let cos = dot(sub(m.positions[v], EYE_CENTER), forward) / EYE_RADIUS;
        let radius: f32 = if z == pupil { 0.35 } else { 0.7 };
        assert!(cos >= (1.0 - radius * radius).sqrt() - 1.0e-3, "vertex {v} at cos {cos}");
        counts[(z == pupil) as usize] += 1;
    }
    counts[2] = range.clone().filter(|&v| m.zones[v] == eye).count();
    assert!(counts.iter().all(|&c| c > 0), "{counts:?}");
}

/// Segment `p`→`q` against a triangle, edges included.
fn segment_hits(p: V, q: V, t: [V; 3]) -> bool {
    let d = sub(q, p);
    let e1 = sub(t[1], t[0]);
    let e2 = sub(t[2], t[0]);
    let h = cross(d, e2);
    let det = dot(e1, h);
    if det.abs() < 1.0e-14 {
        return false;
    }
    let s = sub(p, t[0]);
    let u = dot(s, h) / det;
    let qv = cross(s, e1);
    let v = dot(d, qv) / det;
    let w = dot(e2, qv) / det;
    u >= -1.0e-6 && v >= -1.0e-6 && u + v <= 1.0 + 1.0e-6 && (0.0..=1.0).contains(&w)
}

fn rotate(p: V, axis: V, angle: f32) -> V {
    let k = scale(axis, 1.0 / len(axis));
    let (s, c) = angle.sin_cos();
    add(add(scale(p, c), scale(cross(k, p), s)), scale(k, dot(k, p) * (1.0 - c)))
}

#[test]
fn closing_rotation_brings_each_lid_over_the_forward_pole() {
    let g = parts_graph();
    let m = parts_mesh();
    let head = g.node("head").expect("head");
    let gaze_end = add(EYE_CENTER, scale(EYE_AXES[1], 2.5 * EYE_RADIUS));
    for name in ["lid.upper.left", "lid.lower.left"] {
        let def = head.parts.iter().find(|p| p.name == name).expect("lid");
        let mp = m.parts.iter().find(|p| p.name == format!("head:{name}")).expect("mesh part");
        let idx = &m.indices[mp.first_index as usize..(mp.first_index + mp.index_count) as usize];
        let tris: Vec<[V; 3]> = idx.chunks_exact(3).map(|t| [m.positions[t[0] as usize], m.positions[t[1] as usize], m.positions[t[2] as usize]]).collect();
        // The lid clears the eyeball everywhere.
        for t in &tris {
            for p in t {
                assert!(len(sub(*p, EYE_CENTER)) > 1.03 * EYE_RADIUS, "{name}: vertex {p:?}");
            }
        }
        assert!(!tris.iter().any(|t| segment_hits(EYE_CENTER, gaze_end, *t)), "{name} covers the pupil at rest");
        let angle = eyelid_closing_angle(def);
        assert!(angle.abs() > 0.5, "{name}: closing angle {angle}");
        let closed: Vec<[V; 3]> = tris.iter().map(|t| t.map(|p| add(EYE_CENTER, rotate(sub(p, EYE_CENTER), def.axes[0], angle)))).collect();
        assert!(closed.iter().any(|t| segment_hits(EYE_CENTER, gaze_end, *t)), "{name} does not close over the pupil");
    }
}

#[test]
fn tissue_zone_and_flow_cover_every_vertex() {
    let m = parts_mesh();
    let n = m.vertex_count();
    assert_eq!((m.tissue.len(), m.zones.len(), m.flow.len()), (n, n, n));
    assert!(m.zones.iter().all(|&z| (z as usize) < m.zone_names.len()));
    assert!(m.zone_names.windows(2).all(|w| w[0] < w[1]), "{:?}", m.zone_names);
    for v in 0..n {
        let f = m.flow[v];
        assert!((len(f) - 1.0).abs() < 1.0e-3, "vertex {v}: flow length {}", len(f));
        assert!(dot(f, m.normals[v]).abs() < 0.2, "vertex {v}: flow not tangent");
    }
    // Parts carry their own tissue; the default surface is soft tissue.
    let claw = &m.parts[3];
    let claws = claw.first_vertex as usize..(m.parts[6].first_vertex + m.parts[6].vertex_count) as usize;
    assert!(m.tissue[claws].iter().all(|&t| t == Tissue::Keratin.index()));
    let surface = m.parts[0].first_vertex as usize;
    assert!(m.tissue[..surface].iter().all(|&t| t == Tissue::Soft.index()));
    // Default zones come from the node kind.
    let torso_zone = m.zone_names.iter().position(|z| z == "flank").expect("flank") as u16;
    assert!((0..surface).filter(|&v| m.regions[v] == 0).all(|v| m.zones[v] == torso_zone));

    // On the tail the flow runs along the chain, root to tip.
    let g = quadruped_graph(1.0);
    let tail = g.node_index("tail").expect("tail") as u16;
    let chain = sub([0.0, 0.27, -0.52], [0.0, 0.37, -0.24]);
    let mut along = 0;
    let mut total = 0;
    for v in 0..surface {
        if m.regions[v] == tail && (0.4..0.85).contains(&m.region_t[v]) {
            total += 1;
            if dot(m.flow[v], chain) / len(chain) > 0.5 {
                along += 1;
            }
        }
    }
    assert!(total > 10 && along as f32 >= 0.95 * total as f32, "{along} of {total}");
}

#[test]
fn synthesis_with_parts_masses_and_shapes_is_deterministic() {
    let mut g = parts_graph();
    g.nodes[0].blobs.push(mass("shoulder.left", 2, [0.10, 0.27, 0.16], [0.05, 0.07, 0.05], 0.03, Tissue::Muscle, Some(("leg.front.left", 0))));
    for s in g.nodes[0].segments.iter_mut() {
        s.shape_end = keel();
    }
    let a = synthesize_mesh(&g, MeshQuality::Low).expect("synthesis");
    let b = synthesize_mesh(&g, MeshQuality::Low).expect("synthesis");
    assert!(!a.tissue.is_empty() && !a.zones.is_empty() && !a.flow.is_empty() && !a.parts.is_empty());
    assert_eq!(a.geometry_hash(), b.geometry_hash());
    assert_eq!(a, b);
    assert_ne!(a.geometry_hash(), parts_mesh().geometry_hash());
}

// ------------------------------------------------------------ UV seam

#[test]
fn bent_chain_crossing_the_seam_threshold_keeps_one_cylindrical_chart() {
    // An elder biped's stooped spine: 51° at the pelvis, 88° at the shoulders. The underside seam
    // used to switch to the back where the spine passes 72.5°.
    let mut g = biped_graph();
    g.nodes.truncate(1);
    let pts: [V; 5] = [[0.0, 0.40, 0.0], [0.0, 0.50, 0.08], [0.0, 0.62, 0.13], [0.0, 0.75, 0.15], [0.0, 0.88, 0.155]];
    let proto = g.nodes[0].segments[0].clone();
    g.nodes[0].segments = (0..4)
        .map(|i| Segment { id: format!("torso/s{i}"), start: pts[i], end: pts[i + 1], radii_start: [0.08, 0.07], radii_end: [0.08, 0.07], ..proto.clone() })
        .collect();
    g.nodes[0].anchors.clear();
    g.bounds_min = [-0.08, 0.32, -0.08];
    g.bounds_max = [0.08, 0.96, 0.235];
    let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert_valid("bent chain", &m);
    let cylindrical = s.charts.iter().filter(|c| c.node == 0 && c.kind == ChartKind::Cylindrical).count();
    assert_eq!(cylindrical, 1);
    let mut mid = 0;
    for t in m.indices.chunks_exact(3) {
        if t.iter().all(|&v| (0.1..=0.9).contains(&m.region_t[v as usize])) {
            mid += 1;
            let c = s.vertex_chart[t[0] as usize] as usize;
            assert_eq!(s.charts[c].kind, ChartKind::Cylindrical, "mid-chain triangle {t:?} in a {:?} chart", s.charts[c].kind);
        }
    }
    assert!(mid > 100, "{mid} mid-chain triangles");
}
