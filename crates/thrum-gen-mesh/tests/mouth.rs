//! The open mouth (docs/head-sculpt.md, "The open mouth") on the soft dog's face cage, driven by
//! face values alone: three demonstrations (a small open smile with a tongue, a wide gape with
//! full tooth rows and a tongue, two small fangs), each closed again through the `jaw_close`
//! blend shape and opened further through `jaw_open`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::{fx, AnatomyGraph, ArtDirection, DevelopmentState, FeatureActivation, Fx, MeshData, MeshQuality, Phenotype, SpeciesDefinition};
use thrum_gen_mesh::{surface_intersections, synthesize_mesh, validate_mesh};

fn species() -> SpeciesDefinition {
    serde_json::from_str(include_str!("../../../assets/gen/species/quadruped.json")).expect("species parses")
}

fn storybook() -> ArtDirection {
    serde_json::from_str(include_str!("../../../assets/gen/art/default.json")).expect("art direction parses")
}

struct Env {
    traits: BTreeMap<String, Fx>,
    shape: BTreeMap<String, Fx>,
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
        if let Some(f) = name.strip_prefix("feature.") {
            return Some(if self.features.contains(f) { Fx::ONE } else { Fx::ZERO });
        }
        if ["adapt.", "cond.", "temp.", "injury.", "stage.", "social.", "skill."].iter().any(|p| name.starts_with(p)) {
            return Some(Fx::ZERO);
        }
        match name {
            "growth" | "age" => Some(Fx::ONE),
            "elder" => Some(Fx::ZERO),
            "nutrition" => Some(Fx::ONE),
            _ => None,
        }
    }
}

/// The soft adult with its archetype's face values `edits` set (the soft dog's own values are
/// otherwise untouched).
fn soft_with(edits: &[(&str, f64)]) -> AnatomyGraph {
    let mut sp = species();
    let soft = sp.archetypes.iter_mut().find(|a| a.id == "soft").expect("a soft archetype");
    for (key, value) in edits {
        soft.face.insert(key.to_string(), fx(*value));
    }
    let lang = sp.shape_language.as_ref().expect("a shape language");
    let fam = lang.families.iter().find(|f| f.id == "soft").expect("a soft family");
    let shape: BTreeMap<String, Fx> = lang.axes.iter().map(|a| (a.clone(), fam.values.get(a).copied().unwrap_or(Fx::HALF))).collect();
    let traits: BTreeMap<String, Fx> = sp.traits.iter().map(|(k, d)| (k.clone(), Fx::lerp(d.min, d.max, Fx::HALF))).collect();
    let features: BTreeSet<String> = ["weaning", "puberty", "maturity"].iter().map(|s| s.to_string()).collect();
    let mut e = Env { traits, shape, features, phenotype: Phenotype::new() };
    for p in &sp.phenotype {
        let v = eval_str(&p.expr, &|n| e.lookup(n)).unwrap_or_else(|err| panic!("phenotype `{}`: {err}", p.id));
        e.phenotype.insert(p.id.clone(), v.clamp(p.min, p.max));
    }
    let mut state = DevelopmentState::default();
    for f in &e.features {
        state.features.insert(f.clone(), FeatureActivation { tick: 0, event_id: format!("ev-{f}") });
    }
    compile_anatomy(&sp, &e.phenotype, &|n| e.lookup(n), &state, &storybook()).unwrap_or_else(|err| panic!("{err} {:?}", err.diagnostics))
}

