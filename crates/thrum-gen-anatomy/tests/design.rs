//! The design solve: archetype character sheets (docs/organism.md 12.1, docs/geometry.md "Design").

mod common;

use common::*;
use std::collections::BTreeMap;
use thrum_gen_anatomy::feature_gain;
use thrum_gen_core::species::Archetype;
use thrum_gen_core::{fx, AnatomyGraph, AnatomyNode, Design, Part, PartKind, SpeciesDefinition, StructureKind};

fn design(g: &AnatomyGraph) -> &Design {
    g.design.as_ref().unwrap_or_else(|| panic!("{}: no design recorded", g.family))
}

/// The target the solve aims at: `value + band (2n - 1) + design.<name>` plus the juvenile offset
/// of the species (scaled by `1 - growth`), the trunk depth held inside the family band.
fn target(sp: &SpeciesDefinition, e: &Env, archetype: &str, name: &str) -> Option<f32> {
    let a = sp.archetypes.iter().find(|a| a.id == archetype)?;
    let t = a.targets.get(name)?;
    let n = t
        .trait_id
        .as_ref()
        .and_then(|id| {
            let d = sp.traits.get(id)?;
            let v = e.lookup(&format!("trait.{id}"))?.to_f32();
            let (lo, hi) = (d.min.to_f32(), d.max.to_f32());
            Some(if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.5 })
        })
        .unwrap_or(0.5);
    let shift = e.lookup(&format!("p.design.{name}")).map_or(0.0, |v| v.to_f32());
    let young = 1.0 - e.lookup("growth").map_or(1.0, |g| g.to_f32());
    let offset = a.targets.get(&format!("juvenile.{name}")).map_or(0.0, |j| j.value.to_f32()) * young;
    let mut value = t.value.to_f32() + t.band.to_f32() * (2.0 * n - 1.0) + shift + offset;
    if let (true, Some(f)) = (name == "trunk_depth", a.targets.get("family.trunk_depth")) {
        let (lo, hi) = (f.value.to_f32() - f.band.to_f32(), f.value.to_f32() + f.band.to_f32());
        value = value.clamp(lo, hi + 0.06 * young);
    }
    if let (true, Some(f)) = (name == "leg_clearance", a.targets.get("family.leg_clearance")) {
        value = value.clamp(f.value.to_f32() - f.band.to_f32(), f.value.to_f32() + f.band.to_f32());
    }
    Some(value)
}

fn adaptation_programs(sp: &SpeciesDefinition) -> Vec<Vec<(String, f64)>> {
    let mut ids: Vec<String> = sp.responses.iter().map(|r| r.target.clone()).filter(|t| t != "pigment").collect();
    ids.sort();
    ids.dedup();
    let mut out: Vec<Vec<(String, f64)>> = vec![Vec::new()];
    out.extend(ids.into_iter().map(|a| vec![(a, 1.0)]));
    out
}

fn natural(sp: &SpeciesDefinition, traits: &BTreeMap<String, f64>, growth: f64, adapt: &[(String, f64)]) -> Vec<String> {
    let mut out = Vec::new();
    if growth >= 0.5 && traits.get("horn_potential").copied().unwrap_or(0.0) > 0.3 {
        out.push("horns".to_string());
    }
    let fin = if sp.family == "biped" { 0.6 } else { 0.55 };
    if adapt.iter().any(|(k, a)| k == "aquatic" && *a > fin) {
        out.push("dorsal_fin".to_string());
    }
    out
}

/// Length ratios are solved directly; the mass rhythm is solved through bounded scales.
fn tolerance(name: &str, t: f32) -> f32 {
    match name {
        "haunch_mass" | "head_mass" => 0.25 * t.abs(),
        _ => (0.12 * t.abs()).max(0.05),
    }
}

const SOLVED: [&str; 9] = ["leg_clearance", "trunk_depth", "haunch_mass", "neck_trunk", "heads_tall", "hind_fore", "tail_body", "ear_head", "horn_head"];

