//! Synthesis of real compiled anatomy: the example species compiled by
//! `thrum-gen-anatomy` for every archetype of their shape language. These are the
//! graphs the pipeline meshes, with landmarks, eyeballs, lofted ears, horns and
//! crests, tufts, ruffs and manes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::{
    fx, AnatomyGraph, ArtDirection, DevelopmentState, FeatureActivation, Fx, MeshData, MeshQuality, PartKind, Phenotype, Severity, SpeciesDefinition,
};
use thrum_gen_mesh::{body_cage, morph_names, surface_intersections, synthesize_mesh_with_stats, validate_mesh, MeshField, MeshStats, BODY_ID, CAGE_ID};

fn species(name: &str) -> SpeciesDefinition {
    let text = match name {
        "quadruped" => include_str!("../../../assets/gen/species/quadruped.json"),
        _ => include_str!("../../../assets/gen/species/biped.json"),
    };
    serde_json::from_str(text).expect("species parses")
}

fn storybook() -> ArtDirection {
    serde_json::from_str(include_str!("../../../assets/gen/art/default.json")).expect("art direction parses")
}

/// Expression environment of one test creature: traits (default mid-range), shape axes,
/// growth and the milestone features growth implies.
struct Env {
    traits: BTreeMap<String, Fx>,
    shape: BTreeMap<String, Fx>,
    growth: Fx,
    features: BTreeSet<String>,
    phenotype: Phenotype,
}

impl Env {
    fn lookup(&self, name: &str) -> Option<Fx> {
        if let Some(axis) = name.strip_prefix("trait.shape.").or_else(|| name.strip_prefix("shape.")) {
            return self.shape.get(axis).copied();
        }
        if let Some(t) = name.strip_prefix("trait.") {
            return self.traits.get(t).copied();
        }
        if let Some(p) = name.strip_prefix("p.") {
            return self.phenotype.get(p).copied();
        }
        if name.starts_with("adapt.") {
            return Some(Fx::ZERO);
        }
        if let Some(f) = name.strip_prefix("feature.") {
            return Some(if self.features.contains(f) { Fx::ONE } else { Fx::ZERO });
        }
        if ["cond.", "temp.", "injury.", "stage.", "social.", "skill."].iter().any(|p| name.starts_with(p)) {
            return Some(Fx::ZERO);
        }
        match name {
            "growth" | "age" => Some(self.growth),
            "elder" => Some(Fx::ZERO),
            "nutrition" => Some(Fx::ONE),
            _ => None,
        }
    }
}

fn compile(sp: &SpeciesDefinition, shape: &BTreeMap<String, f64>, traits: &BTreeMap<String, f64>, growth: f64, extra: &[&str]) -> AnatomyGraph {
    let mut t: BTreeMap<String, Fx> = sp.traits.iter().map(|(k, d)| (k.clone(), Fx::lerp(d.min, d.max, Fx::HALF))).collect();
    for (k, v) in traits {
        t.insert(k.clone(), fx(*v));
    }
    let mut features: BTreeSet<String> = extra.iter().map(|s| s.to_string()).collect();
    for (id, from) in [("weaning", 0.15), ("puberty", 0.6), ("maturity", 0.95)] {
        if growth >= from && sp.features.iter().any(|f| f.id == id) {
            features.insert(id.to_string());
        }
    }
    let mut e = Env { traits: t, shape: shape.iter().map(|(k, v)| (k.clone(), fx(*v))).collect(), growth: fx(growth), features, phenotype: Phenotype::new() };
    for p in &sp.phenotype {
        let v = eval_str(&p.expr, &|n| e.lookup(n)).unwrap_or_else(|err| panic!("phenotype `{}`: {err}", p.id));
        e.phenotype.insert(p.id.clone(), v.clamp(p.min, p.max));
    }
    let mut state = DevelopmentState::default();
    for f in &e.features {
        state.features.insert(f.clone(), FeatureActivation { tick: 0, event_id: format!("ev-{f}") });
    }
    compile_anatomy(sp, &e.phenotype, &|n| e.lookup(n), &state, &storybook()).unwrap_or_else(|err| panic!("{} {shape:?}: {err} {:?}", sp.id, err.diagnostics))
}

/// Shape-language values of every family of the species.
fn families(sp: &SpeciesDefinition) -> Vec<(String, BTreeMap<String, f64>)> {
    let lang = sp.shape_language.as_ref().expect("species declares a shape language");
    lang.families.iter().map(|f| (f.id.clone(), lang.axes.iter().map(|a| (a.clone(), f.values.get(a).map_or(0.5, |v| v.to_f64()))).collect())).collect()
}