/// (a) A small open smile with a tongue that lolls a little.
const SMILE: &[(&str, f64)] = &[("mouth.gape", 14.0), ("tongue.length", 0.7), ("tongue.width", 0.55), ("tongue.loll", 0.12)];
/// (b) A wide gape, a full row of large cone teeth on both jaws, a big tongue.
const REX: &[(&str, f64)] = &[
    ("mouth.gape", 26.0),
    ("jaw.open_max", 70.0),
    ("chin.prominence", 0.18),
    ("mouth.interior.height", 0.7),
    ("teeth.upper.count", 6.0),
    ("teeth.upper.length", 0.07),
    ("teeth.upper.width", 0.6),
    ("teeth.upper.profile", 0.6),
    ("teeth.upper.start", 0.08),
    ("teeth.upper.end", 0.95),
    ("teeth.upper.curve", 10.0),
    ("teeth.lower.count", 5.0),
    ("teeth.lower.length", 0.06),
    ("teeth.lower.width", 0.6),
    ("teeth.lower.profile", 0.6),
    ("teeth.lower.start", 0.12),
    ("teeth.lower.end", 0.95),
    ("tongue.length", 0.75),
    ("tongue.width", 0.6),
];
/// (c) Two small fangs on the upper jaw, a tongue.
const FANGS: &[(&str, f64)] = &[
    ("mouth.gape", 16.0),
    ("teeth.upper.count", 1.0),
    ("teeth.upper.length", 0.035),
    ("teeth.upper.width", 0.45),
    ("teeth.upper.start", 0.4),
    ("teeth.upper.end", 0.4),
    ("tongue.length", 0.6),
    ("tongue.width", 0.5),
];

const DEMOS: [(&str, &[(&str, f64)]); 3] = [("smile", SMILE), ("rex", REX), ("fangs", FANGS)];

fn mesh(g: &AnatomyGraph) -> MeshData {
    synthesize_mesh(g, MeshQuality::Low).expect("the head meshes")
}

/// The same face with its rest gape removed: the closed construction it was opened from.
fn closed_of<'a>(edits: &[(&'a str, f64)]) -> Vec<(&'a str, f64)> {
    edits.iter().copied().filter(|(k, _)| *k != "mouth.gape").collect()
}

/// Each demonstration's mesh and its closed construction's, built once.
fn demos() -> &'static Vec<(&'static str, MeshData, MeshData)> {
    static CELL: OnceLock<Vec<(&'static str, MeshData, MeshData)>> = OnceLock::new();
    CELL.get_or_init(|| DEMOS.iter().map(|(n, e)| (*n, mesh(&soft_with(e)), mesh(&soft_with(&closed_of(e))))).collect())
}

fn posed(m: &MeshData, name: &str, w: f32) -> Vec<[f32; 3]> {
    let mut p = m.positions.clone();
    if let Some(t) = m.morphs.iter().find(|t| t.name == name) {
        for (i, d) in t.indices.iter().zip(t.d_pos.iter()) {
            let q = &mut p[*i as usize];
            *q = [q[0] + w * d[0], q[1] + w * d[1], q[2] + w * d[2]];
        }
    }
    p
}

/// Intersecting triangle pairs of the head's own surface at positions `p`.
fn head_crossings(m: &MeshData, p: &[[f32; 3]]) -> usize {
    let head: BTreeSet<u32> = m.groups.get("cage").map(|g| g.iter().map(|x| x.0).collect()).unwrap_or_default();
    let tris: Vec<u32> = m.indices.chunks(3).filter(|t| t.iter().all(|v| head.contains(v))).flat_map(|t| t.iter().copied()).collect();
    assert!(!tris.is_empty(), "the head has its own surface");
    surface_intersections(&MeshData { positions: p.to_vec(), indices: tris, ..Default::default() }, 100_000).len()
}

fn parts_named<'a>(m: &'a MeshData, needle: &str) -> Vec<&'a thrum_gen_core::MeshPart> {
    m.parts.iter().filter(|p| p.name.contains(needle)).collect()
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Largest distance from an upper-lip edge vertex to the lower-lip edge (as segments), at
/// positions `p`, over the head's length.
fn lip_gap(m: &MeshData, p: &[[f32; 3]]) -> f32 {
    let edge = |g: &str| -> BTreeSet<u32> { m.groups.get(g).map(|l| l.iter().filter(|x| x.1 >= 0.999).map(|x| x.0).collect()).unwrap_or_default() };
    let (upper, lower) = (edge("lip.upper"), edge("lip.lower"));
    let segs: Vec<([f32; 3], [f32; 3])> = m
        .indices
        .chunks_exact(3)
        .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
        .filter(|(a, b)| lower.contains(a) && lower.contains(b))
        .map(|(a, b)| (p[a as usize], p[b as usize]))
        .collect();
    let to_seg = |q: [f32; 3], (a, b): ([f32; 3], [f32; 3])| {
        let ab = sub(b, a);
        let t = if dot(ab, ab) > 0.0 { (dot(sub(q, a), ab) / dot(ab, ab)).clamp(0.0, 1.0) } else { 0.0 };
        len(sub(q, [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t]))
    };
    let head: Vec<[f32; 3]> = m.groups["cage"].iter().map(|&(v, _)| p[v as usize]).collect();
    let extent = (0..3)
        .map(|a| head.iter().map(|q| q[a]).fold(f32::NEG_INFINITY, f32::max) - head.iter().map(|q| q[a]).fold(f32::INFINITY, f32::min))
        .fold(0.0f32, f32::max);
    upper.iter().map(|&u| segs.iter().map(|s| to_seg(p[u as usize], *s)).fold(f32::INFINITY, f32::min)).fold(0.0f32, f32::max) / extent
}