#[test]
fn solved_ratios_land_in_their_design_bands_and_legs_clear_the_belly() {
    for sp in [quadruped(), biped()] {
        let all = corners(&sp);
        let trait_sets = vec![BTreeMap::new(), all[0].clone(), all[1].clone()];
        let mut cases = 0;
        for traits in &trait_sets {
            for growth in [0.0, 1.0] {
                for adapt in adaptation_programs(&sp) {
                    for (family, shape) in families(&sp) {
                        let mut spec = Spec { traits: traits.clone(), growth, adapt: adapt.clone(), ..Spec::default() }.shape(&shape);
                        spec.features = natural(&sp, traits, growth, &adapt);
                        let e = make_env(&sp, &spec);
                        let g = compile(&sp, &e, &e.state()).unwrap_or_else(|err| panic!("{} {family} {growth} {adapt:?}: {err} {:?}", sp.id, err.diagnostics));
                        let d = design(&g);
                        assert_eq!(d.archetype, family, "the nearest archetype to a family's own axes is that family");
                        // A decorative structure shortened to clear a crossing leaves its band.
                        let shortened = |id: &str| g.repairs.iter().any(|r| r.structure == id && r.parameter == "length");
                        for name in SOLVED {
                            let Some(mut t) = target(&sp, &e, &d.archetype, name) else { continue };
                            let Some(&got) = d.ratios.get(name) else { continue };
                            match name {
                                "ear_head" if shortened("ear") => continue,
                                "ear_head" => t *= feature_gain(&d.motif, "ears"),
                                "horn_head" if growth < 1.0 || shortened("horn") => continue,
                                "horn_head" => t *= feature_gain(&d.motif, "horns"),
                                "leg_clearance" => t = t.clamp(0.1, 0.85),
                                _ => {}
                            }
                            let tol = tolerance(name, t);
                            assert!((got - t).abs() <= tol, "{} {family} growth {growth} {adapt:?} {traits:?}: {name} {got} not within {t} ± {tol}", sp.id);
                        }
                        let aquatic = adapt.iter().any(|(k, _)| k == "aquatic");
                        let clearance = d.ratios.get("leg_clearance").copied().unwrap_or(0.0);
                        if !aquatic {
                            // The young are low to the ground.
                            let floor = if growth < 1.0 { 0.2 } else { 0.38 };
                            assert!(clearance >= floor, "{} {family} growth {growth} {adapt:?}: leg clearance {clearance}", sp.id);
                        }
                        cases += 1;
                    }
                }
            }
        }
        assert!(cases >= 40, "{}: {cases} cases", sp.id);
    }
}

/// Gesture control points with the first at the origin, in units of the chord.
fn normalised(gesture: &[[f32; 3]; 4]) -> [[f32; 2]; 4] {
    let o = gesture[0];
    let chord = ((gesture[3][1] - o[1]).powi(2) + (gesture[3][2] - o[2]).powi(2)).sqrt().max(1e-6);
    gesture.map(|p| [(p[2] - o[2]) / chord, (p[1] - o[1]) / chord])
}

#[test]
fn the_archetypes_differ_in_line_of_action_head_carriage_and_neck_angle() {
    for sp in [quadruped(), biped()] {
        let built: Vec<(String, AnatomyGraph)> = families(&sp).into_iter().map(|(f, shape)| (f.clone(), build(&sp, &Spec::adult().shape(&shape)))).collect();
        assert_eq!(built.len(), 4, "{}: four archetypes", sp.id);
        for (i, (fa, a)) in built.iter().enumerate() {
            let da = design(a);
            assert_eq!(&da.archetype, fa);
            assert!(da.gesture.iter().all(|p| p[0].abs() < 1e-4), "{fa}: the gesture lies in the side plane");
            for (fb, b) in &built[i + 1..] {
                let db = design(b);
                let (ga, gb) = (normalised(&da.gesture), normalised(&db.gesture));
                let diff = ga.iter().zip(&gb).map(|(p, q)| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt()).fold(0.0f32, f32::max);
                assert!(diff >= 0.08, "{}: {fa} and {fb} gestures differ by {diff}", sp.id);
                let r = |d: &Design, k: &str| d.ratios.get(k).copied().unwrap_or(f32::NAN);
                let (ha, hb) = (r(da, "head_height"), r(db, "head_height"));
                assert!((ha - hb).abs() >= 0.02, "{}: {fa} and {fb} carry the head at {ha} and {hb} of the withers", sp.id);
                let (na, nb) = (r(da, "neck_angle"), r(db, "neck_angle"));
                assert!((na - nb).abs() >= 2.0, "{}: {fa} and {fb} neck angles {na} and {nb}", sp.id);
            }
        }
    }
}

#[test]
fn the_motif_is_exaggerated_and_the_other_signature_features_held_back() {
    for sp in [quadruped(), biped()] {
        for (family, shape) in families(&sp) {
            let spec = Spec::adult().t("horn_potential", 0.9).f("horns").shape(&shape);
            let e = make_env(&sp, &spec);
            let g = compile(&sp, &e, &e.state()).unwrap_or_else(|err| panic!("{family}: {err} {:?}", err.diagnostics));
            let d = design(&g);
            for (feature, ratio) in [("ears", "ear_head"), ("horns", "horn_head")] {
                let id = if feature == "ears" { "ear" } else { "horn" };
                if g.repairs.iter().any(|r| r.structure == id && r.parameter == "length") {
                    continue;
                }
                let (Some(t), Some(&got)) = (target(&sp, &e, &d.archetype, ratio), d.ratios.get(ratio)) else { continue };
                let k = got / t;
                if d.motif == feature {
                    assert!(k >= 1.4, "{} {family}: motif {feature} only {k}x its design", sp.id);
                } else {
                    assert!(k <= 0.95, "{} {family}: {feature} is not the motif but {k}x its design", sp.id);
                }
            }
        }
    }
}

