//! Body plans other than the four-legged and the upright two-legged mammal: a body with no limbs
//! resting on its sole (gastropod), one weight-bearing pair under a pitched spine with a tail that
//! continues the trunk (theropod), a tail that rests on the ground as a third support with big
//! plantigrade feet (hopper), and wings with bird feet (avian). Structural checks only.

mod common;

use common::*;
use glam::Vec3;
use thrum_gen_anatomy::body_metrics;
use thrum_gen_core::{content_hash, AnatomyGraph, AnatomyNode, FormChain, SpeciesDefinition, StructureKind};

fn load(text: &str) -> SpeciesDefinition {
    serde_json::from_str(text).expect("species parses")
}

fn gastropod() -> SpeciesDefinition {
    load(include_str!("../../../assets/gen/species/gastropod.json"))
}

fn theropod() -> SpeciesDefinition {
    load(include_str!("../../../assets/gen/species/theropod.json"))
}

fn hopper() -> SpeciesDefinition {
    load(include_str!("../../../assets/gen/species/hopper.json"))
}

fn avian() -> SpeciesDefinition {
    load(include_str!("../../../assets/gen/species/avian.json"))
}

/// The individual of the species' first shape family at `growth`.
fn individual(sp: &SpeciesDefinition, growth: f64) -> AnatomyGraph {
    let shape = families(sp).into_iter().next().map(|(_, s)| s).unwrap_or_default();
    build(sp, &Spec::adult().growth(growth).shape(&shape))
}

fn node<'a>(g: &'a AnatomyGraph, id: &str) -> &'a AnatomyNode {
    g.nodes.iter().find(|n| n.id == id).unwrap_or_else(|| panic!("no node `{id}`"))
}

fn chain<'a>(g: &'a AnatomyGraph, id: &str) -> &'a FormChain {
    g.form.as_ref().expect("a designed body form").chains.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("no chain `{id}`"))
}

fn v(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

fn supports(g: &AnatomyGraph) -> Vec<&AnatomyNode> {
    g.nodes.iter().filter(|n| n.kind == StructureKind::Limb && n.role.starts_with("locomotion.")).collect()
}

/// True when `p` lies inside the convex polygon (either winding) with `margin` to spare.
fn inside(poly: &[[f32; 2]], p: [f32; 2], margin: f32) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut sign = 0.0f32;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let (ex, ez) = (b[0] - a[0], b[1] - a[1]);
        let len = (ex * ex + ez * ez).sqrt().max(1e-9);
        let d = (ex * (p[1] - a[1]) - ez * (p[0] - a[0])) / len;
        if sign == 0.0 {
            sign = d.signum();
        }
        if d * sign < margin {
            return false;
        }
    }
    true
}

fn balanced(g: &AnatomyGraph) -> bool {
    let m = body_metrics(g);
    inside(&m.support_polygon, [m.center_of_mass[0], m.center_of_mass[2]], 0.0)
}

/// Height of a section's underside along its dorsal axis.
fn underside(s: &thrum_gen_core::FormSection) -> f32 {
    let up = v(s.up).normalize_or_zero();
    s.center[1] - s.bottom * up.y
}

#[test]
fn a_body_without_limbs_neck_or_tail_rests_on_its_sole() {
    let sp = gastropod();
    for growth in [1.0, 0.35] {
        let g = individual(&sp, growth);
        for kind in [StructureKind::Limb, StructureKind::Neck, StructureKind::Tail] {
            assert!(g.nodes.iter().all(|n| n.kind != kind), "growth {growth}: a {kind:?} node");
        }
        let trunk = chain(&g, "trunk");
        assert_eq!(g.form.as_ref().unwrap().chains.len(), 1, "growth {growth}: only the trunk");
        // The sole: the trunk's underside lies on the ground along most of its length.
        let lows: Vec<f32> = trunk.sections.iter().map(underside).collect();
        assert!(lows.iter().all(|y| *y > -2e-3), "growth {growth}: the sole goes below the ground: {lows:?}");
        let resting = lows.iter().filter(|y| y.abs() <= 2e-3).count();
        assert!(2 * resting >= lows.len(), "growth {growth}: only {resting} of {} sections rest on the ground", lows.len());
        // The sole is the support: the centre of mass lies over it.
        let m = body_metrics(&g);
        assert!(m.support_polygon.len() >= 3, "growth {growth}: no sole contact");
        assert!(balanced(&g), "growth {growth}: the centre of mass is not over the sole");
        assert!(m.load_share.is_empty() && m.limb_stress.is_empty());
    }
}

