//! The designed body cage of body plans other than the four-legged and the upright two-legged
//! mammal: no limbs (a sole), one weight-bearing pair with a tail that continues the trunk, a
//! resting tail on an upright body, wings. Each is one closed manifold plus its parts, caged
//! without a fallback, and its body surface does not cross itself.

use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_anatomy::compile_anatomy;
use thrum_gen_core::expr::eval_str;
use thrum_gen_core::{fx, AnatomyGraph, ArtDirection, DevelopmentState, FeatureActivation, Fx, MeshQuality, Phenotype, Severity, SpeciesDefinition};
use thrum_gen_mesh::{surface_intersections, synthesize_mesh_with_stats, validate_mesh, BODY_ID};

fn species(name: &str) -> SpeciesDefinition {
    let text = match name {
        "gastropod" => include_str!("../../../assets/gen/species/gastropod.json"),
        "theropod" => include_str!("../../../assets/gen/species/theropod.json"),
        "hopper" => include_str!("../../../assets/gen/species/hopper.json"),
        "hexapod" | "quadruped" => include_str!("../../../assets/gen/species/quadruped.json"),
        _ => include_str!("../../../assets/gen/species/avian.json"),
    };
    let mut sp: SpeciesDefinition = serde_json::from_str(text).expect("species parses");
    if name == "hexapod" {
        // A test fixture of a six-legged plan: the quadruped with a middle pair on the flank.
        let front = sp.body_plan.structures.iter().position(|s| s.id == "leg.front").expect("a front leg");
        let mut mid = sp.body_plan.structures[front].clone();
        mid.id = "leg.mid".to_string();
        mid.role = "locomotion.mid".to_string();
        mid.anchor = Some("flank".to_string());
        // The middle pair stands as a column, splayed a little, clear of the front and hind legs.
        mid.params.insert("upright".to_string(), "1".to_string());
        mid.params.insert("splay".to_string(), "10".to_string());
        sp.body_plan.structures.insert(front + 1, mid);
        sp.animation.locomotion = "multiped".to_string();
    }
    sp
}