#[test]
fn signature_parts_carry_designed_lofts_and_keep_their_field_nodes() {
    for sp in [quadruped(), biped()] {
        for (family, shape) in families(&sp) {
            let g = build(&sp, &Spec::adult().t("horn_potential", 0.9).f("horns").a("aquatic", 1.0).f("dorsal_fin").shape(&shape));
            let d = design(&g);
            for kind in [StructureKind::Ear, StructureKind::Horn, StructureKind::Tail] {
                for n in g.nodes.iter().filter(|n| n.kind == kind) {
                    assert!(!n.segments.is_empty(), "{}: {} keeps its field segments", sp.id, n.id);
                    let lofts: Vec<_> = n.parts.iter().filter(|p| p.kind == PartKind::Loft).collect();
                    assert_eq!(lofts.len(), 1, "{} {family}: {} has one loft", sp.id, n.id);
                    let l = lofts[0];
                    assert!((5..=9).contains(&l.path.len()), "{}: {} loft path {}", sp.id, n.id, l.path.len());
                    assert_eq!(l.sections.len(), l.path.len());
                    assert!(l.sections.iter().all(|s| s[0] > 0.0 && s[1] > 0.0));
                    assert_eq!(l.params[3], 1.0, "the loft replaces the field surface");
                    let key = match kind {
                        StructureKind::Ear => "ear",
                        StructureKind::Horn => "horn",
                        _ => "tail",
                    };
                    assert_eq!(Some(&l.design), d.designs.get(key), "{}: {}", sp.id, n.id);
                }
            }
            // Pairs mirror: the right loft is the left one reflected across x = 0.
            for (left, right) in [("ear.left", "ear.right"), ("horn.left", "horn.right")] {
                let (Some(a), Some(b)) = (g.nodes.iter().find(|n| n.id == left), g.nodes.iter().find(|n| n.id == right)) else { continue };
                let la = a.parts.iter().find(|p| p.kind == PartKind::Loft);
                let lb = b.parts.iter().find(|p| p.kind == PartKind::Loft);
                if let (Some(la), Some(lb)) = (la, lb) {
                    for (p, q) in la.path.iter().zip(&lb.path) {
                        assert!((p[0] + q[0]).abs() < 1e-4 && (p[1] - q[1]).abs() < 1e-4 && (p[2] - q[2]).abs() < 1e-4);
                    }
                }
            }
        }
    }
}

#[test]
fn every_part_kind_has_at_least_three_designs_across_the_archetypes() {
    for sp in [quadruped(), biped()] {
        for part in ["ear", "horn", "tail", "muzzle", "crest"] {
            let mut seen: Vec<&str> = sp.archetypes.iter().filter_map(|a| a.designs.get(part).map(String::as_str)).collect();
            seen.sort();
            seen.dedup();
            assert!(seen.len() >= 3, "{}: {part} designs {seen:?}", sp.id);
        }
    }
}

#[test]
fn the_solve_is_deterministic_and_ignores_repairs_to_unrelated_structures() {
    let q = quadruped();
    let spec = Spec::adult().t("horn_potential", 0.9).f("horns").shape(&horned_shape(&q));
    let e = make_env(&q, &spec);
    let a = compile(&q, &e, &e.state()).unwrap_or_else(|err| panic!("{err} {:?}", err.diagnostics));
    let b = compile(&q, &e, &e.state()).unwrap_or_else(|err| panic!("{err} {:?}", err.diagnostics));
    assert_eq!(a.design, b.design);
    assert_eq!(a, b);

    // Crossing horns get repaired; nothing else about the design moves.
    let mut crossed = q.clone();
    if let Some(s) = crossed.body_plan.structures.iter_mut().find(|s| s.id == "horn") {
        s.params.insert("splay".to_string(), "-45".to_string());
    }
    let c = compile(&crossed, &e, &e.state()).unwrap_or_else(|err| panic!("{err} {:?}", err.diagnostics));
    assert!(c.repairs.iter().any(|r| r.structure == "horn"), "the crossing horns were repaired");
    let (da, dc) = (design(&a), design(&c));
    assert_eq!((&da.archetype, da.gesture, &da.motif, &da.designs), (&dc.archetype, dc.gesture, &dc.motif, &dc.designs));
    for (k, v) in &da.ratios {
        if k != "horn_head" {
            assert_eq!(Some(v), dc.ratios.get(k), "{k}");
        }
    }
}