/// One adult per archetype of each species (the lowest quality keeps the suite fast); the
/// first archetype also grows a crest, every one grows horns.
fn creatures() -> &'static Vec<(String, AnatomyGraph)> {
    static C: OnceLock<Vec<(String, AnatomyGraph)>> = OnceLock::new();
    C.get_or_init(|| {
        let mut out = Vec::new();
        for name in ["quadruped", "biped"] {
            let sp = species(name);
            for (k, (fam, shape)) in families(&sp).iter().enumerate() {
                let features: &[&str] = if k == 0 { &["horns", "crest"] } else { &["horns"] };
                out.push((format!("{name} {fam}"), compile(&sp, shape, &BTreeMap::new(), 1.0, features)));
            }
        }
        out
    })
}

fn meshes() -> &'static Vec<(String, MeshData, MeshStats)> {
    static M: OnceLock<Vec<(String, MeshData, MeshStats)>> = OnceLock::new();
    M.get_or_init(|| {
        creatures()
            .iter()
            .map(|(name, g)| {
                let (m, s) = synthesize_mesh_with_stats(g, MeshQuality::Low).unwrap_or_else(|e| panic!("{name}: {e}"));
                (name.clone(), m, s)
            })
            .collect()
    })
}

/// The head cage an archetype selects (`designs.head`), `head.v1` by default.
fn head_topology(g: &AnatomyGraph) -> &str {
    g.design.as_ref().and_then(|d| d.designs.get("head")).map_or(CAGE_ID, String::as_str)
}

#[test]
fn real_anatomy_heads_are_caged_without_fallback() {
    for ((name, g), (_, m, s)) in creatures().iter().zip(meshes().iter()) {
        let fallback: Vec<&str> = s.diagnostics.iter().filter(|d| d.code == "mesh.head_cage_fallback").map(|d| d.message.as_str()).collect();
        assert!(fallback.is_empty(), "{name}: {fallback:?}");
        // With a designed body form the head cage is joined to the body cage (unless the body
        // fell back to the field, which `real_anatomy_bodies_are_caged_without_fallback` reports).
        let caged = g.form.is_some() && s.diagnostics.iter().all(|d| d.code != "mesh.body_cage_fallback");
        // The head representation is the archetype's (`designs.head`): `face.round.v2` where it
        // names the face cage, else `head.v1`.
        let head_id = head_topology(g);
        let want = if caged { format!("{BODY_ID}+{head_id}") } else { head_id.to_string() };
        assert_eq!(m.topology.as_deref(), Some(want.as_str()), "{name}");
    }
}

// ------------------------------------------------------------ designed body (active once anatomy emits forms)

#[test]
fn real_anatomy_bodies_are_caged_without_fallback() {
    for ((name, g), (_, m, s)) in creatures().iter().zip(meshes().iter()) {
        if g.form.is_none() {
            continue;
        }
        let fallback: Vec<String> = s.diagnostics.iter().filter(|d| d.code.ends_with("_fallback")).map(|d| format!("{}: {}", d.code, d.message)).collect();
        assert!(fallback.is_empty(), "{name}: {fallback:?}");
        assert!(s.diagnostics.iter().all(|d| d.code != "mesh.body_form_missing"), "{name}");
        assert_eq!(m.topology.as_deref(), Some(format!("{BODY_ID}+{}", head_topology(g)).as_str()), "{name}");
        let c = body_cage(g, MeshQuality::Low).expect("body cage").expect("form");
        assert_eq!(c.cage.neck_ring, c.cage.head_neck_ring, "{name}: the trunk's last ring is the head's neck ring");
        assert!(!c.cage.neck_ring.is_empty(), "{name}");
    }
}

#[test]
#[ignore = "WG-4623: small surface crossings remain on every archetype"]
fn real_anatomy_body_surfaces_do_not_intersect_themselves() {
    for ((name, g), (_, m, _)) in creatures().iter().zip(meshes().iter()) {
        if g.form.is_none() || !m.topology.as_deref().is_some_and(|t| t.starts_with(BODY_ID)) {
            continue;
        }
        let r = validate_mesh(m);
        let surface = r.diagnostics.iter().find(|d| d.code == "mesh.self_intersection_surface").map(|d| d.message.clone());
        if let Some(msg) = surface {
            let pairs = surface_intersections(m, 6);
            let at: Vec<String> = pairs.iter().map(|&(a, b)| format!("[{} | {}]", describe(g, m, a), describe(g, m, b))).collect();
            panic!("{name}: {msg} ({} pairs in all); first pairs: {}", r.self_intersections, at.join("; "));
        }
    }
}