#[test]
fn one_weight_bearing_pair_carries_a_pitched_trunk_and_small_arms_hang_clear() {
    let sp = theropod();
    let g = individual(&sp, 1.0);
    let legs = supports(&g);
    assert_eq!(legs.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["leg.left", "leg.right"]);
    let height = g.bounds_max[1] - g.bounds_min[1];
    for side in ["left", "right"] {
        let arm = node(&g, &format!("arm.{side}"));
        let y = arm.anchors["foot"].position[1];
        assert!(y > 0.25 * height, "the {side} arm reaches toward the ground ({y} of {height})");
        // Three clawed toes on each foot.
        let leg = node(&g, &format!("leg.{side}"));
        assert_eq!(leg.blobs.iter().filter(|b| b.name.starts_with("toe.")).count(), 3);
        assert_eq!(leg.parts.iter().filter(|p| p.name.starts_with("claw.")).count(), 3);
    }
    let torso = node(&g, "torso");
    let d = v(torso.segments.last().unwrap().end) - v(torso.segments[0].start);
    let pitch = d.y.atan2(d.z).to_degrees();
    assert!((15.0..60.0).contains(&pitch), "spine pitch {pitch}");
    assert!(balanced(&g), "the centre of mass is not over the feet");
}

#[test]
fn a_tail_that_continues_the_trunk_has_no_step_at_its_root() {
    let g = individual(&theropod(), 1.0);
    let (trunk, tail) = (chain(&g, "trunk"), chain(&g, "tail"));
    assert!(tail.continues);
    assert!(!trunk.continues);
    let rear = &trunk.sections[0];
    let root = &tail.sections[0];
    assert!(root.half_width >= 0.9 * rear.half_width, "tail root {} against the trunk's rear {}", root.half_width, rear.half_width);
    let depth = |s: &thrum_gen_core::FormSection| s.top + s.bottom;
    assert!(depth(root) >= 0.85 * depth(rear), "tail root depth {} against {}", depth(root), depth(rear));
    // From its root the tail only narrows (no bulge past a pinched root).
    let widest = tail.sections.iter().map(|s| s.half_width).fold(0.0f32, f32::max);
    assert!(widest <= 1.02 * root.half_width, "the tail swells past its root: {widest} > {}", root.half_width);
}

#[test]
fn a_resting_tail_and_two_big_flat_feet_carry_an_upright_body() {
    let g = individual(&hopper(), 1.0);
    let tail = node(&g, "tail");
    assert!(tail.role.starts_with("support."));
    let low = tail.segments.iter().skip(1).map(|s| (s.start[1] - s.radii_start[1]).min(s.end[1] - s.radii_end[1])).fold(f32::MAX, f32::min);
    assert!(low.abs() < 0.012, "the tail does not reach the ground: {low}");
    let m = body_metrics(&g);
    let share = m.load_share.get("tail").copied().unwrap_or(0.0);
    assert!(share > 0.02, "the tail carries no weight ({share})");
    assert!(!m.limb_stress.contains_key("tail"), "a tail has no limb stress");
    assert!(balanced(&g), "the centre of mass is not over the feet and tail");
    // The support polygon reaches back to the tail, well behind the feet.
    let foot_z = supports(&g).iter().map(|n| n.anchors["foot"].position[2]).fold(f32::MAX, f32::min);
    let back = m.support_polygon.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
    assert!(back < foot_z - 0.1, "the polygon ends at {back}, the feet at {foot_z}");
    for side in ["left", "right"] {
        let leg = node(&g, &format!("leg.{side}"));
        let foot = leg.segments.last().unwrap();
        let d = v(foot.end) - v(foot.start);
        let lens: f32 = leg.segments.iter().map(|s| (v(s.end) - v(s.start)).length()).sum();
        assert!(d.y.abs() < 0.3 * d.length(), "the {side} foot does not lie flat");
        assert!(d.length() > 0.3 * lens, "the {side} foot is not big: {} of {lens}", d.length());
    }
    let torso = node(&g, "torso");
    let d = v(torso.segments.last().unwrap().end) - v(torso.segments[0].start);
    assert!(d.y.atan2(d.z).to_degrees() > 45.0, "the hopper stands upright");
}