#[test]
fn development_moves_the_ratios_but_not_the_archetype() {
    for sp in [quadruped(), biped()] {
        for (family, shape) in families(&sp) {
            let at = |growth: f64| build(&sp, &Spec::adult().growth(growth).shape(&shape));
            let (young, mid, old) = (at(0.0), at(0.5), at(1.0));
            let (dy, dm, dold) = (design(&young), design(&mid), design(&old));
            assert_eq!(dy.archetype, family);
            assert_eq!((&dm.archetype, &dold.archetype), (&family, &family));
            let heads = |d: &Design| d.ratios.get("heads_tall").copied().unwrap_or(f32::NAN);
            assert!(heads(dy) + 0.3 < heads(dold), "{} {family}: {} heads tall young, {} adult", sp.id, heads(dy), heads(dold));
            assert!(heads(dy) <= heads(dm) + 1e-3 && heads(dm) <= heads(dold) + 1e-3, "{} {family}: heads tall grows monotonically", sp.id);
            let clear = |d: &Design| d.ratios.get("leg_clearance").copied().unwrap_or(f32::NAN);
            assert!((clear(dy) - clear(dold)).abs() > 0.005, "{} {family}: leg clearance develops", sp.id);
        }
    }
}

// ------------------------------------------------------------------ family bands and carriage

fn node<'a>(g: &'a AnatomyGraph, id: &str) -> &'a AnatomyNode {
    g.node(id).unwrap_or_else(|| panic!("node `{id}` missing"))
}

fn ratio(g: &AnatomyGraph, name: &str) -> f32 {
    design(g).ratios.get(name).copied().unwrap_or(f32::NAN)
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn path_len(p: &Part) -> f32 {
    p.path.windows(2).map(|w| dist(w[0], w[1])).sum()
}

fn loft_of(n: &AnatomyNode) -> &Part {
    n.parts.iter().find(|p| p.kind == PartKind::Loft).unwrap_or_else(|| panic!("{} has no loft", n.id))
}

fn archetype<'a>(sp: &'a SpeciesDefinition, id: &str) -> &'a Archetype {
    sp.archetypes.iter().find(|a| a.id == id).unwrap_or_else(|| panic!("no archetype `{id}`"))
}

/// Elevation of the muzzle axis above horizontal, in degrees, measured on the head bones.
fn nose_pitch(g: &AnatomyGraph) -> f32 {
    let m = &node(g, "head").segments[1];
    let d = [m.end[0] - m.start[0], m.end[1] - m.start[1], m.end[2] - m.start[2]];
    d[1].atan2((d[0] * d[0] + d[2] * d[2]).sqrt()).to_degrees()
}

#[test]
fn every_archetype_declares_the_same_family_and_a_disagreeing_species_is_refused() {
    for sp in [quadruped(), biped()] {
        let shared = |a: &Archetype| -> Vec<(String, f32, f32)> {
            a.targets
                .iter()
                .filter(|(k, _)| k.starts_with("family.") || k.starts_with("juvenile."))
                .map(|(k, t)| (k.clone(), t.value.to_f32(), t.band.to_f32()))
                .collect()
        };
        let first = shared(&sp.archetypes[0]);
        for name in ["head_trunk", "trunk_depth", "clearance_depth", "head_height", "nose_pitch", "neck_pitch"] {
            assert!(first.iter().any(|k| k.0 == format!("family.{name}")), "{}: family.{name} is declared", sp.id);
        }
        for name in ["leg_clearance", "heads_tall", "trunk_depth", "muzzle_length", "eye_size"] {
            assert!(first.iter().any(|k| k.0 == format!("juvenile.{name}")), "{}: juvenile.{name} is declared", sp.id);
        }
        for a in &sp.archetypes {
            assert_eq!(shared(a), first, "{}: {} declares another family", sp.id, a.id);
            let t = &a.targets["trunk_depth"];
            let f = &a.targets["family.trunk_depth"];
            assert!(t.value.to_f32() - t.band.to_f32() >= f.value.to_f32() - f.band.to_f32());
            assert!(t.value.to_f32() + t.band.to_f32() <= f.value.to_f32() + f.band.to_f32());
        }

        // One archetype with another band, or a target outside the band: no design is solved.
        let mut odd = sp.clone();
        odd.archetypes[1].targets.get_mut("family.head_trunk").expect("declared").band = fx(0.01);
        let e = make_env(&odd, &Spec::adult());
        let err = compile(&odd, &e, &e.state()).expect_err("archetypes with different families are refused");
        assert_eq!(err.code, "anatomy.family", "{err}");

        let mut outside = sp.clone();
        outside.archetypes[0].targets.get_mut("trunk_depth").expect("declared").value = fx(0.99);
        let e = make_env(&outside, &Spec::adult());
        let err = compile(&outside, &e, &e.state()).expect_err("a target outside the family band is refused");
        assert_eq!(err.code, "anatomy.family", "{err}");
    }
}