/// Where a surface triangle lies: centroid, region, zone, the chain group it belongs to most and
/// the body-cage vertex that dominates its first vertex (ring, bridge, patch, cap or head).
fn describe(g: &AnatomyGraph, m: &MeshData, t: u32) -> String {
    let vs: Vec<usize> = (0..3).map(|k| m.indices[3 * t as usize + k] as usize).collect();
    let c = vs.iter().fold([0.0f32; 3], |a, &v| [a[0] + m.positions[v][0] / 3.0, a[1] + m.positions[v][1] / 3.0, a[2] + m.positions[v][2] / 3.0]);
    let v0 = vs[0];
    let region = m.region_names.get(m.regions[v0] as usize).cloned().unwrap_or_default();
    let zone = m.zone_names.get(m.zones[v0] as usize).cloned().unwrap_or_default();
    let chain = m
        .groups
        .iter()
        .filter(|(k, _)| k.starts_with("chain."))
        .filter_map(|(k, l)| l.iter().find(|x| x.0 as usize == v0).map(|x| (k.clone(), x.1)))
        .fold((String::new(), 0.0f32), |b, x| if x.1 > b.1 { x } else { b });
    let role = body_cage(g, MeshQuality::Low).ok().flatten().map_or("no cage".to_string(), |cg| {
        let bits = |p: [f32; 3]| (p[0].to_bits(), p[1].to_bits(), p[2].to_bits());
        let Some(k) = cg.positions.iter().position(|p| bits(*p) == bits(m.positions[v0])) else { return "not a cage vertex".into() };
        let (cv, w) = cg.stencils[k].iter().copied().fold((0u32, f32::MIN), |b, x| if x.1 > b.1 { x } else { b });
        let cage = &cg.cage;
        let mut role = if cv < cage.head_vertices { "head".to_string() } else { "end cap or closing ring".to_string() };
        for ch in &cage.chains {
            for (ri, ring) in ch.rings.iter().enumerate() {
                if ring.contains(&cv) {
                    role = format!("{} ring {ri}/{}", ch.id, ch.rings.len());
                }
            }
        }
        for j in &cage.junctions {
            if j.middle.contains(&cv) {
                role = format!("bridge middle of {}", j.chain);
            } else if j.patch.contains(&cv) {
                role = format!("opening of {}", j.chain);
            } else if j.root.contains(&cv) {
                role = format!("first ring of {}", j.chain);
            }
        }
        format!("{role} ({w:.2})")
    });
    format!("at {c:.3?}: {region}/{zone}, {} {:.2}, {role}", chain.0, chain.1)
}

/// Vertices and triangles of the continuous surface (everything before the first part).
fn surface_counts(m: &MeshData) -> (usize, usize) {
    let v = m.parts.iter().map(|p| p.first_vertex as usize).min().unwrap_or(m.positions.len());
    let i = m.parts.iter().map(|p| p.first_index as usize).min().unwrap_or(m.indices.len());
    (v, i / 3)
}

#[test]
fn real_anatomy_body_counts_depend_only_on_the_species() {
    type Counts = (usize, usize);
    let mut by_species: BTreeMap<String, Vec<(String, Counts)>> = BTreeMap::new();
    for ((name, g), (_, m, _)) in creatures().iter().zip(meshes().iter()) {
        if g.form.is_none() {
            continue;
        }
        // Counts are fixed per species and head representation: a face cage has its own topology.
        let species = format!("{} {}", name.split(' ').next().unwrap_or(""), head_topology(g));
        by_species.entry(species).or_default().push((name.clone(), surface_counts(m)));
    }
    for (species, list) in &by_species {
        for (name, counts) in list {
            assert_eq!(*counts, list[0].1, "{species}: {name} has a different surface than {}", list[0].0);
        }
    }
}

