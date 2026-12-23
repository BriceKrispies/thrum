//! The designed body form (docs/organism.md, section 13).

mod common;

use common::*;
use glam::Vec3;
use thrum_gen_core::{fx, AnatomyGraph, FormChain, FormSection, SpeciesDefinition, StructureKind};

fn adaptations(sp: &SpeciesDefinition) -> Vec<String> {
    let mut ids: Vec<String> = sp.responses.iter().map(|r| r.target.clone()).filter(|t| t != "pigment").collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Every archetype of `sp` at growth 0, 0.5 and 1, and under each adaptation at 1.0 (growth 1).
fn creatures(sp: &SpeciesDefinition) -> Vec<(String, AnatomyGraph)> {
    let mut out = Vec::new();
    for (family, shape) in families(sp) {
        let mut programs: Vec<(f64, Vec<(String, f64)>)> = vec![(0.0, vec![]), (0.5, vec![]), (1.0, vec![])];
        programs.extend(adaptations(sp).into_iter().map(|a| (1.0, vec![(a, 1.0)])));
        for (growth, adapt) in programs {
            let spec = Spec { growth, adapt: adapt.clone(), ..Spec::default() }.shape(&shape);
            let g = build(sp, &spec);
            assert_eq!(g.design.as_ref().map(|d| d.archetype.as_str()), Some(family.as_str()), "{} growth {growth} {adapt:?}", sp.id);
            out.push((format!("{} {family} growth {growth} {adapt:?}", sp.id), g));
        }
    }
    out
}

fn adult_of(sp: &SpeciesDefinition, family: &str) -> AnatomyGraph {
    let (_, shape) = families(sp).into_iter().find(|(f, _)| f == family).expect("family exists");
    build(sp, &Spec::adult().shape(&shape))
}

fn chain<'a>(g: &'a AnatomyGraph, id: &str) -> &'a FormChain {
    g.form.as_ref().and_then(|f| f.chains.iter().find(|c| c.id == id)).unwrap_or_else(|| panic!("{}: no chain `{id}`", g.family))
}

fn station<'a>(c: &'a FormChain, name: &str) -> &'a FormSection {
    let i = *c.stations.get(name).unwrap_or_else(|| panic!("chain `{}` has no station `{name}`: {:?}", c.id, c.stations));
    &c.sections[i as usize]
}