#[test]
fn family_bands_hold_for_every_archetype_at_adult_growth() {
    for sp in [quadruped(), biped()] {
        let mut trait_sets: Vec<BTreeMap<String, f64>> = vec![BTreeMap::new()];
        trait_sets.extend(corners(&sp));
        for traits in &trait_sets {
            for (family, shape) in families(&sp) {
                let a = archetype(&sp, &family);
                let g = build(&sp, &Spec { traits: traits.clone(), growth: 1.0, ..Spec::default() }.shape(&shape));
                for name in ["head_trunk", "trunk_depth", "clearance_depth", "head_height", "nose_pitch"] {
                    let t = &a.targets[&format!("family.{name}")];
                    let (lo, hi) = (t.value.to_f32() - t.band.to_f32(), t.value.to_f32() + t.band.to_f32());
                    let got = ratio(&g, name);
                    assert!(got >= lo && got <= hi, "{} {family} {traits:?}: {name} {got} is outside the family band {lo}..{hi}", sp.id);
                }
            }
        }
    }
}

#[test]
fn no_archetype_points_its_nose_up_and_the_muzzle_line_stays_below_the_skull() {
    for sp in [quadruped(), biped()] {
        let check = |spec: Spec, what: &str| {
            let g = build(&sp, &spec);
            let pitch = nose_pitch(&g);
            assert!(pitch <= 15.0, "{} {what}: the muzzle points {pitch} degrees above horizontal", sp.id);
            let (nose, poll) = (g.landmarks["nose"].position[1], g.landmarks["poll"].position[1]);
            assert!(nose <= poll + 1e-4, "{} {what}: the nose ({nose}) is above the top of the skull ({poll})", sp.id);
        };
        for (family, shape) in families(&sp) {
            for growth in [0.0, 0.5, 1.0] {
                for adapt in adaptation_programs(&sp) {
                    check(Spec { growth, adapt: adapt.clone(), ..Spec::default() }.shape(&shape), &format!("{family} growth {growth} {adapt:?}"));
                }
            }
            for traits in corners(&sp) {
                check(Spec { traits: traits.clone(), growth: 1.0, ..Spec::default() }.shape(&shape), &format!("{family} {traits:?}"));
            }
        }
    }
}

// ------------------------------------------------------------------ signature features

#[test]
fn the_horns_feature_shows_horns_on_the_crown_clear_of_the_ears_and_larger_as_the_motif() {
    for sp in [quadruped(), biped()] {
        let mut motif_ratios: Vec<(String, bool, f32)> = Vec::new();
        for (family, shape) in families(&sp) {
            for potential in [0.9, 0.35] {
                let g = build(&sp, &Spec::adult().t("horn_potential", potential).f("horns").shape(&shape));
                let d = design(&g);
                if hornless(&sp, &d.archetype) {
                    // An archetype designed without horns leaves them out whatever the potential.
                    assert!(g.nodes.iter().all(|n| n.kind != StructureKind::Horn), "{} {family}: horns on a hornless design", sp.id);
                    continue;
                }
                let horn = loft_of(node(&g, "horn.left"));
                assert!(!horn.design.is_empty(), "{} {family}: the horn loft names its design", sp.id);
                assert_eq!(Some(&horn.design), d.designs.get("horn"));
                let head = node(&g, "head").chain_length();
                let share = path_len(horn) / head;
                assert!(share >= 0.15, "{} {family} potential {potential}: horns are only {share} of the head length", sp.id);
                // On the crown: well away from the ears, and higher than their roots.
                let ear = loft_of(node(&g, "ear.left"));
                assert!(
                    dist(horn.path[0], ear.path[0]) >= 0.2 * head,
                    "{} {family}: horn root {:?} is too near the ear root {:?}",
                    sp.id,
                    horn.path[0],
                    ear.path[0]
                );
                assert!(horn.path[0][1] > ear.path[0][1], "{} {family}: the horns grow above the ears", sp.id);
                // A horn shortened to clear an ear is a repair, not the design.
                let shortened = g.repairs.iter().any(|r| r.structure == "horn" && r.parameter == "length");
                if potential > 0.5 && !shortened {
                    motif_ratios.push((family.clone(), d.motif == "horns", share));
                }
            }
        }
        // As the motif the horns are clearly larger than where they are held back.
        for (family, motif, share) in motif_ratios.iter().filter(|r| r.1) {
            assert!(*motif);
            for (other, _, theirs) in motif_ratios.iter().filter(|r| !r.1) {
                assert!(*share >= 1.2 * theirs, "{} {family} (motif horns) {share} vs {other} {theirs}", sp.id);
            }
        }
        assert!(sp.archetypes.iter().any(|a| a.motif == "horns"), "{}: an archetype has horns as its motif", sp.id);
    }
}

// ------------------------------------------------------------------ growth

