//! The round-mammal face cage (`face.round.v2`, docs/head-sculpt.md) on the soft dog: cage
//! invariants, determinism, and the sculpt stack edited through the graph.

use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::sculpt::{Falloff, FalloffKind, SculptEdit, SculptKind, SculptOp, SculptRegion, SculptSide};
use thrum_gen_core::{fx, AnatomyGraph, ArtDirection, DevelopmentState, FeatureActivation, Fx, MeshData, MeshQuality, Phenotype, SpeciesDefinition};
use thrum_gen_mesh::{head_cage, head_sculpt, synthesize_mesh};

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

/// The soft adult with its archetype's face value `key` set to `value` (none: as the species has it).
fn soft(edit: Option<(&str, f64)>) -> AnatomyGraph {
    let mut sp = species();
    if let Some((key, value)) = edit {
        let soft = sp.archetypes.iter_mut().find(|a| a.id == "soft").expect("a soft archetype");
        soft.face.insert(key.to_string(), fx(value));
    }
    soft_from(sp)
}

/// The soft adult of a species definition.
fn soft_from(sp: SpeciesDefinition) -> AnatomyGraph {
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

fn mesh(g: &AnatomyGraph) -> MeshData {
    synthesize_mesh(g, MeshQuality::Low).expect("the soft dog meshes")
}

fn by_part(m: &MeshData, prefixes: &[&str]) -> BTreeMap<String, Vec<[f32; 3]>> {
    let mut out: BTreeMap<String, Vec<[f32; 3]>> = BTreeMap::new();
    for (v, &i) in m.vertex_part.iter().enumerate() {
        let id = &m.part_ids[i as usize];
        if prefixes.iter().any(|p| id.starts_with(p)) {
            out.entry(id.clone()).or_default().push(m.positions[v]);
        }
    }
    out
}

#[test]
fn face_cage_invariants_hold_on_the_soft_dog() {
    let g = soft(None);
    let r = head_cage(&g, MeshQuality::Low).expect("the head cages").expect("the dog has a caged head");
    let c = &r.cage;
    assert_eq!(c.id, "face.round.v2");
    let n = c.positions.len();
    // Manifold except the neck ring: every edge in one or two faces, the open edges exactly the
    // 20 edges of ring 0.
    let mut uses: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for f in &c.faces {
        let uniq: BTreeSet<u32> = f.iter().copied().collect();
        assert_eq!(uniq.len(), f.len(), "a face repeats a vertex: {f:?}");
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    assert!(uses.values().all(|&u| u <= 2), "an edge is shared by more than two faces");
    let open: Vec<(u32, u32)> = uses.iter().filter(|(_, &u)| u == 1).map(|(e, _)| *e).collect();
    assert_eq!(open.len(), 20, "the cage is open only at the neck");
    for (a, b) in open {
        for v in [a, b] {
            assert!(c.labels[v as usize].starts_with("Grid(0,"), "open edge away from the neck at {}", c.labels[v as usize]);
        }
    }
    // No degenerate faces.
    let p = |v: u32| glam::Vec3::from_array(c.positions[v as usize]);
    for f in &c.faces {
        let mut area = glam::Vec3::ZERO;
        for i in 1..f.len() - 1 {
            area += (p(f[i]) - p(f[0])).cross(p(f[i + 1]) - p(f[0]));
        }
        assert!(area.length() > 1.0e-9, "degenerate face {f:?} ({})", c.labels[f[0] as usize]);
    }
    // Mirror pairs: an involution, positions mirrored in the head frame.
    let fr = &c.frame;
    let (o, x) = (glam::Vec3::from_array(fr.origin), glam::Vec3::from_array(fr.x));
    let scale = c.positions.iter().map(|q| (glam::Vec3::from_array(*q) - o).length()).fold(0.0f32, f32::max);
    for v in 0..n {
        let m = c.mirror[v] as usize;
        assert_eq!(c.mirror[m] as usize, v, "mirror is not an involution at {}", c.labels[v]);
        let (a, b) = (p(v as u32) - o, p(m as u32) - o);
        let reflected = a - x * (2.0 * a.dot(x));
        assert!((reflected - b).length() <= 1.0e-4 * scale, "{} and {} are not mirror images", c.labels[v], c.labels[m]);
    }
    // Every vertex lies in a region: a known material zone; every lid, lip, mouth and nose
    // vertex also in a named group.
    let known = ["neck", "crown", "face", "muzzle", "lips", "mouth", "eyelid", "nose"];
    for v in 0..n {
        assert!(known.contains(&c.zones[v].as_str()), "{} has zone {}", c.labels[v], c.zones[v]);
    }
    let grouped: BTreeSet<u32> = c.groups.values().flatten().map(|x| x.0).collect();
    for v in 0..n {
        let l = &c.labels[v];
        let zone = c.zones[v].as_str();
        let behind_eye = l.starts_with("Back(") || l.starts_with("Loop(0, 3") || l.starts_with("Loop(1, 3");
        if matches!(zone, "lips" | "mouth" | "nose") || (zone == "eyelid" && !behind_eye) {
            assert!(grouped.contains(&(v as u32)), "{l} ({zone}) is in no group");
        }
    }
    for name in [
        "stop",
        "bridge",
        "forehead",
        "cheek.left",
        "cheek.right",
        "socket.left",
        "orbit_rim.left",
        "nasolabial.left",
        "mouth_corner.left",
        "lip.upper",
        "lip.lower",
        "jaw",
        "nose",
        "ear_base.left",
    ] {
        assert!(c.groups.get(name).is_some_and(|g| !g.is_empty()), "group `{name}` is missing");
    }
}

#[test]
fn the_face_cage_is_deterministic() {
    let g = soft(None);
    let (a, b) = (mesh(&g), mesh(&g));
    assert_eq!(a.geometry_hash(), b.geometry_hash());
    assert_eq!(a.topology.as_deref(), Some("body.v1+face.round.v2"));
    let (ca, cb) = (head_cage(&g, MeshQuality::Low).unwrap(), head_cage(&g, MeshQuality::Low).unwrap());
    assert_eq!(ca, cb);
}

#[test]
fn the_default_stack_is_well_formed() {
    let g = soft(None);
    let s = head_sculpt(&g, MeshQuality::Low).unwrap().expect("the dog has a sculpt stack");
    assert!(s.skipped.is_empty());
    let mut names = BTreeSet::new();
    for op in &s.stack.ops {
        assert!(names.insert(op.name.clone()), "operator `{}` appears twice", op.name);
        assert!(op.problem().is_none(), "{:?}", op.problem());
        for grp in &op.region.groups {
            let known = s.groups.iter().any(|n| n == grp || *n == format!("{grp}.left"));
            assert!(known, "operator `{}` names group `{grp}`, which the cage does not have", op.name);
        }
    }
    let text = serde_json::to_string(&s.stack).unwrap();
    assert_eq!(serde_json::from_str::<thrum_gen_core::sculpt::SculptStack>(&text).unwrap(), s.stack);
}

#[test]
fn sculpt_edits_on_the_graph_change_the_face_and_nothing_unrelated() {
    let base = soft(None);
    let mut edited = base.clone();
    edited.sculpt = vec![
        SculptEdit::Set { name: "philtrum.groove".into(), param: "depth".into(), value: 0.02 },
        SculptEdit::Add {
            op: SculptOp {
                name: "chin.extra".into(),
                level: 2,
                kind: SculptKind::Inflate { amount: 0.01 },
                region: SculptRegion { groups: vec!["chin".into()], ..Default::default() },
                falloff: Falloff { kind: FalloffKind::Geodesic, radius: 0.03 },
                side: SculptSide::Both,
                enabled: true,
            },
            after: None,
        },
        SculptEdit::Remove { name: "no.such.op".into() },
    ];
    let s = head_sculpt(&edited, MeshQuality::Low).unwrap().unwrap();
    assert_eq!(s.skipped.len(), 1, "the edit of a missing operator is reported");
    assert!(s.stack.get("chin.extra").is_some());
    let (a, b) = (mesh(&base), mesh(&edited));
    let unrelated = ["head/eye.", "head/ear.", "body/", "limb.", "tail"];
    let (ua, ub) = (by_part(&a, &unrelated), by_part(&b, &unrelated));
    assert!(!ua.is_empty());
    for (id, pa) in &ua {
        assert_eq!(Some(pa), ub.get(id), "`{id}` must not move under a mouth edit");
    }
    assert_ne!(by_part(&a, &["head/mouth"]), by_part(&b, &["head/mouth"]));
    // Switching the edited operator off changes the mesh again.
    let mut off = edited.clone();
    off.sculpt.push(SculptEdit::Enable { name: "philtrum.groove".into(), enabled: false });
    assert_ne!(mesh(&off).geometry_hash(), b.geometry_hash());
}

#[test]
fn a_head_without_a_face_cage_keeps_head_v1() {
    let mut g = soft(None);
    if let Some(d) = g.design.as_mut() {
        d.designs.remove("head");
    }
    let r = head_cage(&g, MeshQuality::Low).expect("the head cages").expect("a caged head");
    assert_eq!(r.cage.id, "head.v1");
    assert!(head_sculpt(&g, MeshQuality::Low).unwrap().is_none());
}