/// The adult of the species' first shape family, mid-range traits, milestones of full growth.
fn adult(sp: &SpeciesDefinition) -> AnatomyGraph {
    let art: ArtDirection = serde_json::from_str(include_str!("../../../assets/gen/art/default.json")).expect("art parses");
    let traits: BTreeMap<String, Fx> = sp.traits.iter().map(|(k, d)| (k.clone(), Fx::lerp(d.min, d.max, Fx::HALF))).collect();
    let lang = sp.shape_language.as_ref().expect("a shape language");
    let fam = &lang.families[0];
    let shape: BTreeMap<String, Fx> = lang.axes.iter().map(|a| (a.clone(), fam.values.get(a).copied().unwrap_or(Fx::HALF))).collect();
    let features: BTreeSet<String> =
        ["weaning", "puberty", "maturity"].iter().filter(|id| sp.features.iter().any(|f| &f.id == *id)).map(|s| s.to_string()).collect();
    let lookup = |phen: &Phenotype, name: &str| -> Option<Fx> {
        if let Some(axis) = name.strip_prefix("trait.shape.").or_else(|| name.strip_prefix("shape.")) {
            return shape.get(axis).copied();
        }
        if let Some(t) = name.strip_prefix("trait.") {
            return traits.get(t).copied();
        }
        if let Some(p) = name.strip_prefix("p.") {
            return phen.get(p).copied();
        }
        if let Some(f) = name.strip_prefix("feature.") {
            return Some(if features.contains(f) { Fx::ONE } else { Fx::ZERO });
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
    };
    let mut phen = Phenotype::new();
    for p in &sp.phenotype {
        let v = eval_str(&p.expr, &|n| lookup(&phen, n)).unwrap_or_else(|e| panic!("phenotype `{}`: {e}", p.id));
        phen.insert(p.id.clone(), v.clamp(p.min, p.max));
    }
    let mut state = DevelopmentState::default();
    for f in &features {
        state.features.insert(f.clone(), FeatureActivation { tick: 0, event_id: format!("ev-{f}") });
    }
    let _ = fx(0.0);
    compile_anatomy(sp, &phen, &|n| lookup(&phen, n), &state, &art).unwrap_or_else(|e| panic!("{}: {e} {:?}", sp.id, e.diagnostics))
}

#[test]
fn new_body_plans_are_caged_as_one_closed_manifold_that_does_not_cross_itself() {
    for name in ["gastropod", "theropod", "hopper", "avian", "hexapod"] {
        let g = adult(&species(name));
        let (m, s) = synthesize_mesh_with_stats(&g, MeshQuality::Low).unwrap_or_else(|e| panic!("{name}: {e}"));
        let fallback: Vec<String> = s.diagnostics.iter().filter(|d| d.code.ends_with("_fallback")).map(|d| format!("{}: {}", d.code, d.message)).collect();
        assert!(fallback.is_empty(), "{name}: {fallback:?}");
        assert!(m.topology.as_deref().is_some_and(|t| t.starts_with(BODY_ID)), "{name}: {:?}", m.topology);
        let r = validate_mesh(&m);
        let errors: Vec<String> = r.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| format!("{}: {}", d.code, d.message)).collect();
        assert!(errors.is_empty(), "{name}: {errors:?}");
        assert_eq!((r.boundary_edges, r.non_manifold_edges, r.non_manifold_vertices, r.inconsistent_winding), (0, 0, 0, 0), "{name}");
        assert_eq!(r.connected_components as usize, 1 + m.parts.len(), "{name}");
        assert!(r.volume > 0.0, "{name}: wound inward");
        // The trunk, the sole, the tails and the limbs do not cross themselves or each other.
        // Left out: the head cage, and the limb junctions (the hip and shoulder patches and the
        // first limb bone meeting the trunk there), where every existing archetype still has
        // small crossings (WG-4623).
        let id = |t: u32| m.part_ids[m.vertex_part[m.indices[3 * t as usize] as usize] as usize].as_str();
        let known = |t: u32| id(t).starts_with("head") || id(t).ends_with("/hip") || id(t).ends_with("/shoulder");
        let junction = |a: u32, b: u32| {
            let (x, y) = (id(a), id(b));
            (x.starts_with("body/trunk") && y.ends_with("/upper")) || (y.starts_with("body/trunk") && x.ends_with("/upper"))
        };
        let crossing: Vec<(&str, &str)> =
            surface_intersections(&m, 100_000).into_iter().filter(|&(a, b)| !known(a) && !known(b) && !junction(a, b)).map(|(a, b)| (id(a), id(b))).collect();
        assert!(crossing.is_empty(), "{name}: {} body triangle pairs cross, e.g. {:?}", crossing.len(), &crossing[..crossing.len().min(5)]);
    }
}

#[test]
fn a_body_without_limbs_has_no_limb_chain_and_wings_are_blades_not_chains() {
    let g = adult(&species("gastropod"));
    let (m, _) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert!(m.groups.contains_key("chain.trunk"));
    assert!(!m.groups.keys().any(|k| k.starts_with("chain.") && k != "chain.trunk"), "{:?}", m.groups.keys().collect::<Vec<_>>());

    let g = adult(&species("avian"));
    let (m, _) = synthesize_mesh_with_stats(&g, MeshQuality::Low).expect("synthesis");
    assert!(!m.groups.keys().any(|k| k.starts_with("chain.wing")), "a wing is not a body chain");
    for side in ["left", "right"] {
        for bone in ["upper", "fore", "hand"] {
            assert!(m.parts.iter().any(|p| p.name.ends_with(&format!("wing.{side}:wing.{bone}"))), "no {side} {bone} blade");
        }
    }
}
