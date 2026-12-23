//! Locality of the face vocabulary (docs/face-vocabulary.md section 9) on the meshed soft dog: a
//! face parameter changes only its own neighbourhood. The vertices of unrelated parts (by the
//! mesh's per-vertex part ids) stay bit-identical.

use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::{fx, AnatomyGraph, ArtDirection, DevelopmentState, FeatureActivation, Fx, MeshData, MeshQuality, Phenotype, SpeciesDefinition};
use thrum_gen_mesh::synthesize_mesh;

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

/// The positions of the vertices of every part whose id starts with one of `prefixes`, by part id.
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

/// `edit` leaves the vertices of the parts under `unrelated` exactly where they were and moves some
/// vertex of the parts under `own`.
fn local(edit: (&str, f64), own: &[&str], unrelated: &[&str]) {
    let (a, b) = (mesh(&soft(None)), mesh(&soft(Some(edit))));
    let (ua, ub) = (by_part(&a, unrelated), by_part(&b, unrelated));
    assert!(!ua.is_empty(), "{}: no vertex of {unrelated:?}", edit.0);
    for (id, pa) in &ua {
        assert_eq!(Some(pa), ub.get(id), "{}: `{id}` is unrelated and must not move", edit.0);
    }
    assert_ne!(by_part(&a, own), by_part(&b, own), "{}: its own parts {own:?} change", edit.0);
}

#[test]
fn the_nose_width_leaves_the_eyes_and_ears() {
    local(("nose.width", 0.8), &["head/nose"], &["head/eye.", "head/ear."]);
}

#[test]
fn the_ear_hang_leaves_the_muzzle_nose_mouth_and_eyes() {
    local(("ear.leather.hang", 45.0), &["head/ear."], &["head/nose", "head/muzzle", "head/mouth", "head/eye."]);
}

#[test]
fn the_nose_shape_leaves_the_eyes_and_ears() {
    local(("nose.shape", 0.0), &["head/nose"], &["head/eye.", "head/ear.", "head/brow"]);
}

#[test]
fn the_mouth_curve_leaves_the_upper_lids_brows_and_ears() {
    // The lower lids are the mouth corner's neighbours in `head.v1`; the upper lids are not.
    local(("mouth.line.curve", -0.5), &["head/mouth"], &["head/eye.left/lid.upper", "head/eye.right/lid.upper", "head/ear.", "head/brow"]);
}