#[test]
fn real_anatomy_meshes_are_one_closed_body_plus_parts() {
    for (name, m, _) in meshes() {
        let r = validate_mesh(m);
        let errors: Vec<(&str, &str)> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| (d.code.as_str(), d.message.as_str())).collect();
        assert_eq!((r.boundary_edges, r.non_manifold_edges, r.non_manifold_vertices, r.inconsistent_winding), (0, 0, 0, 0), "{name}: {errors:?}");
        assert_eq!(r.connected_components as usize, 1 + m.parts.len(), "{name}: {errors:?}");
    }
}

#[test]
fn real_anatomy_carries_every_face_shape() {
    for (name, m, _) in meshes() {
        let have: Vec<&str> = m.morphs.iter().map(|t| t.name.as_str()).collect();
        let want = morph_names();
        assert_eq!(have, want.iter().map(|s| s.as_str()).collect::<Vec<_>>(), "{name}");
        for t in &m.morphs {
            assert!(!t.indices.is_empty(), "{name}: {} is empty", t.name);
        }
    }
}

#[test]
fn lofted_structures_are_parts_and_not_also_field_sheets() {
    let mut seen = 0;
    for ((name, g), (_, m, _)) in creatures().iter().zip(meshes().iter()) {
        // A node the designed body builds (the tail) has its loft replaced by the body cage; on
        // the field path the loft stays.
        let caged = m.topology.as_deref().is_some_and(|t| t.starts_with(BODY_ID));
        let built_by_body = |id: &str| caged && g.form.as_ref().is_some_and(|f| f.chains.iter().any(|c| c.parent.is_some() && c.nodes.iter().any(|n| n == id)));
        for (ni, node) in g.nodes.iter().enumerate() {
            if built_by_body(&node.id) {
                let lofts: Vec<String> = node.parts.iter().filter(|p| p.kind == PartKind::Loft).map(|p| format!("{}:{}", node.id, p.name)).collect();
                assert!(!m.parts.iter().any(|q| lofts.contains(&q.name)), "{name}: {} is built twice, by the body and by its loft", node.id);
                continue;
            }
            for p in node.parts.iter().filter(|p| p.kind == PartKind::Loft) {
                let full = format!("{}:{}", node.id, p.name);
                assert!(m.parts.iter().any(|q| q.name == full), "{name}: loft {full} was not tessellated");
                seen += 1;
                if p.params[3] > 0.5 {
                    // The node's own surface is gone: no grid vertex belongs to it.
                    let first_part = m.parts.iter().map(|q| q.first_vertex).min().unwrap_or(m.positions.len() as u32) as usize;
                    let cage: BTreeSet<u32> = m.groups.get("cage").map(|g| g.iter().map(|x| x.0).collect()).unwrap_or_default();
                    let grid = (0..first_part).filter(|&v| !cage.contains(&(v as u32)) && m.regions[v] as usize == ni).count();
                    assert_eq!(grid, 0, "{name}: {} still has {grid} field vertices", node.id);
                }
            }
        }
    }
    assert!(seen > 0, "the species emit lofts");
}

#[test]
fn foot_cages_stand_on_the_ground() {
    for ((name, g), (_, m, _)) in creatures().iter().zip(meshes().iter()) {
        for node in &g.nodes {
            // Toe lobes (design `toe`) stand on their paw's cage, not on the ground.
            for p in node.parts.iter().filter(|p| p.kind == PartKind::FootCage && p.design != "toe") {
                let full = format!("{}:{}", node.id, p.name);
                let mp = m.parts.iter().find(|q| q.name == full).expect("foot cage tessellated");
                let range = mp.first_vertex as usize..(mp.first_vertex + mp.vertex_count) as usize;
                let low = m.positions[range].iter().map(|q| q[1]).fold(f32::INFINITY, f32::min);
                assert!(low.abs() < 1.0e-5, "{name}: {full} lowest point at {low}");
            }
        }
    }
}

// ------------------------------------------------------------ mouth and muzzle

type P = [f32; 3];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: P, b: P) -> P {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: P, b: P) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: P) -> f32 {
    dot(a, a).sqrt()
}

/// Signed distance to the surface the mesh is built on: the field at the meshing quality, with
/// thin sections thickened to the grid's stability minimum (the exact field is thinner there).
fn surface_distance(g: &AnatomyGraph, p: P) -> f32 {
    MeshField::new(g, MeshQuality::Low).distance(p)
}