#[test]
fn adults_differ_from_juveniles_in_leg_length_and_head_size() {
    for sp in [quadruped(), biped()] {
        for (family, shape) in families(&sp) {
            let at = |growth: f64| build(&sp, &Spec::adult().growth(growth).shape(&shape));
            let (young, adult) = (at(0.0), at(1.0));
            let (ly, la) = (ratio(&young, "leg_depth"), ratio(&adult, "leg_depth"));
            assert!(la >= 1.3 * ly, "{} {family}: leg length over trunk depth {ly} young, {la} adult", sp.id);
            let (hy, ha) = (ratio(&young, "head_trunk"), ratio(&adult, "head_trunk"));
            assert!(ha <= 0.92 * hy, "{} {family}: head over trunk {hy} young, {ha} adult", sp.id);
        }
    }
}

// ------------------------------------------------------------------ histories

#[test]
fn aquatic_adds_a_dorsal_fin_a_broad_flat_tail_and_shorter_legs() {
    for sp in [quadruped(), biped()] {
        for (family, shape) in families(&sp) {
            let plain = build(&sp, &Spec::adult().f("dorsal_fin").shape(&shape));
            let wet = build(&sp, &Spec::adult().a("aquatic", 1.0).f("dorsal_fin").shape(&shape));
            let depth = ratio(&wet, "trunk_depth") * node(&wet, "torso").chain_length();
            let fin = loft_of(node(&wet, "fin.dorsal"));
            // The fin stands out of the back along its normal (backward on an upright spine).
            let height = dist(fin.path[fin.path.len() - 1], fin.path[0]);
            assert!(height >= 0.2 * depth, "{} {family}: the dorsal fin is {height} tall on a trunk {depth} deep", sp.id);
            assert!(!fin.design.is_empty());
            assert!(path_len(fin) > 2.0 * path_len(loft_of(node(&plain, "fin.dorsal"))), "{} {family}: the fin grows with the adaptation", sp.id);

            // The flattest section of the tail: depth over width.
            let flatness = |g: &AnatomyGraph| {
                let t = loft_of(node(g, "tail"));
                t.sections.iter().map(|q| q[1] / q[0]).fold(f32::MAX, f32::min)
            };
            // Broad: wider on average along its length (both can reach the hip cap at their fullest).
            let widest = |g: &AnatomyGraph| {
                let t = loft_of(node(g, "tail"));
                t.sections.iter().map(|q| q[0]).sum::<f32>() / t.sections.len() as f32
            };
            assert!(flatness(&wet) < 0.8 * flatness(&plain), "{} {family}: the aquatic tail is flat", sp.id);
            assert!(widest(&wet) >= widest(&plain), "{} {family}: the aquatic tail is broad", sp.id);

            let leg = |g: &AnatomyGraph| ratio(g, "leg_depth");
            assert!(leg(&wet) < 0.9 * leg(&plain), "{} {family}: aquatic legs are shorter", sp.id);
            if sp.family == "quadruped" {
                assert!(node(&wet, "neck").chain_length() < 0.8 * node(&plain, "neck").chain_length(), "{family}: a sleek neck");
            }
        }
    }
}

#[test]
fn highland_grows_longer_legs_a_deeper_chest_longer_horns_and_a_chest_ruff() {
    let q = quadruped();
    for (family, shape) in families(&q) {
        let plain = build(&q, &Spec::adult().t("horn_potential", 0.9).f("horns").shape(&shape));
        let high = build(&q, &Spec::adult().t("horn_potential", 0.9).f("horns").a("highland", 1.0).shape(&shape));
        let leg = |g: &AnatomyGraph| node(g, "leg.front.left").chain_length() / node(g, "torso").chain_length();
        assert!(leg(&high) > 1.03 * leg(&plain), "{family}: longer legs ({} against {})", leg(&high), leg(&plain));
        assert!(ratio(&high, "trunk_depth") > ratio(&plain, "trunk_depth") + 0.02, "{family}: a deeper chest");
        if !hornless(&q, &design(&plain).archetype) {
            let horn = |g: &AnatomyGraph| path_len(loft_of(node(g, "horn.left")));
            assert!(horn(&high) > 1.1 * horn(&plain), "{family}: longer horns");
        }
        let count = |g: &AnatomyGraph, site: &str| node(g, "neck").parts.iter().filter(|p| p.kind == PartKind::Clump && p.design == site).count();
        // A ruff designed as layered fur lobes replaces the chest and throat clumps.
        let lobes = node(&high, "neck").parts.iter().filter(|p| p.name.starts_with("lobe.ruff.")).count();
        if lobes > 0 {
            assert!(lobes >= 6, "{family}: {lobes} ruff lobes");
            continue;
        }
        for site in ["chest", "throat"] {
            let n = count(&high, site);
            assert!((3..=7).contains(&n), "{family}: {n} {site} clumps");
        }
    }
}