/// True when `q` lies inside the closed surface (every triangle that is not a part), by the
/// parity of a ray's crossings.
fn inside(m: &MeshData, p: &[[f32; 3]], tris: &[[u32; 3]], q: [f32; 3]) -> bool {
    let d = [0.13, 1.0, 0.07];
    let mut n = 0;
    for t in tris {
        let (a, b, c) = (p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]);
        let (e1, e2) = (sub(b, a), sub(c, a));
        let pv = cross(d, e2);
        let det = dot(e1, pv);
        if det.abs() < 1.0e-14 {
            continue;
        }
        let tv = sub(q, a);
        let u = dot(tv, pv) / det;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let qv = cross(tv, e1);
        let v = dot(d, qv) / det;
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        if dot(e2, qv) / det > 0.0 {
            n += 1;
        }
    }
    let _ = m;
    n % 2 == 1
}

#[test]
fn a_face_without_an_open_mouth_builds_as_before() {
    let dog = soft_with(&[]);
    // None of the open mouth's values is recorded when nothing sets them: the graph is unchanged.
    for key in dog.face.keys() {
        assert!(
            !["mouth.gape", "mouth.interior.height", "tongue.", "teeth.", "jaw.open_max"].iter().any(|k| key.starts_with(k)),
            "`{key}` is recorded though the archetype does not set it"
        );
    }
    // A gape of zero with nothing else is no open mouth: the same mesh as the dog's.
    let zero = soft_with(&[("mouth.gape", 0.0), ("teeth.upper.count", 0.0), ("tongue.length", 0.0)]);
    let (a, b) = (mesh(&dog), mesh(&zero));
    assert_eq!(a.geometry_hash(), b.geometry_hash());
    assert!(parts_named(&a, "tooth").is_empty() && parts_named(&a, "tongue").is_empty());
    assert!(!a.morphs.iter().any(|t| t.name == "jaw_close"));
    // The jaw hinge opens 35 degrees unless the face sets it.
    let limit =
        |g: &AnatomyGraph| g.nodes.iter().flat_map(|n| n.segments.iter()).find(|s| s.id.ends_with("/jaw")).map(|s| s.joint.max_deg[0]).expect("a jaw bone");
    assert_eq!(limit(&dog), 35.0);
    assert_eq!(limit(&soft_with(&[("jaw.open_max", 70.0)])), 70.0);
}

#[test]
fn every_demonstration_is_one_closed_surface_with_its_parts() {
    for (name, m, closed) in demos() {
        for (which, mm) in [("rest", m), ("closed", closed)] {
            let r = validate_mesh(mm);
            assert_eq!((r.boundary_edges, r.non_manifold_edges, r.inconsistent_winding), (0, 0, 0), "{name} {which}");
            assert_eq!(r.connected_components as usize, 1 + mm.parts.len(), "{name} {which}");
        }
        assert!(m.morphs.iter().any(|t| t.name == "jaw_close" && !t.indices.is_empty()), "{name}: an open rest gape has `jaw_close`");
        // The mouth's interior is its own zone, and so are the tongue and the teeth.
        for zone in ["mouth", "tongue"] {
            assert!(m.zone_names.iter().any(|z| z == zone), "{name}: no `{zone}` zone");
        }
    }
}