#[test]
fn wings_have_three_bones_and_blades_and_fold_from_the_flank_to_half_spread() {
    let sp = avian();
    let g = individual(&sp, 1.0);
    for side in ["left", "right"] {
        let w = node(&g, &format!("wing.{side}"));
        let names: Vec<&str> = w.segments.iter().map(|s| s.id.rsplit('/').next().unwrap()).collect();
        assert_eq!(names, ["upper", "fore", "hand"], "{side}");
        let blades: Vec<&str> = w.parts.iter().filter(|p| p.kind == thrum_gen_core::PartKind::Loft).map(|p| p.name.as_str()).collect();
        assert_eq!(blades, ["wing.upper", "wing.fore", "wing.hand"], "{side}");
    }
    assert!(supports(&g).iter().all(|n| !n.id.starts_with("wing")), "a wing is not a support");
    assert!(g.landmarks.contains_key("wing_tip.left") && g.landmarks.contains_key("wing_root.right"));

    let with_fold = |fold: &str| {
        let mut sp = avian();
        let wing = sp.body_plan.structures.iter_mut().find(|s| s.id == "wing").unwrap();
        wing.params.insert("fold".to_string(), fold.to_string());
        individual(&sp, 1.0)
    };
    let (folded, spread) = (with_fold("0"), with_fold("1"));
    let tip = |g: &AnatomyGraph| v(g.landmarks["wing_tip.left"].position);
    let root = |g: &AnatomyGraph| v(g.landmarks["wing_root.left"].position);
    let span: f32 = node(&spread, "wing.left").segments.iter().map(|s| (v(s.end) - v(s.start)).length()).sum();
    // Folded, the wing lies back along the flank; half spread, it reaches out to the side.
    assert!(tip(&folded).z < root(&folded).z - 0.2 * span, "folded tip {:?} root {:?}", tip(&folded), root(&folded));
    assert!(tip(&folded).x - root(&folded).x < 0.4 * span);
    assert!(tip(&spread).x - root(&spread).x > 0.7 * span, "spread tip {:?} root {:?}", tip(&spread), root(&spread));
}

#[test]
fn bird_legs_are_thin_with_forward_toes_a_rear_toe_and_talons() {
    let g = individual(&avian(), 1.0);
    for side in ["left", "right"] {
        let leg = node(&g, &format!("leg.{side}"));
        assert!(leg.blobs.iter().any(|b| b.name == "toe.hallux"), "{side}: no rear toe");
        assert!(leg.parts.iter().any(|p| p.name == "claw.hallux"), "{side}: no talon on the rear toe");
        let toes = leg.parts.iter().filter(|p| p.name.starts_with("foot_cage.toe.")).count();
        assert_eq!(toes, 4, "{side}: three forward toes and a rear toe, each its own surface");
        assert_eq!(leg.parts.iter().filter(|p| p.name.starts_with("claw.")).count(), 4, "{side}: a talon on every toe");
        // The rear toe points backward, the others forward.
        let hallux = leg.blobs.iter().find(|b| b.name == "toe.hallux").unwrap();
        let foot = leg.anchors["foot"].position;
        assert!(hallux.center[2] < foot[2], "{side}: the rear toe is not behind the foot");
        // A thin scaled lower leg: the foot bone far thinner than the thigh.
        let (thigh, shank) = (&leg.segments[0], &leg.segments[2]);
        assert!(shank.radii_start[0] < 0.5 * thigh.radii_start[0], "{side}: the lower leg is not thin");
    }
}

#[test]
fn new_body_plans_compile_deterministically() {
    for sp in [gastropod(), theropod(), hopper(), avian()] {
        let a = content_hash(&individual(&sp, 1.0)).unwrap();
        let b = content_hash(&individual(&sp, 1.0)).unwrap();
        assert_eq!(a, b, "{}", sp.id);
    }
}