/// Height of vertex `v` over the surface of its neighbourhood: the mean of the vertices two edges
/// away, along the mean normal of the triangles around `v`; negative in a dimple.
fn local_offset(m: &MeshData, v: u32) -> f32 {
    let tris: Vec<[u32; 3]> = m.indices.chunks(3).map(|t| [t[0], t[1], t[2]]).collect();
    let ring = |set: &BTreeSet<u32>| -> BTreeSet<u32> { tris.iter().filter(|t| t.iter().any(|x| set.contains(x))).flat_map(|t| t.iter().copied()).collect() };
    let r1 = ring(&BTreeSet::from([v]));
    let r2: BTreeSet<u32> = ring(&r1).difference(&r1).copied().collect();
    let mut avg = [0.0f32; 3];
    for &u in &r2 {
        for (a, q) in avg.iter_mut().zip(m.positions[u as usize].iter()) {
            *a += q / r2.len() as f32;
        }
    }
    let mut n = [0.0f32; 3];
    for t in tris.iter().filter(|t| t.contains(&v)) {
        let c = tri_normal(&m.positions, t);
        for k in 0..3 {
            n[k] += c[k];
        }
    }
    let nl = len(n).max(1.0e-12);
    let d = sub(m.positions[v as usize], avg);
    (d[0] * n[0] + d[1] * n[1] + d[2] * n[2]) / nl
}

fn eye_radius(g: &AnatomyGraph) -> f32 {
    g.nodes.iter().flat_map(|n| n.parts.iter()).find(|p| p.kind == PartKind::Eyeball).map(|p| p.size[0]).expect("eyeball")
}

fn weights(m: &MeshData, group: &str) -> BTreeMap<u32, f32> {
    m.groups.get(group).map(|g| g.iter().copied().collect()).unwrap_or_default()
}

fn zone_vertices(m: &MeshData, zone: &str) -> Vec<u32> {
    let Some(z) = m.zone_names.iter().position(|n| n == zone) else { return Vec::new() };
    let head: BTreeSet<u32> = m.groups.get("cage").map(|g| g.iter().map(|x| x.0).collect()).unwrap_or_default();
    head.into_iter().filter(|&v| m.zones[v as usize] as usize == z).collect()
}

fn with_morph(m: &MeshData, name: &str) -> Vec<P> {
    let mut p = m.positions.clone();
    let t = m.morphs.iter().find(|t| t.name == name).expect("morph");
    for (i, d) in t.indices.iter().zip(t.d_pos.iter()) {
        let q = &mut p[*i as usize];
        *q = [q[0] + d[0], q[1] + d[1], q[2] + d[2]];
    }
    p
}

fn tri_normal(p: &[P], t: &[u32]) -> P {
    cross(sub(p[t[1] as usize], p[t[0] as usize]), sub(p[t[2] as usize], p[t[0] as usize]))
}

#[test]
fn mouth_corners_sit_on_the_head_surface() {
    for ((name, g), (_, m, _)) in creatures().iter().zip(meshes().iter()) {
        let r = eye_radius(g);
        for side in ["left", "right"] {
            let w = weights(m, &format!("mouth_corner.{side}"));
            let (&corner, _) = w.iter().fold((&0u32, &0.0f32), |b, x| if x.1 > b.1 { x } else { b });
            let c = m.positions[corner as usize];
            let d = if head_topology(g) == CAGE_ID {
                surface_distance(g, c)
            } else {
                // A face cage's surface is the cage, not the anatomy's mass field: the corner is
                // measured against its own neighbourhood on the mesh (two rings of vertices around
                // it), and it must be where the anatomy's corner landmark says.
                let lmk = g.landmarks[&format!("mouth_corner.{side}")].position;
                let off = len(sub(c, lmk));
                assert!(off < 0.6 * r, "{name}: the {side} mouth corner is {} eye radii from its landmark", off / r);
                local_offset(m, corner)
            };
            // A corner may sit in a shallow dimple; it never stands proud of the head.
            assert!(d < 0.15 * r && d > -0.45 * r, "{name}: the {side} mouth corner is {} eye radii off the head", d / r);
        }
    }
}

#[test]
fn mouth_pocket_lies_inside_the_head() {
    for ((name, g), (_, m, _)) in creatures().iter().zip(meshes().iter()) {
        let r = eye_radius(g);
        let pocket = zone_vertices(m, "mouth");
        assert!(!pocket.is_empty(), "{name}: no mouth pocket");
        let field = MeshField::new(g, MeshQuality::Low);
        // A face cage's head surface is the head form it is placed on.
        let form = thrum_gen_design::head_form::HeadForm::from_graph(g).filter(|_| head_topology(g) != CAGE_ID);
        let distance = |p: P| match &form {
            Some(f) => f.sdf_world(glam::Vec3::from_array(p)),
            None => field.distance(p),
        };
        let worst = pocket.iter().map(|&v| distance(m.positions[v as usize])).fold(f32::NEG_INFINITY, f32::max);
        // Hidden from every direction: the whole pocket lies behind the closed lips, inside the head.
        assert!(worst < -0.05 * r, "{name}: a pocket vertex is only {} eye radii inside the head", -worst / r);
    }
}