fn v(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

fn depth(s: &FormSection) -> f32 {
    s.top + s.bottom
}

fn is_limb(g: &AnatomyGraph, id: &str) -> bool {
    g.nodes.iter().any(|n| n.id == id && n.kind == StructureKind::Limb)
}

#[test]
fn every_creature_has_a_well_formed_body_form() {
    for sp in [quadruped(), biped()] {
        let all = creatures(&sp);
        assert!(all.len() >= 12, "{}: {} creatures", sp.id, all.len());
        for (label, g) in &all {
            let form = g.form.as_ref().unwrap_or_else(|| panic!("{label}: no form"));
            let expected = 1 + g.nodes.iter().filter(|n| matches!(n.kind, StructureKind::Limb | StructureKind::Tail)).count();
            assert_eq!(form.chains.len(), expected, "{label}: one chain for the trunk, every limb and the tail");
            assert!(chain(g, "trunk").parent.is_none(), "{label}");
            for n in g.nodes.iter().filter(|n| matches!(n.kind, StructureKind::Limb | StructureKind::Tail)) {
                let c = chain(g, &n.id);
                assert_eq!(c.parent.as_deref(), Some("trunk"), "{label}: {}", c.id);
                assert_eq!(c.nodes, vec![n.id.clone()], "{label}");
            }
            for c in &form.chains {
                let at = |i: usize| format!("{label}: chain `{}` section {i}", c.id);
                assert!(c.sections.len() >= 4, "{label}: chain `{}` has {} sections", c.id, c.sections.len());
                assert!((0.0..=1.0).contains(&c.joins_at), "{label}: {} joins at {}", c.id, c.joins_at);
                for (name, &i) in &c.stations {
                    assert!((i as usize) < c.sections.len(), "{label}: station `{name}` of `{}`", c.id);
                }
                for (i, s) in c.sections.iter().enumerate() {
                    let numbers = [
                        s.center[0],
                        s.center[1],
                        s.center[2],
                        s.tangent[0],
                        s.tangent[1],
                        s.tangent[2],
                        s.up[0],
                        s.up[1],
                        s.up[2],
                        s.half_width,
                        s.top,
                        s.bottom,
                        s.round_top,
                        s.round_bottom,
                        s.taper_top,
                        s.taper_bottom,
                        s.plane,
                    ];
                    assert!(numbers.iter().all(|x| x.is_finite()), "{}: not finite {s:?}", at(i));
                    assert!(s.half_width > 0.0 && s.top > 0.0 && s.bottom > 0.0, "{}: extents {s:?}", at(i));
                    assert!((1.2..=4.0).contains(&s.round_top) && (1.2..=4.0).contains(&s.round_bottom), "{}: exponents {s:?}", at(i));
                    assert!((0.2..=1.0).contains(&s.taper_top) && (0.2..=1.0).contains(&s.taper_bottom), "{}: tapers {s:?}", at(i));
                    assert!((0.0..=1.0).contains(&s.plane), "{}: plane {s:?}", at(i));
                    assert!((v(s.tangent).length() - 1.0).abs() < 1e-3, "{}: tangent not unit", at(i));
                    assert!((v(s.up).length() - 1.0).abs() < 1e-3, "{}: up not unit", at(i));
                    assert!(v(s.tangent).dot(v(s.up)).abs() < 1e-3, "{}: frame not orthogonal", at(i));
                    if i > 0 {
                        let p = &c.sections[i - 1];
                        let turn = v(p.tangent).dot(v(s.tangent)).clamp(-1.0, 1.0).acos().to_degrees();
                        assert!(turn <= 35.0, "{}: tangent turns {turn} degrees", at(i));
                        assert!(v(p.up).dot(v(s.up)) > 0.8, "{}: up flips", at(i));
                    }
                }
            }
        }
    }
}

#[test]
fn the_trunk_is_a_sequence_of_designed_masses() {
    for sp in [quadruped(), biped()] {
        let biped = sp.family == "biped";
        let (waist, haunch, names): (&str, &str, &[&str]) = if biped {
            ("belly", "pelvis", &["pelvis", "belly", "chest", "shoulders", "neck_base", "neck", "head_joint"])
        } else {
            ("waist", "haunch", &["rump", "haunch", "waist", "ribcage", "chest", "withers", "neck_base", "neck", "head_joint"])
        };
        for (label, g) in creatures(&sp) {
            let trunk = chain(&g, "trunk");
            let mut last = None;
            for name in names {
                let i = *trunk.stations.get(*name).unwrap_or_else(|| panic!("{label}: no trunk station `{name}`"));
                assert!(last.is_none_or(|l| i > l), "{label}: station `{name}` out of order");
                last = Some(i);
            }
            let (w, h, c) = (station(trunk, waist), station(trunk, haunch), station(trunk, "chest"));
            assert!(depth(c) >= 1.2 * depth(w), "{label}: chest depth {} against waist depth {}", depth(c), depth(w));
            assert!(h.half_width > w.half_width, "{label}: haunch {} against waist {}", h.half_width, w.half_width);
            assert!(c.round_bottom < 2.0, "{label}: chest keel exponent {}", c.round_bottom);
            assert!(c.taper_bottom < 1.0, "{label}: chest keel taper {}", c.taper_bottom);
        }
    }
}

#[test]
fn limbs_narrow_above_each_joint_and_slim_toward_the_foot() {
    let mut checked = 0;
    for sp in [quadruped(), biped()] {
        for (label, g) in creatures(&sp) {
            for c in g.form.as_ref().expect("form").chains.iter().filter(|c| is_limb(&g, &c.id)) {
                let joints: &[&str] = if c.id.starts_with("leg.front") || c.id.starts_with("arm") {
                    &["shoulder", "elbow", "wrist"]
                } else if c.id.starts_with("leg.hind") {
                    &["hip", "knee", "hock"]
                } else {
                    &["hip", "knee", "ankle"]
                };
                assert_eq!(c.stations.get(joints[0]), Some(&0), "{label}: the root section is the first joint");
                // A short young leg is cut where it enters its foot, so a lower joint may not be part of the chain.
                for j in &joints[1..] {
                    let Some(&i) = c.stations.get(*j) else { continue };
                    let i = i as usize;
                    let (above, at) = (c.sections[i - 1].half_width, c.sections[i].half_width);
                    assert!(above < at, "{label}: `{}` is {above} wide just above the {j} and {at} at it", c.id);
                    checked += 1;
                }
                let (first, last) = (&c.sections[0], &c.sections[c.sections.len() - 1]);
                let support = g.nodes.iter().any(|n| n.id == c.id && n.role.starts_with("locomotion."));
                // A hand is broader than the wrist; a leg is slimmer at the foot than at the hip.
                assert!(!support || last.half_width < first.half_width, "{label}: `{}` tip {} against root {}", c.id, last.half_width, first.half_width);
                assert!(last.center[1] < first.center[1], "{label}: `{}` runs down", c.id);
            }
        }
    }
    assert!(checked > 100, "{checked} joints checked");
}

/// Centre, side direction and half-width of the trunk at arc parameter `a` (a fraction of the
/// length of the polyline through the section centres), interpolated linearly between sections.
fn trunk_at(trunk: &FormChain, a: f32) -> (Vec3, Vec3, f32) {
    let c: Vec<Vec3> = trunk.sections.iter().map(|s| v(s.center)).collect();
    let mut cum = vec![0.0f32];
    for w in c.windows(2) {
        cum.push(cum[cum.len() - 1] + (w[1] - w[0]).length());
    }
    let d = a * cum[cum.len() - 1];
    let i = (0..c.len() - 1).rev().find(|&i| cum[i] <= d).unwrap_or(0);
    let k = ((d - cum[i]) / (cum[i + 1] - cum[i])).clamp(0.0, 1.0);
    let (s0, s1) = (&trunk.sections[i], &trunk.sections[i + 1]);
    let tangent = v(s0.tangent).lerp(v(s1.tangent), k).normalize();
    let up = v(s0.up).lerp(v(s1.up), k).normalize();
    (c[i].lerp(c[i + 1], k), tangent.cross(up).normalize(), s0.half_width + (s1.half_width - s0.half_width) * k)
}

#[test]
fn limb_roots_lie_inside_the_trunk() {
    let mut checked = 0;
    for sp in [quadruped(), biped()] {
        for (label, g) in creatures(&sp) {
            let trunk = chain(&g, "trunk");
            for c in g.form.as_ref().expect("form").chains.iter().filter(|c| is_limb(&g, &c.id)) {
                let (centre, side, half) = trunk_at(trunk, c.joins_at);
                let off = v(c.sections[0].center) - centre;
                let lateral = off.dot(side).abs();
                assert!(lateral < 0.7 * half, "{label}: root of `{}` is {lateral} off the axis in a trunk {half} wide", c.id);
                // The root is within the trunk's reach in every direction.
                assert!(off.length() < 1.5 * half.max(trunk.sections[0].top), "{label}: root of `{}` is far from the trunk", c.id);
                checked += 1;
            }
            // The tail leaves the trunk at its root and starts inside the rump.
            let tail = chain(&g, "tail");
            assert_eq!(tail.joins_at, 0.0, "{label}");
            let rear = v(trunk.sections[0].center);
            let front = v(trunk.sections[trunk.sections.len() - 1].center);
            let root = v(tail.sections[0].center);
            assert!((root - rear).length() < 0.5 * (front - rear).length(), "{label}: the tail root is not in the rump");
        }
    }
    assert!(checked >= 16, "{checked} limbs checked");
}

#[test]
fn the_trunk_ends_exactly_where_the_head_cage_starts() {
    for sp in [quadruped(), biped()] {
        for (label, g) in creatures(&sp) {
            let trunk = chain(&g, "trunk");
            let neck = g.nodes.iter().find(|n| n.kind == StructureKind::Neck).expect("a neck");
            let seg = neck.segments.last().expect("neck bones");
            let last = trunk.sections.last().expect("sections");
            assert_eq!(trunk.nodes.last(), Some(&neck.id), "{label}");
            for k in 0..3 {
                assert!((last.center[k] - seg.end[k]).abs() < 2e-3, "{label}: head joint {:?} against {:?}", last.center, seg.end);
            }
            assert!((last.half_width - seg.radii_end[0]).abs() < 2e-3, "{label}: width {} against {}", last.half_width, seg.radii_end[0]);
            assert!((last.top - seg.radii_end[1]).abs() < 2e-3, "{label}: top {} against {}", last.top, seg.radii_end[1]);
            assert!((last.bottom - seg.radii_end[1]).abs() < 2e-3, "{label}: bottom {} against {}", last.bottom, seg.radii_end[1]);
            assert_eq!((last.round_top, last.round_bottom), (2.0, 2.0), "{label}: the neck ring is round");
            assert_eq!(trunk.stations["head_joint"] as usize, trunk.sections.len() - 1, "{label}");
            // The tangent points along the neck, toward the head.
            assert!(v(last.tangent).dot(v(seg.end) - v(seg.start)) > 0.0, "{label}");
        }
    }
}

/// Every named dimension of every station of the trunk.
fn trunk_numbers(g: &AnatomyGraph) -> Vec<(String, f32)> {
    let trunk = chain(g, "trunk");
    let mut out = Vec::new();
    for (name, &i) in &trunk.stations {
        let s = &trunk.sections[i as usize];
        for (field, x) in [
            ("half_width", s.half_width),
            ("top", s.top),
            ("bottom", s.bottom),
            ("round_top", s.round_top),
            ("round_bottom", s.round_bottom),
            ("taper_top", s.taper_top),
            ("taper_bottom", s.taper_bottom),
            ("plane", s.plane),
        ] {
            out.push((format!("{name}.{field}"), x));
        }
    }
    out
}

#[test]
fn archetypes_have_different_forms() {
    for sp in [quadruped(), biped()] {
        let adults: Vec<(String, AnatomyGraph)> = sp.archetypes.iter().map(|a| (a.id.clone(), adult_of(&sp, &a.id))).collect();
        assert_eq!(adults.len(), 4, "{}", sp.id);
        for (i, (a, ga)) in adults.iter().enumerate() {
            for (b, gb) in &adults[i + 1..] {
                let (na, nb) = (trunk_numbers(ga), trunk_numbers(gb));
                let differ = na.iter().zip(&nb).filter(|((_, x), (_, y))| (x - y).abs() > 0.1 * x.abs().max(y.abs())).count();
                assert!(differ >= 3, "{}: `{a}` and `{b}` differ in only {differ} trunk dimensions", sp.id);
                // The limbs differ too, not only the trunk.
                let limb = |g: &AnatomyGraph| {
                    let c = g.form.as_ref().expect("form").chains.iter().find(|c| is_limb(g, &c.id)).expect("a limb");
                    c.sections.iter().map(|s| s.half_width).fold(0.0f32, f32::max)
                };
                let (la, lb) = (limb(ga), limb(gb));
                assert!((la - lb).abs() > 0.0, "{}: `{a}` and `{b}` have the same limbs", sp.id);
            }
        }
    }
}

#[test]
fn the_form_is_deterministic() {
    for sp in [quadruped(), biped()] {
        for (family, shape) in families(&sp) {
            let spec = Spec::adult().shape(&shape);
            let (a, b) = (build(&sp, &spec), build(&sp, &spec));
            assert!(a.form.is_some());
            assert_eq!(a.form, b.form, "{} {family}", sp.id);
        }
    }
}

#[test]
fn archetype_controls_multiply_replace_and_stay_clamped() {
    let sp = quadruped();
    let base = adult_of(&sp, "soft");
    let chest = |g: &AnatomyGraph| *station(chain(g, "trunk"), "chest");
    let old = chest(&base);

    let mut edited = sp.clone();
    let soft = edited.archetypes.iter_mut().find(|a| a.id == "soft").expect("soft");
    let controls = soft.forms.entry("chest".to_string()).or_default();
    let width = controls.get("width").expect("soft declares a chest width").to_f32();
    controls.insert("width".to_string(), fx(2.0 * width as f64));
    controls.insert("round_top".to_string(), fx(9.0));
    controls.insert("taper_bottom".to_string(), fx(0.0));
    controls.insert("plane".to_string(), fx(0.9));
    let new = chest(&adult_of(&edited, "soft"));
    assert!((new.half_width / old.half_width - 2.0).abs() < 1e-3, "width multiplies: {} to {}", old.half_width, new.half_width);
    assert_eq!(new.round_top, 4.0, "exponents are clamped");
    assert_eq!(new.taper_bottom, 0.2, "tapers are clamped");
    assert!((new.plane - 0.9).abs() < 1e-3, "plane replaces");
    assert_eq!(new.round_bottom, old.round_bottom, "what is not set is kept");
}

#[test]
fn a_species_without_archetypes_has_no_form() {
    let mut sp = quadruped();
    sp.archetypes.clear();
    let g = adult(&sp);
    assert!(g.design.is_none());
    assert!(g.form.is_none());
}

#[test]
fn every_limb_chain_reaches_its_foot_or_hand() {
    use thrum_gen_core::PartKind;
    let mut feet = 0;
    let mut claws = 0;
    let mut hooves = 0;
    let all: Vec<(String, AnatomyGraph)> = [quadruped(), biped()].iter().flat_map(creatures).collect();
    for (label, g) in &all {
        let form = g.form.as_ref().expect("form");
        for n in g.nodes.iter().filter(|n| n.kind == StructureKind::Limb) {
            let c = form.chains.iter().find(|c| c.id == n.id).expect("a chain per limb");
            let last = c.sections.last().expect("sections");
            let centre = v(last.center);
            if n.role.starts_with("locomotion.") {
                let top = n.parts.iter().filter(|p| p.kind == PartKind::FootCage).map(|p| p.center[1] + p.size[2]).fold(f32::MIN, f32::max);
                assert!(top > 0.0, "{label}: `{}` has a foot cage", n.id);
                assert!((last.center[1] - top).abs() < 5e-3, "{label}: `{}` ends at {} but its foot starts at {top}", n.id, last.center[1]);
                for p in n.parts.iter().filter(|p| p.kind == PartKind::FootCage && p.design == "hoof") {
                    let d = (v(p.center) - centre).length();
                    assert!(d <= 1.5 * last.half_width, "{label}: `{}` hoof {d} from the chain end, {} wide", n.id, last.half_width);
                    hooves += 1;
                }
                // A foot is a real foot: a plantigrade paw is as high as about 40 % of its length, a paddle at least 25 %.
                for p in n.parts.iter().filter(|p| p.kind == PartKind::FootCage && p.design == "paddle") {
                    assert!(p.size[2] >= 0.25 * p.size[1], "{label}: `{}` paddle height {} for length {}", n.id, 2.0 * p.size[2], 2.0 * p.size[1]);
                }
                feet += 1;
            } else {
                for p in n.parts.iter().filter(|p| p.kind == PartKind::Claw && p.name.starts_with("claw.")) {
                    let d = (v(p.center) - centre).length();
                    assert!(d <= 1.5 * last.half_width, "{label}: `{}` claw {} is {d} from the chain end, {} wide", n.id, p.name, last.half_width);
                    claws += 1;
                }
            }
        }
    }
    assert!(feet >= 40 && claws >= 1 && hooves >= 4, "{feet} feet, {claws} claws, {hooves} hooves");
}