#[test]
fn tails_stay_narrower_than_the_hips_round_to_oval_with_a_clear_root() {
    for sp in [quadruped(), biped()] {
        for (family, shape) in families(&sp) {
            for adapt in [vec![], vec![("aquatic".to_string(), 1.0)], vec![("insulation".to_string(), 1.0)]] {
                let g = build(&sp, &Spec { growth: 1.0, adapt: adapt.clone(), ..Spec::default() }.shape(&shape));
                let torso = &node(&g, "torso").segments[0];
                let hip = 2.0 * torso.radii_start[0].max(torso.radii_end[0]);
                let tail = loft_of(node(&g, "tail"));
                let widest = tail.sections.iter().map(|q| q[0]).fold(0.0f32, f32::max);
                for q in &tail.sections {
                    assert!(q[0] <= 0.45 * hip + 1e-5, "{} {family} {adapt:?}: tail half-width {} over the hip cap {}", sp.id, q[0], 0.45 * hip);
                    let oval = q[1] / q[0];
                    assert!((0.49..=1.41).contains(&oval), "{} {family} {adapt:?}: tail section is {oval} as deep as wide", sp.id);
                }
                assert!(
                    tail.sections[0][0] <= 0.9 * widest,
                    "{} {family} {adapt:?}: the tail root ({}) is not narrower than its widest point ({widest})",
                    sp.id,
                    tail.sections[0][0]
                );
            }
        }
    }
}

// ------------------------------------------------------------------ feet and fur

#[test]
fn hooves_and_paddles_are_explicit_foot_cages_one_per_hoof_and_one_per_foot() {
    let q = quadruped();
    let high = build(&q, &Spec::adult().a("highland", 1.0));
    for n in high.nodes.iter().filter(|n| n.kind == StructureKind::Limb) {
        assert!(n.parts.iter().all(|p| !p.name.starts_with("hoof.")), "{}: no cylindrical hoof parts", n.id);
        let cages: Vec<&Part> = n.parts.iter().filter(|p| p.kind == PartKind::FootCage).collect();
        assert_eq!(cages.len(), 2, "{}: one cage per hoof", n.id);
        for c in &cages {
            assert_eq!((c.design.as_str(), c.zone.as_str()), ("hoof", "hoof"));
            let (width, length, height) = (2.0 * c.size[0], 2.0 * c.size[1], 2.0 * c.size[2]);
            assert!((width / length - 0.8).abs() < 0.02, "{}: hoof width {width} over length {length}", n.id);
            assert!((height / length - 0.45).abs() < 0.02, "{}: hoof height {height} over length {length}", n.id);
            assert!((c.center[1] - c.size[2]).abs() < 1e-5, "{}: the hoof stands on y = 0", n.id);
            assert_eq!((c.path.len(), c.sections.len()), (5, 5));
        }
        assert!((cages[0].center[0] - cages[1].center[0]).abs() >= cages[0].size[0] + cages[1].size[0], "{}: the two hooves do not overlap", n.id);
    }

    for sp in [quadruped(), biped()] {
        let wet = build(&sp, &Spec::adult().a("aquatic", 1.0));
        let feet: Vec<&AnatomyNode> = wet.nodes.iter().filter(|n| n.kind == StructureKind::Limb && n.role.starts_with("locomotion.")).collect();
        assert!(feet.len() >= 2);
        let mut rects: Vec<(String, [f32; 4])> = Vec::new();
        for n in &feet {
            let cages: Vec<&Part> = n.parts.iter().filter(|p| p.kind == PartKind::FootCage).collect();
            assert_eq!(cages.len(), 1, "{}: one paddle per webbed foot", n.id);
            let c = cages[0];
            assert_eq!(c.design, "paddle");
            let (width, length, thick) = (2.0 * c.size[0], 2.0 * c.size[1], 2.0 * c.size[2]);
            assert!((length / width - 1.3).abs() < 0.02, "{}: paddle length {length} over width {width}", n.id);
            assert!((thick / width - 0.35).abs() < 0.01, "{}: paddle thickness {thick} over width {width}", n.id);
            assert!((c.center[1] - c.size[2]).abs() < 1e-5, "{}: the paddle lies on y = 0", n.id);
            // Its footprint is that foot's own toes.
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for b in n.blobs.iter().filter(|b| b.name.starts_with("toe.")) {
                let reach = (0..3).map(|j| (b.axes[j][0] * b.radii[j]).powi(2)).sum::<f32>().sqrt();
                lo = lo.min(b.center[0] - reach);
                hi = hi.max(b.center[0] + reach);
            }
            assert!((c.center[0] - 0.5 * (lo + hi)).abs() < 1e-4 && c.size[0] <= 0.5 * (hi - lo) + 1e-4, "{}: footprint from the toes", n.id);
            assert!(c.size[0] <= 0.45 * c.center[0].abs() + 1e-4, "{}: the paddle stays on its own side", n.id);
            rects.push((n.id.clone(), [c.center[0] - c.size[0], c.center[0] + c.size[0], c.center[2] - c.size[1], c.center[2] + c.size[1]]));
        }
        for (i, (a, ra)) in rects.iter().enumerate() {
            for (b, rb) in &rects[i + 1..] {
                let apart = ra[1] <= rb[0] || rb[1] <= ra[0] || ra[3] <= rb[2] || rb[3] <= ra[2];
                assert!(apart, "{}: the paddles of {a} and {b} overlap", sp.id);
            }
        }
    }
}