#[test]
#[ignore = "WG-4611: small faces at the muzzle tip and mouth corner still fold on some archetypes"]
fn open_jaw_keeps_the_lower_lip_below_the_upper_and_unfolded() {
    for (name, m, _) in meshes() {
        let open = with_morph(m, "jaw_open");
        let (upper, lower) = (weights(m, "lip.upper"), weights(m, "lip.lower"));
        let lips = zone_vertices(m, "lips");
        let side = |v: &u32, a: &BTreeMap<u32, f32>, b: &BTreeMap<u32, f32>| a.get(v).copied().unwrap_or(0.0) > b.get(v).copied().unwrap_or(0.0) + 0.3;
        let ups: Vec<u32> = lips.iter().filter(|v| side(v, &upper, &lower)).copied().collect();
        let lows: Vec<u32> = lips.iter().filter(|v| side(v, &lower, &upper)).copied().collect();
        assert!(!ups.is_empty() && !lows.is_empty(), "{name}: no lip vertices");
        // Against its nearest upper-lip vertex, no lower-lip vertex rises.
        for &l in &lows {
            let u = *ups
                .iter()
                .min_by(|a, b| {
                    len(sub(m.positions[**a as usize], m.positions[l as usize])).total_cmp(&len(sub(m.positions[**b as usize], m.positions[l as usize])))
                })
                .expect("upper");
            let bind = m.positions[l as usize][1] - m.positions[u as usize][1];
            let moved = open[l as usize][1] - open[u as usize][1];
            assert!(moved <= bind.max(0.0) + 1.0e-5, "{name}: lower-lip vertex {l} rises past the upper lip ({bind} -> {moved})");
        }
        // No triangle of the lower lip turns over.
        let low: BTreeSet<u32> = lower.keys().copied().collect();
        let jaw = weights(m, "jaw");
        for t in m.indices.chunks_exact(3) {
            if !t.iter().all(|v| low.contains(v)) {
                continue;
            }
            // The rows of the lips meet in a fan at the corner; its needle-thin faces (an edge
            // under 2 mm) have no stable normal and are not judged here (WG-4611).
            let short = (0..3).map(|e| len(sub(m.positions[t[e] as usize], m.positions[t[(e + 1) % 3] as usize]))).fold(f32::MAX, f32::min);
            if short < 2.0e-3 {
                continue;
            }
            let (a, b) = (tri_normal(&m.positions, t), tri_normal(&open, t));
            let (la, lb) = (len(a), len(b));
            // Twice the area: slivers below a few square millimetres have no stable normal.
            if la < 8.0e-6 || lb < 8.0e-6 {
                continue;
            }
            let angle = (dot(a, b) / (la * lb)).clamp(-1.0, 1.0).acos().to_degrees();
            assert!(
                angle < 100.0,
                "{name}: a lower-lip triangle turns {angle} degrees with the jaw open (bind {:?}, open {:?}, jaw weights {:?})",
                t.iter().map(|v| m.positions[*v as usize]).collect::<Vec<_>>(),
                t.iter().map(|v| open[*v as usize]).collect::<Vec<_>>(),
                t.iter().map(|v| jaw.get(v).copied().unwrap_or(0.0)).collect::<Vec<_>>()
            );
        }
    }
}