/// The mesh builds a trunk as upright (legs from the bottom of the pelvis, the tail through a
/// patch) when its pelvis bone rises at least 45 degrees: every upright individual must stand well
/// above that and every horizontal one well below, so no individual flips between the two builds.
#[test]
fn pelvis_elevation_separates_upright_trunks_from_horizontal_ones_with_a_margin() {
    let pelvis = |g: &AnatomyGraph| {
        let s = &node(g, "torso").segments[0];
        (s.end[1] - s.start[1]).atan2(s.end[2] - s.start[2]).to_degrees()
    };
    for (sp, upright) in [(biped(), true), (hopper(), true), (quadruped(), false), (theropod(), false), (avian(), false)] {
        for (fam, shape) in families(&sp) {
            for growth in [1.0, 0.35] {
                let e = pelvis(&build(&sp, &Spec::adult().growth(growth).shape(&shape)));
                if upright {
                    assert!(e >= 55.0, "{} {fam} g{growth}: pelvis at {e} degrees", sp.id);
                } else {
                    assert!(e <= 38.0, "{} {fam} g{growth}: pelvis at {e} degrees", sp.id);
                }
            }
        }
    }
}

/// The quadruped with a third weight-bearing pair on the flank sockets between shoulder and hip:
/// a test fixture of a six-legged plan, not an example species.
fn hexapod() -> SpeciesDefinition {
    let mut sp = quadruped();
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
    sp.animation.capabilities = ["idle", "rest", "look", "express"].map(String::from).to_vec();
    sp
}

#[test]
fn three_weight_bearing_pairs_stand_on_six_feet_with_the_middle_pair_on_the_flank() {
    let sp = hexapod();
    for growth in [1.0, 0.35] {
        let g = individual(&sp, growth);
        let legs = supports(&g);
        assert_eq!(legs.len(), 6, "growth {growth}");
        assert_eq!(thrum_gen_core::body_plan::weight_bearing_structures_of(&g), 3);
        assert!(!thrum_gen_core::body_plan::stands_upright(&g), "growth {growth}: six legs carry a horizontal trunk");
        // Every foot rests on the ground and the middle pair leaves the trunk between the others.
        for n in &legs {
            let y = n.anchors["foot"].position[1];
            assert!(y.abs() < 0.012, "growth {growth}: {} foot at {y}", n.id);
        }
        let z = |id: &str| node(&g, id).segments[0].start[2];
        assert!(z("leg.hind.left") < z("leg.mid.left") && z("leg.mid.left") < z("leg.front.left"), "growth {growth}: middle pair out of order");
        let m = body_metrics(&g);
        assert_eq!(m.load_share.len(), 6, "growth {growth}: every foot takes a load share");
        assert!(balanced(&g), "growth {growth}: the centre of mass is not over the feet");
        let a = content_hash(&g).unwrap();
        assert_eq!(a, content_hash(&individual(&sp, growth)).unwrap(), "growth {growth}: not deterministic");
    }
}

/// Every stage reads the plan from `thrum_gen_core::body_plan`: one count of weight-bearing limb
/// structures (a pair and a single unpaired limb each count once) and one upright test.
#[test]
fn the_body_plan_has_one_count_of_weight_bearing_limbs_and_one_upright_test() {
    use thrum_gen_core::body_plan::{locomotion_plan, stands_upright, weight_bearing_structures, weight_bearing_structures_of};
    for (sp, count, upright) in [
        (gastropod(), 0, false),
        (theropod(), 1, false),
        (hopper(), 1, true),
        (avian(), 1, false),
        (biped(), 1, true),
        (quadruped(), 2, false),
        (hexapod(), 3, false),
    ] {
        let g = individual(&sp, 1.0);
        assert_eq!(weight_bearing_structures(&sp), count, "{}", sp.id);
        assert_eq!(weight_bearing_structures_of(&g), count, "{}", sp.id);
        assert_eq!(locomotion_plan(count), sp.animation.locomotion, "{}", sp.id);
        assert_eq!(stands_upright(&g), upright, "{}", sp.id);
    }
    // A single unpaired weight-bearing limb is one structure, like a pair.
    let mut sp = biped();
    for s in sp.body_plan.structures.iter_mut().filter(|s| s.role.starts_with("locomotion.")) {
        s.symmetry = thrum_gen_core::species::Symmetry::None;
    }
    assert_eq!(weight_bearing_structures(&sp), 1);
}