#[test]
fn fur_clumps_come_three_to_seven_to_a_site_varied_rooted_and_clear_of_the_ground() {
    let q = quadruped();
    let soft = families(&q).into_iter().find(|f| f.0 == "soft").expect("the soft family").1;
    let shaggy = build(&q, &Spec::adult().t("mane_potential", 1.0).t("coat_thickness", 1.0).a("insulation", 1.0).shape(&soft));
    let mut sites: BTreeMap<(String, String), Vec<&Part>> = BTreeMap::new();
    for n in &shaggy.nodes {
        // Fur lobes (design `lobe`) are their own construction, not clumps.
        for p in n.parts.iter().filter(|p| p.kind == PartKind::Clump && p.design != "lobe") {
            let site = p.name.strip_prefix("clump.").and_then(|r| r.rsplit_once('.')).map(|(s, _)| s.to_string()).expect("clump name");
            assert!(!p.design.is_empty() && !p.zone.is_empty());
            assert_eq!((p.path.len(), p.sections.len()), (5, 5), "{}:{}", n.id, p.name);
            let first = p.sections[0];
            let last = p.sections[4];
            assert!(last[0] < first[0] && last[1] < first[1], "{}:{} tapers", n.id, p.name);
            assert!(dist(p.path[0], p.path[4]) > 1.5 * first[0], "{}:{} is a tuft, not a speck", n.id, p.name);
            for (q, s) in p.path.iter().zip(&p.sections) {
                assert!(q[1] - s[0].max(s[1]) > 0.005, "{}:{} touches the ground", n.id, p.name);
            }
            sites.entry((n.id.clone(), site)).or_default().push(p);
        }
    }
    for (node_id, site) in [
        ("head", "cheek.left"),
        ("head", "cheek.right"),
        ("neck", "chest"),
        ("neck", "throat"),
        ("leg.front.left", "elbow"),
        ("leg.front.right", "elbow"),
        ("tail", "tail_tip"),
    ] {
        // A site the design covers with fur lobes (the soft ruff, a lobed tail tip) has lobes there instead.
        let lobed = |prefix: &str| shaggy.nodes.iter().find(|n| n.id == node_id).is_some_and(|n| n.parts.iter().any(|p| p.name.starts_with(prefix)));
        if (node_id == "neck" && lobed("lobe.ruff.")) || (node_id == "tail" && lobed("lobe.tip.")) {
            continue;
        }
        let clumps = sites.get(&(node_id.to_string(), site.to_string())).unwrap_or_else(|| panic!("no {site} clumps on {node_id}"));
        assert!((3..=7).contains(&clumps.len()), "{node_id} {site}: {} clumps", clumps.len());
        let lengths: Vec<f32> = clumps.iter().map(|p| path_len(p)).collect();
        let (lo, hi) = (lengths.iter().copied().fold(f32::MAX, f32::min), lengths.iter().copied().fold(0.0f32, f32::max));
        assert!(hi - lo > 1e-4, "{node_id} {site}: sizes vary");
    }
    for ((node_id, site), clumps) in &sites {
        assert!(clumps.len() <= 7, "{node_id} {site}: {} clumps", clumps.len());
    }
    // Mirror pairs: the right elbow clumps are the left ones reflected.
    let left = &sites[&("leg.front.left".to_string(), "elbow".to_string())];
    let right = &sites[&("leg.front.right".to_string(), "elbow".to_string())];
    assert_eq!(left.len(), right.len());
    for (a, b) in left.iter().zip(right.iter()) {
        for (p, q) in a.path.iter().zip(&b.path) {
            assert!((p[0] + q[0]).abs() < 1e-5 && (p[1] - q[1]).abs() < 1e-5 && (p[2] - q[2]).abs() < 1e-5);
        }
    }
}

#[test]
fn the_soft_archetype_has_no_horns_and_a_horned_archetype_still_does() {
    let q = quadruped();
    let soft = families(&q).into_iter().find(|(f, _)| f == "soft").expect("soft family").1;
    let g = build(&q, &Spec::adult().t("horn_potential", 0.9).f("horns").shape(&soft));
    assert_eq!(design(&g).archetype, "soft");
    assert!(g.nodes.iter().all(|n| n.structure != "horn" && n.kind != StructureKind::Horn), "the soft archetype builds no horn parts");
    let keen = families(&q).into_iter().find(|(f, _)| f == "keen").expect("keen family").1;
    let g = build(&q, &Spec::adult().t("horn_potential", 0.9).f("horns").shape(&keen));
    assert_eq!(design(&g).archetype, "keen");
    assert!(g.node("horn.left").is_some() && g.node("horn.right").is_some(), "a horned archetype keeps its horns");
}