#[test]
#[ignore = "WG-4611: small faces at the muzzle tip and mouth corner still fold on some archetypes"]
fn muzzle_surface_has_no_sharp_folds() {
    for (name, m, _) in meshes() {
        let muzzle: BTreeSet<u32> = zone_vertices(m, "muzzle").into_iter().collect();
        let mut edges: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
        let tris: Vec<&[u32]> = m.indices.chunks_exact(3).collect();
        for (k, t) in tris.iter().enumerate() {
            if !t.iter().all(|v| muzzle.contains(v)) {
                continue;
            }
            for e in 0..3 {
                let (a, b) = (t[e], t[(e + 1) % 3]);
                edges.entry((a.min(b), a.max(b))).or_default().push(k);
            }
        }
        let mut worst = 0.0f32;
        let mut at = String::new();
        let mut at_vertices: Vec<u32> = Vec::new();
        for ts in edges.values().filter(|ts| ts.len() == 2) {
            let (a, b) = (tri_normal(&m.positions, tris[ts[0]]), tri_normal(&m.positions, tris[ts[1]]));
            // Slivers a few square millimetres in size have no stable normal and do not show.
            if 0.5 * len(a) < 4.0e-6 || 0.5 * len(b) < 4.0e-6 {
                continue;
            }
            let c = (dot(a, b) / (len(a) * len(b)).max(1.0e-20)).clamp(-1.0, 1.0);
            let ang = c.acos().to_degrees();
            if ang > worst {
                worst = ang;
                at_vertices = tris[ts[0]].iter().chain(tris[ts[1]].iter()).copied().collect::<BTreeSet<u32>>().into_iter().collect();
                at = format!(
                    "areas {:e} {:e}; tris {:?} {:?}",
                    0.5 * len(a),
                    0.5 * len(b),
                    tris[ts[0]].iter().map(|v| m.positions[*v as usize]).collect::<Vec<_>>(),
                    tris[ts[1]].iter().map(|v| m.positions[*v as usize]).collect::<Vec<_>>()
                );
            }
        }
        // The shoulder where the tip dome meets the muzzle side is the sharpest designed turn (WG-4611).
        if worst >= 100.0 {
            panic!("{name}: a {worst} degree fold in the muzzle ({at}); cage provenance {}", provenance(g_of(name), m, &at_vertices));
        }
    }
}

fn g_of(name: &str) -> &'static AnatomyGraph {
    &creatures().iter().find(|(n, _)| n == name).expect("creature").1
}