#[test]
fn tooth_rows_follow_the_face_values() {
    let count = |m: &MeshData, row: &str| parts_named(m, &format!("tooth.{row}.")).len();
    let rex = &demos()[1].1;
    assert_eq!((count(rex, "upper"), count(rex, "lower")), (12, 10), "six and five teeth per side");
    let fangs = &demos()[2].1;
    assert_eq!((count(fangs, "upper"), count(fangs, "lower")), (2, 0), "two fangs");
    let smile = &demos()[0].1;
    assert_eq!(count(smile, "upper") + count(smile, "lower"), 0);
    for (name, m, _) in demos() {
        assert_eq!(parts_named(m, "tongue").len(), 1, "{name}: one tongue");
        // Upper teeth hang from the head, lower teeth and the tongue turn with the jaw.
        let open = m.morphs.iter().find(|t| t.name == "jaw_open").expect("jaw_open");
        let moved: BTreeSet<u32> = open.indices.iter().copied().collect();
        for p in &m.parts {
            let follows = (p.first_vertex..p.first_vertex + p.vertex_count).any(|v| moved.contains(&v));
            if p.name.contains("tooth.lower") || p.name.contains("tongue") {
                assert!(follows, "{name}: `{}` does not follow the jaw", p.name);
            }
        }
    }
}

#[test]
fn posing_closed_returns_each_demonstration_to_its_closed_build() {
    for (name, m, closed) in demos() {
        let p = posed(m, "jaw_close", 1.0);
        assert_eq!(p.len(), closed.positions.len(), "{name}: the same vertices open and closed");
        let worst = p.iter().zip(&closed.positions).map(|(a, b)| len(sub(*a, *b))).fold(0.0f32, f32::max);
        println!("{name}: posed closed differs from the closed build by at most {worst:e} m");
        assert!(worst < 2.0e-5, "{name}: posed closed is {worst} m from the closed build");
        // The lips meet along the mouth line.
        let gap = lip_gap(m, &p);
        println!("{name}: lip gap posed closed {:.4} head lengths, at rest {:.4}", gap, lip_gap(m, &m.positions));
        assert!(gap < 0.02, "{name}: the lips stand {gap} head lengths apart posed closed");
    }
}

#[test]
fn the_head_never_crosses_itself_from_closed_to_wide_open() {
    for (name, m, _) in demos() {
        let mut seen = Vec::new();
        for (shape, w) in [("jaw_close", 1.0), ("jaw_close", 0.67), ("jaw_close", 0.33), ("rest", 0.0), ("jaw_open", 0.5), ("jaw_open", 1.0)] {
            let n = head_crossings(m, &posed(m, shape, w));
            seen.push((shape, w, n));
        }
        println!("{name}: head crossing pairs {seen:?}");
        assert!(seen.iter().all(|s| s.2 == 0), "{name}: the head crosses itself: {seen:?}");
    }
}

#[test]
fn tongue_and_teeth_stay_in_the_mouth_when_it_closes() {
    for (name, m, _) in demos() {
        let p = posed(m, "jaw_close", 1.0);
        let head: BTreeSet<u32> = m.groups["cage"].iter().map(|x| x.0).collect();
        let tris: Vec<[u32; 3]> = m.indices.chunks_exact(3).filter(|t| t.iter().all(|v| head.contains(v))).map(|t| [t[0], t[1], t[2]]).collect();
        for part in m.parts.iter().filter(|p| p.name.contains("tooth") || p.name.contains("tongue")) {
            let vs: Vec<u32> = (part.first_vertex..part.first_vertex + part.vertex_count).collect();
            // A tooth's base (its first vertex) is rooted in the gum; beyond 45% of its length
            // toward the tip it lies in the mouth, not in the opposite jaw. The tongue lies in
            // the mouth whole.
            let tooth = part.name.contains("tooth");
            let base = p[part.first_vertex as usize];
            let reach = vs.iter().map(|&v| len(sub(p[v as usize], base))).fold(0.0f32, f32::max);
            let bad = vs.iter().filter(|&&v| !tooth || len(sub(p[v as usize], base)) > 0.45 * reach).filter(|&&v| inside(m, &p, &tris, p[v as usize])).count();
            assert_eq!(bad, 0, "{name}: {bad} vertices of `{}` lie inside the head posed closed", part.name);
        }
    }
}

#[test]
fn the_open_mouth_is_deterministic() {
    let g = soft_with(REX);
    assert_eq!(mesh(&g).geometry_hash(), demos()[1].1.geometry_hash());
}