/// For each mesh vertex, the cage vertex with the largest weight in its subdivision stencil, as
/// the cage's label (layout key and placement class).
fn provenance(g: &AnatomyGraph, m: &MeshData, verts: &[u32]) -> String {
    let Ok(Some(cage)) = thrum_gen_mesh::head_cage(g, MeshQuality::Low) else { return "no cage".into() };
    let level2: BTreeMap<u32, usize> = m.groups["cage"].iter().enumerate().map(|(k, &(v, _))| (v, k)).collect();
    verts
        .iter()
        .map(|v| match level2.get(v) {
            Some(&k) => {
                let s = &cage.stencils[k];
                let (c, w) = s.iter().copied().fold((0u32, f32::MIN), |b, x| if x.1 > b.1 { x } else { b });
                format!("{v}: {} ({w:.2})", cage.cage.labels.get(c as usize).cloned().unwrap_or_default())
            }
            None => format!("{v}: not a head vertex"),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Length of the head: the largest extent of its vertices.
fn head_length(m: &MeshData) -> f32 {
    let head: Vec<P> = m.groups["cage"].iter().map(|&(v, _)| m.positions[v as usize]).collect();
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in &head {
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    (0..3).map(|a| hi[a] - lo[a]).fold(0.0f32, f32::max)
}

#[test]
fn the_mouth_is_closed_at_rest() {
    for (name, m, _) in meshes() {
        // A face with an open rest gape (docs/head-sculpt.md, "The open mouth") is closed through
        // its `jaw_close` blend shape; every other face is closed at rest.
        let closed;
        let m = match m.morphs.iter().find(|t| t.name == "jaw_close") {
            Some(_) => {
                let mut c = m.clone();
                c.positions = with_morph(m, "jaw_close");
                closed = c;
                &closed
            }
            None => m,
        };
        // The outer lip edges: the vertices that are fully upper lip or fully lower lip (the lip
        // line is a crease, so its vertices keep the full weight through subdivision).
        let edge = |group: &str| -> BTreeSet<u32> { weights(m, group).into_iter().filter(|&(_, w)| w >= 0.999).map(|(v, _)| v).collect() };
        let (upper, lower) = (edge("lip.upper"), edge("lip.lower"));
        assert!(!upper.is_empty() && !lower.is_empty(), "{name}: no lip edges");
        // The lower edge as segments between its vertices; each upper-edge vertex lies on it.
        let segments: Vec<(P, P)> = m
            .indices
            .chunks_exact(3)
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .filter(|(a, b)| lower.contains(a) && lower.contains(b))
            .map(|(a, b)| (m.positions[a as usize], m.positions[b as usize]))
            .collect();
        assert!(!segments.is_empty(), "{name}: the lower lip edge has no edges");
        let to_segment = |p: P, (a, b): (P, P)| {
            let ab = sub(b, a);
            let t = if dot(ab, ab) > 0.0 { (dot(sub(p, a), ab) / dot(ab, ab)).clamp(0.0, 1.0) } else { 0.0 };
            len(sub(p, [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t]))
        };
        let bound = 0.02 * head_length(m);
        for &u in &upper {
            let p = m.positions[u as usize];
            let gap = segments.iter().map(|s| to_segment(p, *s)).fold(f32::INFINITY, f32::min);
            assert!(gap < bound, "{name}: the lips stand {gap} m apart at rest at {p:?} (bound {bound})");
        }
    }
}

#[test]
fn nose_pad_and_lips_are_small_features() {
    for (name, m, _) in meshes() {
        let head: BTreeSet<u32> = m.groups["cage"].iter().map(|x| x.0).collect();
        let area_of = |set: &BTreeSet<u32>| -> f32 {
            m.indices.chunks_exact(3).filter(|t| t.iter().all(|v| set.contains(v))).map(|t| 0.5 * len(tri_normal(&m.positions, t))).sum()
        };
        let total = area_of(&head);
        for (zone, limit) in [("nose", 0.04), ("lips", 0.05)] {
            let set: BTreeSet<u32> = zone_vertices(m, zone).into_iter().collect();
            let a = area_of(&set);
            assert!(a > 0.0, "{name}: no {zone} zone");
            assert!(a < limit * total, "{name}: the {zone} zone is {:.1}% of the head", 100.0 * a / total);
        }
    }
}

/// Part ids and the per-vertex part channel of real compiled anatomy.
#[test]
fn real_anatomy_vertices_carry_parts_and_the_table_depends_only_on_the_species() {
    for (name, m, _) in meshes() {
        assert_eq!(m.vertex_part.len(), m.positions.len(), "{name}: one part index per vertex");
        assert!(m.part_ids.windows(2).all(|w| w[0] < w[1]), "{name}: sorted, unique part table");
        assert!(m.vertex_part.iter().all(|&i| (i as usize) < m.part_ids.len()), "{name}: part index out of range");
        let used: BTreeSet<&str> = m.vertex_part.iter().map(|&i| m.part_ids[i as usize].as_str()).collect();
        for id in ["head/skull", "head/muzzle", "head/nose", "head/mouth/lip.upper", "body/neck", "body/trunk/pelvis", "body/trunk/ribcage", "tail/root"] {
            assert!(used.contains(id), "{name}: no vertex carries `{id}`; used: {used:?}");
        }
        for side in ["left", "right"] {
            for id in [format!("head/eye.{side}"), format!("head/eye.{side}/lid.upper"), format!("head/brow.{side}")] {
                assert!(used.contains(id.as_str()), "{name}: no vertex carries `{id}`");
            }
        }
        assert!(used.iter().any(|id| id.starts_with("limb.") && id.contains("/upper")), "{name}: no limb upper part; used: {used:?}");
    }
    // Two individuals of one species (traits at a quarter and at three quarters of their range,
    // same features) share one part table.
    for name in ["quadruped", "biped"] {
        let sp = species(name);
        let (_, shape) = families(&sp).into_iter().next().expect("a family");
        let table = |at: f64| {
            let traits: BTreeMap<String, f64> = sp.traits.iter().map(|(k, d)| (k.clone(), d.min.to_f64() + at * (d.max.to_f64() - d.min.to_f64()))).collect();
            let g = compile(&sp, &shape, &traits, 1.0, &["horns"]);
            let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).unwrap_or_else(|e| panic!("{name} at {at}: {e}"));
            assert!(s.diagnostics.iter().all(|d| !d.code.ends_with("_fallback")), "{name} at {at}: {:?}", s.diagnostics);
            m.part_ids
        };
        // Counted features (fur clumps and lobes per site, claws, nails and toes per paw) follow the
        // traits; every other part is the same for every individual of the species.
        let structural = |t: Vec<String>| -> Vec<String> {
            t.into_iter().filter(|id| !["/clump.", "/claw.", "/nail.", "/toe.", "/lobe."].iter().any(|k| id.contains(k))).collect()
        };
        let (a, b) = (structural(table(0.25)), structural(table(0.75)));
        assert_eq!(a, b, "{name}: the part table differs between individuals");
    }
}
