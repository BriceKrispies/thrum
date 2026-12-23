mod common;

use common::*;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_anatomy::{body_metrics, migrate_anchors, resolve_anchor, topology_hash, validate_anatomy, LIMB_STRESS_LIMIT};
use thrum_gen_core::fixtures::quadruped_graph;
use thrum_gen_core::species::{IntegrityConstraint, StructureDef, Symmetry, TransitionKind};
use thrum_gen_core::{
    fx, AnatomyGraph, AnatomyNode, AnchorCoord, AnchorStatus, DevelopmentState, FeatureAnchor, Fx, JointKind, PartKind, SectionShape, Severity,
    SpeciesDefinition, StructureKind, Tissue, ANATOMY_SCHEMA,
};

fn v(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

fn node<'a>(g: &'a AnatomyGraph, id: &str) -> &'a AnatomyNode {
    g.node(id).unwrap_or_else(|| panic!("node `{id}` missing"))
}

fn node_ids(g: &AnatomyGraph) -> Vec<String> {
    g.nodes.iter().map(|n| n.id.clone()).collect()
}

fn segment_ids(g: &AnatomyGraph) -> Vec<String> {
    g.nodes.iter().flat_map(|n| n.segments.iter().map(|s| s.id.clone())).collect()
}

fn max3(r: [f32; 3]) -> f32 {
    r[0].max(r[1]).max(r[2])
}

/// Largest distance from the axis to the surface of a shaped section.
fn reach(r: [f32; 2], sh: &SectionShape) -> f32 {
    let n = 2.0 + 6.0 * sh.square;
    r[0].max(r[1] * sh.dorsal.max(sh.ventral)) * 2f32.powf(0.5 - 1.0 / n)
}

fn mirror(a: [f32; 3]) -> [f32; 3] {
    [-a[0], a[1], a[2]]
}

fn ellipsoid_low(c: [f32; 3], axes: &[[f32; 3]; 3], r: [f32; 3]) -> f32 {
    c[1] - (0..3).map(|k| (axes[k][1] * r[k]).powi(2)).sum::<f32>().sqrt()
}

fn inside_ellipsoid(c: [f32; 3], axes: &[[f32; 3]; 3], r: [f32; 3], p: Vec3, scale: f32) -> bool {
    let d = p - v(c);
    (0..3).map(|k| (d.dot(v(axes[k])) / (r[k] * scale)).powi(2)).sum::<f32>() <= 1.0
}

/// Generous envelope test: within the reach of a shaped tube, or inside an additive mass or a part.
fn inside_node(n: &AnatomyNode, p: Vec3) -> bool {
    let tube = n.segments.iter().any(|s| {
        let (a, b) = (v(s.start), v(s.end));
        let ab = b - a;
        let t = ((p - a).dot(ab) / ab.dot(ab)).clamp(0.0, 1.0);
        let r = reach(s.radii_start, &s.shape_start).max(reach(s.radii_end, &s.shape_end));
        (p - (a + ab * t)).length() <= r * 1.05 + 1e-4
    });
    tube || n.blobs.iter().any(|b| !b.subtract && inside_ellipsoid(b.center, &b.axes, b.radii, p, 1.05))
        || n.parts.iter().any(|q| inside_ellipsoid(q.center, &q.axes, q.size, p, 1.1))
}

fn inside_body(g: &AnatomyGraph, p: Vec3) -> bool {
    g.nodes.iter().any(|n| inside_node(n, p))
}

/// Lowest point of the torso: the elliptical section (with its dorsal or ventral reach)
/// below each joint, the end caps, and the lowest point of each mass.
fn torso_low(g: &AnatomyGraph) -> f32 {
    let t = node(g, "torso");
    let mut low = f32::MAX;
    let n = t.segments.len();
    for (i, s) in t.segments.iter().enumerate() {
        let y = (v(s.end) - v(s.start)).normalize();
        let up = v(s.up);
        let z = (up - y * up.dot(y)).normalize();
        let x = y.cross(z);
        for (c, r, sh, cap) in [(s.start, s.radii_start, &s.shape_start, i == 0), (s.end, s.radii_end, &s.shape_end, i + 1 == n)] {
            let mul = if z.y > 0.0 { sh.ventral } else { sh.dorsal };
            let mut drop = ((x.y * r[0]).powi(2) + (z.y * r[1] * mul).powi(2)).sqrt();
            if cap {
                drop += y.y.abs() * (r[0] * r[1]).sqrt();
            }
            low = low.min(c[1] - drop);
        }
    }
    let blobs = t.blobs.iter().filter(|b| !b.subtract).map(|b| ellipsoid_low(b.center, &b.axes, b.radii));
    blobs.fold(low, f32::min)
}

fn coord(t: f64, angle: f64, depth: f64) -> AnchorCoord {
    AnchorCoord { t: fx(t), angle: fx(angle), depth: fx(depth) }
}

fn all_features() -> DevelopmentState {
    state_with(&["horns", "crest", "dorsal_fin"])
}

fn errors(sp: &SpeciesDefinition, g: &AnatomyGraph) -> Vec<String> {
    validate_anatomy(sp, g).into_iter().filter(|d| d.severity == Severity::Error).map(|d| format!("{}: {}", d.code, d.message)).collect()
}

fn adaptations(sp: &SpeciesDefinition) -> Vec<String> {
    let mut out: Vec<String> = sp.responses.iter().map(|r| r.target.clone()).filter(|t| t != "pigment").collect();
    out.sort();
    out.dedup();
    out
}

/// The features development would have activated for this creature.
fn natural_features(sp: &SpeciesDefinition, traits: &BTreeMap<String, f64>, growth: f64, adapt: &[(String, f64)]) -> Vec<String> {
    let mut out = Vec::new();
    let threshold = if sp.family == "biped" { 0.4 } else { 0.35 };
    let horn = traits.get("horn_potential").copied().unwrap_or(0.5);
    if horn > threshold && growth >= 0.4 {
        out.push("horns".to_string());
    }
    let fin = if sp.family == "biped" { 0.6 } else { 0.55 };
    if adapt.iter().any(|(k, a)| k == "aquatic" && *a > fin) {
        out.push("dorsal_fin".to_string());
    }
    out
}

#[test]
fn no_individual_is_ever_thinner_than_the_surface_grid() {
    // Every archetype, young to adult, under every adaptation, with traits at their minimum, middle
    // and maximum: the final flooring pass leaves nothing for `anatomy.thin` to find.
    for sp in [quadruped(), biped()] {
        let all = corners(&sp);
        let trait_sets = [all[0].clone(), BTreeMap::new(), all[1].clone()];
        let mut programs: Vec<Vec<(String, f64)>> = vec![Vec::new()];
        programs.extend(adaptations(&sp).into_iter().map(|a| vec![(a, 1.0)]));
        for traits in &trait_sets {
            for growth in [0.0, 0.5, 1.0] {
                for adapt in &programs {
                    for (family, shape) in families(&sp) {
                        let mut spec = Spec { traits: traits.clone(), growth, adapt: adapt.clone(), ..Spec::default() }.shape(&shape);
                        spec.features = natural_features(&sp, traits, growth, adapt);
                        let e = make_env(&sp, &spec);
                        let thin: Vec<String> = match compile(&sp, &e, &e.state()) {
                            Ok(g) => validate_anatomy(&sp, &g).into_iter().filter(|d| d.code == "anatomy.thin").map(|d| d.message).collect(),
                            Err(err) => err.diagnostics.into_iter().filter(|d| d.code == "anatomy.thin").map(|d| d.message).collect(),
                        };
                        assert!(thin.is_empty(), "{} {family} growth {growth} {adapt:?} {traits:?}: {thin:?}", sp.id);
                    }
                }
            }
        }
    }
}

#[test]
fn both_species_compile_across_corners_growth_adaptations_and_shape_families() {
    for sp in [quadruped(), biped()] {
        let mut cases = 0;
        let mut trait_sets = corners(&sp);
        trait_sets.push(BTreeMap::new());
        for traits in &trait_sets {
            for growth in [0.0, 0.5, 1.0] {
                let mut programs: Vec<Vec<(String, f64)>> = vec![Vec::new()];
                programs.extend(adaptations(&sp).into_iter().map(|a| vec![(a, 1.0)]));
                for adapt in &programs {
                    for (family, shape) in families(&sp) {
                        let mut spec = Spec { traits: traits.clone(), growth, adapt: adapt.clone(), ..Spec::default() }.shape(&shape);
                        spec.features = natural_features(&sp, traits, growth, adapt);
                        let e = make_env(&sp, &spec);
                        let g = compile(&sp, &e, &e.state())
                            .unwrap_or_else(|err| panic!("{} {family} growth {growth} {adapt:?} {traits:?}: {err} {:?}", sp.id, err.diagnostics));
                        assert_eq!(g.schema, ANATOMY_SCHEMA);
                        assert_eq!(g.family, sp.family);
                        assert!(g.design.is_some(), "{} {family}: the design solve ran", sp.id);
                        let errs = errors(&sp, &g);
                        assert!(errs.is_empty(), "{} {family} growth {growth} {adapt:?}: {errs:?}", sp.id);
                        cases += 1;
                    }
                }
            }
        }
        assert!(cases >= 300, "{}: {cases} cases", sp.id);
    }
}

#[test]
fn feet_rest_flat_on_the_ground_and_contact_area_grows_with_body_mass() {
    let q = quadruped();
    for program in ["", "aquatic", "highland"] {
        let mut spec = Spec::adult();
        if !program.is_empty() {
            spec = spec.a(program, 1.0);
        }
        let g = build(&q, &spec);
        for n in g.nodes.iter().filter(|n| n.kind == StructureKind::Limb) {
            let last = (n.segments.len() - 1) as u32;
            let mut contacts = 0;
            for b in n.blobs.iter().filter(|b| b.segment == last && !b.subtract) {
                let low = ellipsoid_low(b.center, &b.axes, b.radii);
                assert!(low >= -1e-4, "{}:{} reaches below the ground ({low})", n.id, b.name);
                if b.tissue == Tissue::Pad {
                    assert!(low.abs() < 1e-4, "{program}: pad {}:{} floats at {low}", n.id, b.name);
                    contacts += 1;
                }
            }
            for p in n.parts.iter().filter(|p| p.segment == last) {
                let low = ellipsoid_low(p.center, &p.axes, p.size);
                assert!(low >= -1e-4, "{}:{} reaches below the ground ({low})", n.id, p.name);
                if p.kind == PartKind::FootCage && p.design == "hoof" {
                    assert!(low.abs() < 1e-4, "{program}: hoof {}:{} floats at {low}", n.id, p.name);
                    contacts += 1;
                }
            }
            assert!(contacts >= 1, "{program}: {} has no contact surface", n.id);
            assert!(n.anchors["foot"].position[1].abs() < 1e-4);
        }
    }
    for sp in [quadruped(), biped()] {
        let small = build(&sp, &Spec::adult().t("body_size", 0.0));
        let large = build(&sp, &Spec::adult().t("body_size", 1.0));
        let (ms, ml) = (body_metrics(&small), body_metrics(&large));
        assert!(ml.mass_kg > ms.mass_kg * 1.2, "{}: {} vs {}", sp.id, ml.mass_kg, ms.mass_kg);
        assert!(!ms.contact_area.is_empty());
        for (id, area) in &ms.contact_area {
            assert!(*area > 0.0, "{id}");
            assert!(ml.contact_area[id] > area * 1.1, "{} {id}: {} vs {area}", sp.id, ml.contact_area[id]);
        }
        let total: f32 = ml.load_share.values().sum();
        assert!((total - 1.0).abs() < 1e-4, "{}: shares sum to {total}", sp.id);
        assert_eq!(large.mass_kg, ml.mass_kg);
    }
}

#[test]
fn quadruped_forefeet_carry_more_and_stand_broader_than_hind_feet() {
    let g = adult(&quadruped());
    let m = body_metrics(&g);
    let (front, hind) = (m.load_share["leg.front.left"], m.load_share["leg.hind.left"]);
    assert!(front > hind, "front {front} hind {hind}");
    assert!((m.load_share["leg.front.left"] - m.load_share["leg.front.right"]).abs() < 1e-4);
    // The foot width parameter of the hind feet is 94 % of the front; the load share widens the front further.
    assert!(m.contact_area["leg.front.left"] > m.contact_area["leg.hind.left"]);
    assert!(validate_anatomy(&quadruped(), &g).iter().all(|d| d.code != "anatomy.balance"), "the centre of mass lies over the feet");
}

#[test]
fn every_landmark_is_present_and_inside_the_body() {
    let common = [
        "withers",
        "sternum",
        "croup",
        "pelvis",
        "navel",
        "throat",
        "poll",
        "nose",
        "chin",
        "tail_root",
        "tail_tip",
        "eye.left",
        "eye.right",
        "ear_base.left",
        "ear_base.right",
        "shoulder.left",
        "shoulder.right",
        "elbow.left",
        "elbow.right",
        "hip.left",
        "hip.right",
        "stifle.left",
        "stifle.right",
        "hock.left",
        "hock.right",
        "mouth_corner.left",
        "mouth_corner.right",
        "lip_front",
        "nostril.left",
        "nostril.right",
    ];
    let feet: [(SpeciesDefinition, [&str; 4]); 2] = [
        (quadruped(), ["foot.leg.front.left", "foot.leg.front.right", "toe.leg.front.left.0", "toe.leg.hind.right.2"]),
        (biped(), ["foot.arm.left", "foot.arm.right", "foot.leg.left", "toe.leg.right.2"]),
    ];
    for (sp, feet) in feet {
        for growth in [0.0, 1.0] {
            let g = build(&sp, &Spec::adult().growth(growth));
            for name in common.iter().chain(feet.iter()) {
                let l = g.landmarks.get(*name).unwrap_or_else(|| panic!("{}: landmark `{name}` missing", sp.id));
                let n = node(&g, &l.node);
                assert!((l.segment as usize) < n.segments.len(), "{name} names a missing segment");
                // A head with a face cage is its head form (which realizes `muzzle.length` beyond
                // the bones, docs/head-sculpt.md section 6) and the nose pad standing proud of it:
                // its face landmarks lie in that.
                let in_form = thrum_gen_design::head_form::selected(&g)
                    && thrum_gen_design::head_form::HeadForm::from_graph(&g).is_some_and(|f| f.solid_world(v(l.position)) <= f.pad(true).height + 0.01 * f.hw);
                assert!(inside_body(&g, v(l.position)) || in_form, "{} growth {growth}: `{name}` at {:?} lies outside the body", sp.id, l.position);
            }
            assert_eq!(g.landmarks["eye.left"].node, "eye.left");
            assert_eq!(g.landmarks["chin"].node, "jaw");
            assert_eq!(g.landmarks["elbow.right"].node, if sp.family == "biped" { "arm.right" } else { "leg.front.right" });
            if sp.family == "quadruped" {
                assert!(g.landmarks["withers"].position[1] > g.landmarks["sternum"].position[1]);
            }
        }
    }
}

#[test]
fn bridge_masses_bind_adjacent_bones() {
    for sp in [quadruped(), biped()] {
        let g = build(&sp, &Spec::adult().f("horns"));
        let mut bridges = 0;
        for n in &g.nodes {
            for b in &n.blobs {
                assert!(!b.zone.is_empty(), "{}:{} has no zone", n.id, b.name);
                let Some(m) = &b.bind2 else { continue };
                bridges += 1;
                let ok = if m.node == n.id {
                    (m.segment as i64 - b.segment as i64).abs() == 1
                } else {
                    let parent = node(&g, &m.node);
                    n.parent.as_deref() == Some(m.node.as_str())
                        && b.segment == 0
                        && n.parent_segment.as_deref() == Some(parent.segments[m.segment as usize].id.as_str())
                };
                assert!(ok, "{}:{} binds {} bone {}", n.id, b.name, m.node, m.segment);
                assert!(m.weight > 0.0 && m.weight < 1.0);
            }
        }
        assert!(bridges >= 20, "{}: {bridges} bridges", sp.id);
    }
    let g = build(&quadruped(), &Spec::adult());
    let bridge = |id: &str, mass: &str, to: &str, tissue: Tissue| {
        let b = node(&g, id).blobs.iter().find(|b| b.name == mass).unwrap_or_else(|| panic!("{id}:{mass} missing"));
        assert_eq!(b.bind2.as_ref().map(|m| m.node.as_str()), Some(to), "{id}:{mass}");
        assert_eq!(b.tissue, tissue, "{id}:{mass}");
    };
    bridge("leg.front.left", "scapula", "torso", Tissue::Muscle);
    bridge("leg.front.left", "triceps", "torso", Tissue::Muscle);
    bridge("leg.front.left", "pectoral", "torso", Tissue::Muscle);
    bridge("leg.front.left", "forearm", "leg.front.left", Tissue::Muscle);
    bridge("leg.hind.left", "haunch", "torso", Tissue::Muscle);
    bridge("leg.hind.left", "thigh", "torso", Tissue::Muscle);
    bridge("leg.hind.left", "gaskin", "leg.hind.left", Tissue::Muscle);
    bridge("neck", "trapezius", "torso", Tissue::Muscle);
    bridge("head", "throat", "neck", Tissue::Soft);
    bridge("tail", "root", "torso", Tissue::Muscle);
    bridge("jaw", "masseter.left", "head", Tissue::Muscle);
    bridge("jaw", "jowl.left", "head", Tissue::Fat);
    bridge("torso", "belly", "torso", Tissue::Fat);
    bridge("torso", "rump", "torso", Tissue::Fat);
    for (id, mass, zone) in [("head", "nose", "nose"), ("tail", "tuft", "tail_tip"), ("torso", "loin.left", "back"), ("torso", "belly", "belly")] {
        let b = node(&g, id).blobs.iter().find(|b| b.name == mass).unwrap_or_else(|| panic!("{id}:{mass}"));
        assert_eq!(b.zone, zone);
    }
    assert_eq!(node(&g, "head").blobs.iter().find(|b| b.name == "nose").map(|b| b.tissue), Some(Tissue::Pad));
}

/// Rotate `p` about the unit axis `k` by `deg` degrees (right-handed).
fn rotate(p: Vec3, k: Vec3, deg: f32) -> Vec3 {
    let (s, c) = deg.to_radians().sin_cos();
    p * c + k.cross(p) * s + k * k.dot(p) * (1.0 - c)
}

fn bone_frame(g: &AnatomyGraph, bone: &str) -> (Vec3, Vec3, Vec3, Vec3) {
    let (ni, si) = g.segment_index(bone).unwrap_or_else(|| panic!("bone `{bone}` missing"));
    let s = &g.nodes[ni].segments[si];
    let y = (v(s.end) - v(s.start)).normalize();
    let up = v(s.up);
    let z = (up - y * up.dot(y)).normalize();
    (v(s.start), y.cross(z), y, z)
}

#[test]
fn face_controls_are_bones_with_the_documented_ids_limits_and_senses() {
    for sp in [quadruped(), biped()] {
        let g = adult(&sp);
        let joint = |bone: &str| {
            let (ni, si) = g.segment_index(bone).unwrap_or_else(|| panic!("{}: bone `{bone}` missing", sp.id));
            let n = &g.nodes[ni];
            assert_eq!(n.parent.as_deref(), Some("head"), "{bone}");
            assert_eq!(n.parent_segment.as_deref(), Some("head/skull"), "{bone}");
            n.segments[si].joint.clone()
        };
        let j = joint("jaw/jaw");
        assert_eq!((j.kind, j.min_deg, j.max_deg), (JointKind::Hinge, [0.0; 3], [35.0, 0.0, 0.0]));
        for side in ["left", "right"] {
            let j = joint(&format!("eye.{side}/eye"));
            assert_eq!((j.kind, j.min_deg, j.max_deg), (JointKind::Ball, [-30.0, 0.0, -30.0], [30.0, 0.0, 30.0]));
            let j = joint(&format!("lid.upper.{side}/lid"));
            assert_eq!((j.kind, j.min_deg, j.max_deg), (JointKind::Hinge, [-20.0, 0.0, 0.0], [60.0, 0.0, 0.0]));
            let j = joint(&format!("lid.lower.{side}/lid"));
            assert_eq!((j.kind, j.min_deg, j.max_deg), (JointKind::Hinge, [-10.0, 0.0, 0.0], [40.0, 0.0, 0.0]));
            let j = joint(&format!("brow.{side}/brow"));
            assert_eq!((j.kind, j.min_deg, j.max_deg), (JointKind::Ball, [-25.0, 0.0, -25.0], [25.0, 0.0, 25.0]));
            let eye = node(&g, &format!("eye.{side}"));
            assert_eq!(eye.kind, StructureKind::Eye);
            assert!(eye.parts.iter().any(|p| p.kind == PartKind::Eyeball && p.tissue == Tissue::Eye));
            assert!(node(&g, &format!("lid.upper.{side}")).parts.iter().any(|p| p.kind == PartKind::EyelidUpper));
            assert!(node(&g, &format!("lid.lower.{side}")).parts.iter().any(|p| p.kind == PartKind::EyelidLower));
            assert!(node(&g, &format!("brow.{side}")).blobs.iter().any(|b| b.name == "brow"));
        }
        // Senses of positive rotation about the bone's X axis.
        let down_after = |bone: &str, p: Vec3| {
            let (o, x, _, _) = bone_frame(&g, bone);
            rotate(p - o, x, 10.0).y - (p - o).y
        };
        let (o, _, y, _) = bone_frame(&g, "jaw/jaw");
        assert!(down_after("jaw/jaw", o + y) < 0.0, "{}: positive jaw rotation opens the mouth", sp.id);
        // Positive X means the same on both sides: the right-side bones are mirrors
        // whose X axes point the same way in the world.
        for side in ["left", "right"] {
            let eye = format!("eye.{side}/eye");
            let (o, _, y, _) = bone_frame(&g, &eye);
            assert!(down_after(&eye, o + y) < 0.0, "{} {side}: positive eye pitch looks down", sp.id);
            let gaze = v(node(&g, "head").anchors[&format!("eye.{side}")].direction);
            assert!(y.dot(gaze) > 0.999, "the eye bone's +Y is the gaze");
            let upper = format!("lid.upper.{side}/lid");
            let (o, _, y, _) = bone_frame(&g, &upper);
            assert!(down_after(&upper, o + y) < 0.0, "{} {side}: positive upper lid rotation closes", sp.id);
            let lower = format!("lid.lower.{side}/lid");
            let (o, _, y, _) = bone_frame(&g, &lower);
            assert!(down_after(&lower, o + y) > 0.0, "{} {side}: positive lower lid rotation closes upward", sp.id);
            let bone = format!("brow.{side}/brow");
            let brow = node(&g, &format!("brow.{side}")).blobs.iter().find(|b| b.name == "brow").map(|b| v(b.center)).unwrap_or(Vec3::ZERO);
            assert!(down_after(&bone, brow) < 0.0, "{} {side}: positive brow rotation lowers the brow", sp.id);
            // The lids wrap the eyeball: same centre, upper covering the top third at rest.
            let ball = &node(&g, &format!("eye.{side}")).parts[0];
            for lid in ["upper", "lower"] {
                let part = &node(&g, &format!("lid.{lid}.{side}")).parts[0];
                assert_eq!(part.center, ball.center);
                assert!((part.size[0] - ball.size[0]).abs() < 1e-6);
                // An archetype's face may set the rest closure (the vocabulary's 0 open .. 1 shut);
                // otherwise the upper lid covers about a quarter, the lower a tenth.
                let per = if lid == "upper" { 0.55 } else { 0.4 / 0.9 };
                match g.art.get(&format!("face.lid.{lid}.closure")) {
                    Some(c) => assert!((part.params[0] * per - c).abs() < 1e-3, "{} {lid} lid closure {}", sp.id, part.params[0]),
                    None => {
                        let edge = 1.691 * part.params[0];
                        let covered = (1.0 - edge.cos()) / 2.0;
                        let want = if lid == "upper" { 0.25 } else { 0.1 };
                        assert!((covered - want).abs() < 0.12, "{} {lid} lid covers {covered}", sp.id);
                    }
                }
            }
            // The pupil sits well inside the iris (an archetype's face may set both, as shares).
            let pupil_max = if g.art.contains_key("face.pupil.diameter") { 0.6 * ball.params[0] } else { 0.45 };
            assert!(ball.params[1] < pupil_max && ball.params[0] > ball.params[1] + 0.2, "{}: iris {} pupil {}", sp.id, ball.params[0], ball.params[1]);
        }
    }
}

fn with_axis(axis: &str, value: f64) -> BTreeMap<String, f64> {
    ["round", "taper", "angular", "heft", "flow"].iter().map(|a| (a.to_string(), if *a == axis { value } else { 0.5 })).collect()
}

#[test]
fn shape_axes_move_silhouettes_in_the_documented_direction() {
    let q = quadruped();
    let at = |axis: &str, value: f64| build(&q, &Spec::adult().t("horn_potential", 0.8).f("horns").shape(&with_axis(axis, value)));
    // Rounder: broader, rounder ear tips.
    let ear_tip = |g: &AnatomyGraph| node(g, "ear.left").segments[1].radii_end[0];
    assert!(ear_tip(&at("round", 1.0)) > ear_tip(&at("round", 0.0)) * 1.2);
    // More angular: squarer, ridged horn sections and a sharper kink. Measured inside one horned
    // archetype (keen, whose family stays nearest from 0.45 to 0.85 of `angular`), so the design
    // does not change with the axis: 0.4 of the axis is 0.2 of squareness by the section's rule.
    let fam: BTreeMap<String, BTreeMap<String, f64>> = families(&q).into_iter().collect();
    let keen_at = |value: f64| {
        let mut shape = fam["keen"].clone();
        shape.insert("angular".to_string(), value);
        build(&q, &Spec::adult().t("horn_potential", 0.8).f("horns").shape(&shape))
    };
    let horn_square = |g: &AnatomyGraph| node(g, "horn.left").segments[0].shape_start.square;
    let (sharp, soft_edged) = (keen_at(0.85), keen_at(0.45));
    let archetype = |g: &AnatomyGraph| g.design.as_ref().map(|d| d.archetype.clone());
    assert_eq!(archetype(&sharp), Some("keen".to_string()));
    assert_eq!(archetype(&soft_edged), archetype(&sharp));
    assert!(horn_square(&sharp) > horn_square(&soft_edged) + 0.12);
    // More tapered: a finer muzzle tip relative to its root.
    let muzzle = |g: &AnatomyGraph| {
        let s = &node(g, "head").segments[1];
        s.radii_end[0] / s.radii_start[0]
    };
    assert!(muzzle(&at("taper", 1.0)) < muzzle(&at("taper", 0.0)) * 0.7);
    // Heftier: a thick, blunt tail that keeps its girth.
    let tail = |g: &AnatomyGraph| {
        let n = node(g, "tail");
        n.segments[2].radii_start[0] / n.segments[0].radii_start[0]
    };
    assert!(tail(&at("heft", 1.0)) > tail(&at("heft", 0.0)) * 1.15);
    // One vocabulary: the keen family is pointier and finer-muzzled than the soft one at once, and
    // its horns more ridged than those of the roundest horned family (the soft archetype has none).
    let soft = build(&q, &Spec::adult().t("horn_potential", 0.8).f("horns").shape(&fam["soft"]));
    let keen = build(&q, &Spec::adult().t("horn_potential", 0.8).f("horns").shape(&fam["keen"]));
    let lithe = build(&q, &Spec::adult().t("horn_potential", 0.8).f("horns").shape(&fam["lithe"]));
    assert!(ear_tip(&keen) < ear_tip(&soft));
    assert!(horn_square(&keen) > horn_square(&lithe));
    assert!(muzzle(&keen) < muzzle(&soft));
    assert!(soft.node("horn.left").is_none(), "the soft archetype carries no horns");
    let ids = |g: &AnatomyGraph| node_ids(g).into_iter().filter(|id| !id.starts_with("horn.")).collect::<Vec<_>>();
    assert_eq!(ids(&keen), ids(&soft));
}

#[test]
fn adaptation_programs_change_extremities_and_mass_distribution_but_not_identity() {
    let q = quadruped();
    let none = build(&q, &Spec::adult());
    let wet = build(&q, &Spec::adult().a("aquatic", 1.0));
    let high = build(&q, &Spec::adult().a("highland", 1.0));
    assert_eq!(node_ids(&wet), node_ids(&none));
    assert_eq!(node_ids(&high), node_ids(&none));
    assert_eq!(segment_ids(&high), segment_ids(&none));

    let blobs = |g: &AnatomyGraph, prefix: &str| node(g, "leg.front.left").blobs.iter().filter(|b| b.name.starts_with(prefix)).count();
    let parts = |g: &AnatomyGraph, kind: PartKind| node(g, "leg.front.left").parts.iter().filter(|p| p.kind == kind && p.name != "claw.dew").count();
    // Padded paw: toes with pads and claws (or nails), no webbing, no hooves. The default
    // archetype's lobed paw has three toes, the others the species' four digits.
    assert!((3..=4).contains(&blobs(&none, "toe.")));
    assert_eq!(parts(&none, PartKind::Claw), blobs(&none, "toe."));
    assert_eq!((blobs(&none, "web."), parts(&none, PartKind::Hoof)), (0, 0));
    // Webbed paddle: five long toes joined by membranes.
    assert_eq!(blobs(&wet, "toe."), 5);
    assert_eq!(blobs(&wet, "web."), 1, "one broad webbed blade");
    assert!(node(&wet, "leg.front.left").blobs.iter().filter(|b| b.name.starts_with("web.")).all(|b| b.tissue == Tissue::Membrane));
    assert_eq!(parts(&wet, PartKind::Hoof), 0);
    // Cloven hoof with dewclaws.
    assert_eq!(parts(&high, PartKind::Hoof), 2, "two dewclaws; the hooves are foot cages");
    assert_eq!((blobs(&high, "toe."), blobs(&high, "web.")), (0, 0));
    // Each hoof is one foot cage standing on the ground whose top wraps the end of the pastern.
    let cages: Vec<_> = node(&high, "leg.front.left").parts.iter().filter(|p| p.kind == PartKind::FootCage).collect();
    assert_eq!(cages.len(), 2, "one cage per hoof");
    for part in cages {
        assert_eq!(part.design, "hoof");
        let foot = &node(&high, "leg.front.left").segments[2];
        assert!(part.center[1] + part.size[2] > foot.end[1], "the hoof top wraps the end of the pastern");
    }

    // Mass distribution: the centre of mass and the limb-to-body ratios move.
    let com = |g: &AnatomyGraph| v(g.center_of_mass);
    assert!((com(&wet) - com(&none)).length() > 0.005);
    assert!((com(&high) - com(&none)).length() > 0.005);
    let ratio = |g: &AnatomyGraph, leg: &str| node(g, leg).chain_length() / node(g, "torso").chain_length();
    assert!(ratio(&wet, "leg.front.left") < 0.85 * ratio(&none, "leg.front.left"));
    assert!(ratio(&high, "leg.hind.left") > 1.1 * ratio(&none, "leg.hind.left"));
    // Aquatic: sealed small ears set back, high nostrils, a fused neck, a fluked tail.
    assert!(node(&wet, "ear.left").chain_length() < 0.7 * node(&none, "ear.left").chain_length());
    assert!(node(&wet, "tail").blobs.iter().any(|b| b.name.starts_with("fluke.")));
    assert!(node(&wet, "neck").chain_length() < 0.75 * node(&none, "neck").chain_length());
    let fused = |g: &AnatomyGraph| {
        let n = node(g, "neck");
        n.segments[1].radii_start[0] / n.segments[0].radii_start[0]
    };
    assert!(fused(&wet) > fused(&none), "a fused neck stays thick toward the head");
    // Highland: a deeper chest.
    let depth = |g: &AnatomyGraph| {
        let s = node(g, "torso").segments.last().map(|s| s.radii_start[1] * (s.shape_start.dorsal + s.shape_start.ventral)).unwrap_or(0.0);
        s
    };
    assert!(depth(&high) > depth(&none));
}

#[test]
fn a_face_table_ear_length_follows_the_archetypes_adaptation() {
    // A face-table `ear.length` is the archetype's design of the ear (per head height), not a
    // replacement for what the phenotype does to it: the aquatic shift of the `ear_head` target
    // (-0.35) shrinks it by the same share as it shrinks the archetype's own target.
    let mut q = quadruped();
    for a in q.archetypes.iter_mut().filter(|a| a.id == "soft") {
        a.face.insert("ear.length".to_string(), thrum_gen_core::Fx::from_f32(1.0));
    }
    let per_hh = |g: &AnatomyGraph| {
        let hh = g.face["skull.height"] * g.face["skull.width"];
        node(g, "ear.left").chain_length() / hh
    };
    let none = build(&q, &Spec::adult());
    let wet = build(&q, &Spec::adult().a("aquatic", 1.0));
    assert!((per_hh(&none) - 1.0).abs() < 0.05, "the set length is realized: {}", per_hh(&none));
    let shrink = per_hh(&wet) / per_hh(&none);
    assert!(shrink < 0.8, "aquatic ears shrink with the archetype's shift: {shrink}");
}

#[test]
fn juveniles_have_their_own_proportions_not_scaled_adult_ones() {
    for sp in [quadruped(), biped()] {
        let young = build(&sp, &Spec::adult().growth(0.0));
        let old = build(&sp, &Spec::adult());
        let body = |g: &AnatomyGraph| node(g, "torso").chain_length();
        let skull = |g: &AnatomyGraph| {
            let s = &node(g, "head").segments[0];
            (v(s.end) - v(s.start)).length() / body(g)
        };
        let leg = if sp.family == "biped" { "leg.left" } else { "leg.front.left" };
        let limb = |g: &AnatomyGraph| {
            let n = node(g, leg);
            n.segments[..2].iter().map(|s| (v(s.end) - v(s.start)).length()).sum::<f32>() / body(g)
        };
        assert!(skull(&young) > 1.3 * skull(&old), "{}: head {} vs {}", sp.id, skull(&young), skull(&old));
        assert!(limb(&young) < 0.97 * limb(&old), "{}: limb {} vs {}", sp.id, limb(&young), limb(&old));
        let muzzle = |g: &AnatomyGraph| {
            let n = node(g, "head");
            let len = |s: &thrum_gen_core::Segment| (v(s.end) - v(s.start)).length();
            len(&n.segments[1]) / len(&n.segments[0])
        };
        assert!(muzzle(&young) < muzzle(&old), "{}: the muzzle grows late", sp.id);
        assert_eq!(node_ids(&young), node_ids(&old));
    }
}

#[test]
fn crossing_horns_are_repaired_within_bounds_without_touching_other_structures() {
    let mut q = quadruped();
    let horned = horned_shape(&q);
    structure(&mut q, "horn").params.insert("splay".to_string(), "-45".to_string());
    let e = make_env(&q, &Spec::adult().t("horn_potential", 0.9).f("horns").shape(&horned));
    let repaired = compile(&q, &e, &e.state()).unwrap_or_else(|err| panic!("{err} {:?}", err.diagnostics));
    assert!(errors(&q, &repaired).is_empty());
    let fixes = constraint_repairs(&repaired);
    assert!(!fixes.is_empty());
    assert!(fixes.len() <= 5);
    for r in &fixes {
        assert_eq!((r.constraint.as_str(), r.structure.as_str()), ("anatomy.intersection", "horn"), "{r:?}");
        match r.parameter.as_str() {
            "splay" => assert!(r.from == -45.0 && r.to > r.from && r.to <= r.from + 30.0 + 1e-4, "{r:?}"),
            "tilt" => assert!(r.to > r.from && r.to <= r.from + 30.0 + 1e-4, "{r:?}"),
            "curve" | "length" => assert!(r.to < r.from && r.to >= 0.4 * r.from - 1e-6, "{r:?}"),
            "root_shift" => assert!(r.from == 0.0 && r.to > 0.0 && r.to <= 60.0 + 1e-4, "{r:?}"),
            other => panic!("unexpected parameter {other}"),
        }
    }
    // The splay is tried first and goes as far as it may before anything else moves.
    if fixes.iter().any(|r| r.parameter != "splay") {
        assert!(fixes.iter().any(|r| r.parameter == "splay" && (r.to - (r.from + 30.0)).abs() < 1e-3), "{fixes:?}");
    }
    // Everything that is not a horn is exactly what it is without horns.
    let mut plain_state = e.state();
    plain_state.features.remove("horns");
    let plain = compile(&q, &e, &plain_state).unwrap();
    for n in &plain.nodes {
        let r = node(&repaired, &n.id);
        if n.kind == StructureKind::Limb {
            assert_eq!(r.segments, n.segments, "{}", n.id);
        } else {
            assert_eq!(r, n, "{}", n.id);
        }
    }
    // Without crossing horns nothing is repaired.
    assert!(constraint_repairs(&build(&quadruped(), &Spec::adult().t("horn_potential", 0.9).f("horns").shape(&horned))).is_empty());
}

#[test]
fn a_slender_limb_is_thickened_within_bounds_to_carry_its_load() {
    let q = quadruped();
    let base = build(&q, &Spec::adult().t("body_size", 1.0));
    let stress = body_metrics(&base).limb_stress["leg.front.left"];
    // Thin the front legs so that their narrowest section carries 30 % more than allowed.
    let k = (stress / (1.3 * LIMB_STRESS_LIMIT)).sqrt();
    let mut thin = q.clone();
    structure(&mut thin, "leg.front").params.insert("lower_width".to_string(), format!("p.leg_width * 0.82 * {k:.5}"));
    let g = build(&thin, &Spec::adult().t("body_size", 1.0));
    let r = constraint_repairs(&g).into_iter().find(|r| r.structure == "leg.front").expect("the front leg is repaired");
    assert_eq!((r.constraint.as_str(), r.parameter.as_str()), ("anatomy.load", "lower_width"));
    assert!(r.to > r.from && r.to <= 1.5 * r.from + 1e-6, "{r:?}");
    assert!(body_metrics(&g).limb_stress["leg.front.left"] <= LIMB_STRESS_LIMIT * 1.001);
    assert!(constraint_repairs(&g).iter().all(|r| r.structure == "leg.front"), "{:?}", g.repairs);
    let lengths = |g: &AnatomyGraph| node(g, "head").segments.iter().map(|s| (v(s.end) - v(s.start)).length()).collect::<Vec<f32>>();
    // The design solve iterates, so the head agrees to rounding, not bit for bit.
    for (a, b) in lengths(&g).iter().zip(lengths(&base).iter()) {
        assert!((a - b).abs() < 1.0e-5, "the head does not depend on the limbs: {a} vs {b}");
    }
}

#[test]
fn art_direction_restyles_proportions_without_changing_identity() {
    for sp in [quadruped(), biped()] {
        let e = make_env(&sp, &Spec::adult().growth(0.5));
        let state = e.state();
        let plain = compile_art(&sp, &e, &state, &neutral_art()).unwrap();
        let styled = compile_art(&sp, &e, &state, &storybook()).unwrap();
        assert_eq!(node_ids(&plain), node_ids(&styled));
        assert_eq!(segment_ids(&plain), segment_ids(&styled));
        assert_eq!(topology_hash(&plain), topology_hash(&styled));
        let skull = |g: &AnatomyGraph| node(g, "head").segments[0].radii_start[0] / node(g, "torso").segments[1].radii_start[0];
        assert!(skull(&styled) > skull(&plain) * 1.1, "{}", sp.id);
        let eye = |g: &AnatomyGraph| node(g, "eye.left").parts[0].size[0];
        assert!(eye(&styled) > eye(&plain) * 1.3, "{}", sp.id);
        assert!((styled.art["proportion.head"] - 1.15).abs() < 1e-3);
        assert_eq!(plain.art["proportion.head"], 1.0);
        assert!(errors(&sp, &styled).is_empty() && errors(&sp, &plain).is_empty());
    }
    // Art values are readable by structure parameter expressions: the neck's width.
    let mut q = quadruped();
    structure(&mut q, "neck").params.insert("width".to_string(), "p.neck_width * (1 + (art.face.highlight - 0.5))".to_string());
    let e = env(&q, &[], 1.0, &[]);
    let plain = compile_art(&q, &e, &DevelopmentState::default(), &neutral_art()).unwrap();
    let styled = compile_art(&q, &e, &DevelopmentState::default(), &storybook()).unwrap();
    // 0.8 - 0.5 = 0.3 wider, times the art direction's own neck girth.
    let tip = |g: &AnatomyGraph| node(g, "neck").segments.last().map_or(0.0, |s| s.radii_end[0]);
    let want = 1.3 * styled.art["proportion.neck_girth"];
    let got = tip(&styled) / tip(&plain);
    assert!((got / want - 1.0).abs() < 0.03, "neck tip widened {got}x, expected {want}x");

    // `silhouette.gesture` exaggerates posture: the line of action's heights above the tail root
    // grow by 1 + GESTURE_GAIN x gesture.
    let g = styled.art["silhouette.gesture"];
    assert!(g > 0.0);
    let drawn = [[0.0, 0.1], [0.9, 0.12], [1.05, 0.85], [1.55, 0.75]];
    let k = 1.0 + thrum_gen_anatomy::GESTURE_GAIN * g;
    for (a, b) in drawn.iter().zip(thrum_gen_anatomy::amplified(drawn, g)) {
        assert_eq!(a[0], b[0]);
        assert!(((b[1] - 0.1) - (a[1] - 0.1) * k).abs() < 1e-5);
    }
    assert_eq!(thrum_gen_anatomy::amplified(drawn, 0.0), drawn);
    // In the compiled creature: the side-view gesture is taller for its length.
    let rise = |g: &AnatomyGraph| {
        let c = g.design.as_ref().map(|d| d.gesture).unwrap_or_default();
        let ys = c.iter().map(|p| p[1]);
        let zs = c.iter().map(|p| p[2]);
        let span = |it: &mut dyn Iterator<Item = f32>| {
            let v: Vec<f32> = it.collect();
            v.iter().copied().fold(f32::MIN, f32::max) - v.iter().copied().fold(f32::MAX, f32::min)
        };
        span(&mut ys.into_iter()) / span(&mut zs.into_iter()).max(1e-6)
    };
    assert!(rise(&styled) > 1.12 * rise(&plain), "gesture rise {} vs {}", rise(&styled), rise(&plain));
}

#[test]
fn supporting_feet_rest_on_the_ground_and_the_torso_clears_it() {
    for (sp, supports) in [(quadruped(), 4), (biped(), 2)] {
        let cases: [(&[(&str, f64)], f64); 4] = [(&[], 1.0), (&[], 0.0), (&[("leg_length", 0.0)], 1.0), (&[("leg_length", 1.0)], 1.0)];
        for (traits, growth) in cases {
            let g = compile(&sp, &env(&sp, traits, growth, &[]), &DevelopmentState::default()).unwrap();
            let mut feet = 0;
            for n in &g.nodes {
                for s in &n.segments {
                    assert!(s.start[1] >= -1e-4 && s.end[1] >= -1e-4, "{} below ground", s.id);
                }
                if n.kind == StructureKind::Limb && n.role.starts_with("locomotion.") {
                    let y = n.anchors["foot"].position[1];
                    assert!(y.abs() < 1e-4, "{} foot at y = {y}", n.id);
                    feet += 1;
                }
            }
            assert_eq!(feet, supports, "{}", sp.id);
            assert!(torso_low(&g) > 0.0, "{} torso touches the ground ({traits:?}, growth {growth})", sp.id);
        }
    }
}

#[test]
fn pairs_are_exact_mirrors_and_parents_come_first() {
    for sp in [quadruped(), biped()] {
        let g = compile(&sp, &make_env(&sp, &Spec::adult().shape(&horned_shape(&sp))), &all_features()).unwrap();
        let index = |id: &str| g.node_index(id).unwrap();
        let mut pairs = 0;
        for (i, n) in g.nodes.iter().enumerate() {
            if let Some(p) = &n.parent {
                assert!(index(p) < i, "{} precedes its parent", n.id);
            }
            if n.id.ends_with(".left") {
                let r = node(&g, n.mirror_of.as_deref().expect("left node names its mirror"));
                assert_eq!(r.id, n.id.replace(".left", ".right"));
                assert_eq!(r.mirror_of.as_deref(), Some(n.id.as_str()));
                assert_eq!(index(&r.id), i + 1, "{} must directly follow {}", r.id, n.id);
                for (a, b) in n.segments.iter().zip(&r.segments) {
                    assert_eq!(b.start, mirror(a.start));
                    assert_eq!(b.end, mirror(a.end));
                    assert_eq!(b.up, mirror(a.up));
                    assert_eq!((b.radii_start, b.radii_end), (a.radii_start, a.radii_end));
                    assert_eq!((b.shape_start, b.shape_end), (a.shape_start, a.shape_end));
                }
                for (a, b) in n.blobs.iter().zip(&r.blobs) {
                    assert_eq!(b.center, mirror(a.center));
                }
                for (a, b) in n.parts.iter().zip(&r.parts) {
                    assert_eq!(b.center, mirror(a.center));
                }
                for (k, a) in &n.anchors {
                    assert_eq!(r.anchors[k].position, mirror(a.position));
                }
                pairs += 1;
            }
        }
        assert_eq!(pairs, 8, "{}: ears, horns, eyes, two lids, brows and two limb pairs", sp.id);
    }
}

#[test]
fn identity_is_stable_across_dimensions_and_growth_but_not_topology() {
    for sp in [quadruped(), biped()] {
        let none = DevelopmentState::default();
        let shape = horned_shape(&sp);
        let at = |leg: f64, growth: f64| make_env(&sp, &Spec::adult().t("leg_length", leg).growth(growth).shape(&shape));
        let graphs: Vec<AnatomyGraph> =
            [(0.0, 1.0), (1.0, 1.0), (0.5, 0.0), (0.5, 1.0)].iter().map(|(leg, growth)| compile(&sp, &at(*leg, *growth), &none).unwrap()).collect();
        for g in &graphs[1..] {
            assert_eq!(node_ids(g), node_ids(&graphs[0]));
            assert_eq!(segment_ids(g), segment_ids(&graphs[0]));
            assert_eq!(topology_hash(g), topology_hash(&graphs[0]));
        }
        let plain = &graphs[3];
        let horned = compile(&sp, &make_env(&sp, &Spec::adult().shape(&shape)), &state_with(&["horns"])).unwrap();
        assert_ne!(topology_hash(&horned), topology_hash(plain));
        let extra: Vec<String> = node_ids(&horned).into_iter().filter(|id| plain.node(id).is_none()).collect();
        assert_eq!(extra, vec!["horn.left".to_string(), "horn.right".to_string()]);
        assert_eq!(horned.nodes.len(), plain.nodes.len() + 2);
    }
}

#[test]
fn longer_legs_raise_the_torso() {
    for sp in [quadruped(), biped()] {
        let none = DevelopmentState::default();
        let short = compile(&sp, &env(&sp, &[("leg_length", 0.0)], 1.0, &[]), &none).unwrap();
        let long = compile(&sp, &env(&sp, &[("leg_length", 1.0)], 1.0, &[]), &none).unwrap();
        let y = |g: &AnatomyGraph| node(g, "torso").segments[0].start[1];
        assert!(y(&long) > y(&short) + 0.08, "{}: {} vs {}", sp.id, y(&long), y(&short));
    }
}

#[test]
fn feature_structures_follow_the_development_state() {
    let q = quadruped();
    let e = make_env(&q, &Spec::adult().shape(&horned_shape(&q)));
    let plain = compile(&q, &e, &DevelopmentState::default()).unwrap();
    assert!(plain.nodes.iter().all(|n| n.structure != "horn"));

    let horned = compile(&q, &e, &state_with(&["horns"])).unwrap();
    assert!(horned.node("horn.left").is_some() && horned.node("horn.right").is_some());

    let mut lost = state_with(&["horns"]);
    lost.removed = vec!["horn.left".to_string()];
    let g = compile(&q, &e, &lost).unwrap();
    assert!(g.node("horn.left").is_none());
    assert!(g.node("horn.right").is_some());

    let mut broken = state_with(&["horns"]);
    broken.truncated.insert("horn.right".to_string(), fx(0.5));
    let g = compile(&q, &e, &broken).unwrap();
    let (l, r) = (node(&g, "horn.left"), node(&g, "horn.right"));
    assert!((r.chain_length() - 0.5 * l.chain_length()).abs() < 1e-4, "{} vs {}", r.chain_length(), l.chain_length());
    assert_eq!(r.truncation, 0.5);
    assert_eq!(l.truncation, 1.0);
}

#[test]
fn feature_structure_without_emerge_transition_is_rejected() {
    let mut q = quadruped();
    q.topology_transitions.retain(|t| !(t.kind == TransitionKind::Emerge && t.structure == "horn"));
    expect_diagnostic(&q, &state_with(&["horns"]), "anatomy.grammar.transition", "horn");
}

fn structure<'a>(sp: &'a mut SpeciesDefinition, id: &str) -> &'a mut StructureDef {
    sp.body_plan.structures.iter_mut().find(|s| s.id == id).unwrap()
}

fn bare(id: &str, kind: StructureKind, parent: Option<&str>) -> StructureDef {
    StructureDef {
        id: id.to_string(),
        kind,
        role: "core".to_string(),
        parent: parent.map(str::to_string),
        anchor: None,
        symmetry: Symmetry::None,
        requires_feature: None,
        params: BTreeMap::new(),
    }
}

#[test]
fn second_root_is_a_root_error() {
    let mut q = quadruped();
    q.body_plan.structures.push(bare("torso2", StructureKind::Torso, None));
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.grammar.root", "torso2");
}

#[test]
fn declared_digit_structure_is_rejected() {
    let mut q = quadruped();
    q.body_plan.structures.push(bare("toe", StructureKind::Digit, Some("leg.front")));
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.grammar.digit", "toe");
}

#[test]
fn parent_declared_later_is_a_parent_order_error() {
    let mut q = quadruped();
    let s = &mut q.body_plan.structures;
    let neck = s.remove(s.iter().position(|x| x.id == "neck").unwrap());
    let head = s.iter().position(|x| x.id == "head").unwrap();
    s.insert(head + 1, neck);
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.grammar.parent_order", "head");
}

#[test]
fn ear_on_torso_is_a_parent_kind_error() {
    let mut q = quadruped();
    structure(&mut q, "ear").parent = Some("torso".to_string());
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.grammar.parent_kind", "ear");
}

#[test]
fn unknown_anchor_is_an_anchor_error() {
    let mut q = quadruped();
    structure(&mut q, "neck").anchor = Some("nape".to_string());
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.grammar.anchor", "neck");
}

#[test]
fn unknown_parameter_is_rejected() {
    let mut q = quadruped();
    structure(&mut q, "torso").params.insert("wingspan".to_string(), "1".to_string());
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.unknown_param", "torso");
}

#[test]
fn violated_integrity_is_a_proportion_error_naming_its_structures() {
    let mut q = quadruped();
    q.integrity.push(IntegrityConstraint {
        id: "impossible".to_string(),
        expr: "p.size - 100".to_string(),
        message: "never satisfied".to_string(),
        structures: vec!["torso".to_string(), "head".to_string()],
    });
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.proportion", "torso");
    expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.proportion", "head");
}

#[test]
fn non_positive_length_is_a_dimension_error() {
    for len in ["0", "-0.2"] {
        let mut q = quadruped();
        structure(&mut q, "torso").params.insert("length".to_string(), len.to_string());
        expect_diagnostic(&q, &DevelopmentState::default(), "anatomy.dimension", "torso");
    }
}

#[test]
fn resolved_anchors_lie_on_the_surface_and_span_the_chain() {
    let g = adult(&quadruped());
    // Ears and tail have plain elliptical sections, so the surface is the ellipse.
    for id in ["tail", "ear.left"] {
        let n = node(&g, id);
        assert!(n.segments.iter().all(|s| s.shape_start == SectionShape::default() && s.shape_end == SectionShape::default()));
        for t in [0.1, 0.5, 0.9] {
            for angle in [0.0, 0.125, 0.4, 0.75] {
                let r = resolve_anchor(&g, id, &coord(t, angle, 1.0)).unwrap();
                assert_eq!(r.node_index, g.node_index(id).unwrap());
                let seg = &n.segments[r.segment_index];
                let (a, b, p) = (v(seg.start), v(seg.end), v(r.position));
                let ab = b - a;
                let s = (p - a).dot(ab) / ab.dot(ab);
                let axis = a + ab * s;
                let y = ab.normalize();
                let up = v(seg.up);
                let z = (up - y * up.dot(y)).normalize();
                let x = y.cross(z);
                let off = p - axis;
                let d = off.length();
                let w = off / d;
                let rx = seg.radii_start[0] + (seg.radii_end[0] - seg.radii_start[0]) * s;
                let rz = seg.radii_start[1] + (seg.radii_end[1] - seg.radii_start[1]) * s;
                let expected = 1.0 / ((w.dot(x) / rx).powi(2) + (w.dot(z) / rz).powi(2)).sqrt();
                assert!((d - expected).abs() < 1e-4, "{id} t {t} angle {angle}: {d} vs {expected}");
                assert!(v(r.normal).dot(w) > 0.0, "normal points outward");
            }
        }
    }
    // Shaped sections: the dorsal surface of the chest reaches its dorsal multiplier.
    let torso = node(&g, "torso");
    let top = resolve_anchor(&g, "torso", &coord(0.99, 0.0, 1.0)).unwrap();
    let last = torso.segments.last().unwrap();
    let expected = last.radii_end[1] * last.shape_end.dorsal;
    let d = (v(top.position) - v(last.start).lerp(v(last.end), 0.95)).length();
    assert!(d > 0.9 * expected && d < 1.1 * expected, "{d} vs {expected}");
    for id in ["torso", "leg.hind.left", "tail", "ear.left"] {
        let n = node(&g, id);
        let start = resolve_anchor(&g, id, &coord(0.0, 0.0, 0.0)).unwrap();
        let end = resolve_anchor(&g, id, &coord(1.0, 0.0, 0.0)).unwrap();
        assert!((v(start.position) - v(n.segments[0].start)).length() < 1e-5);
        assert!((v(end.position) - v(n.segments.last().unwrap().end)).length() < 1e-5);
    }
}

#[test]
fn resolved_anchors_move_with_their_node() {
    let q = quadruped();
    let none = DevelopmentState::default();
    let short = compile(&q, &env(&q, &[("leg_length", 0.0)], 1.0, &[]), &none).unwrap();
    let long = compile(&q, &env(&q, &[("leg_length", 1.0)], 1.0, &[]), &none).unwrap();
    let at = |g: &AnatomyGraph| v(resolve_anchor(g, "torso", &coord(0.5, 0.0, 1.0)).unwrap().position);
    let mid = |g: &AnatomyGraph| {
        let n = node(g, "torso");
        let s = &n.segments[n.segments.len() / 2];
        (v(s.start) + v(s.end)) * 0.5
    };
    assert!(at(&long).y > at(&short).y + 0.1);
    let moved = at(&long).y - at(&short).y;
    let body = mid(&long).y - mid(&short).y;
    assert!((moved - body).abs() < 3e-3, "anchor moved {moved}, torso moved {body}");
    assert!(resolve_anchor(&long, "wing.left", &coord(0.5, 0.0, 1.0)).is_none());
}

#[test]
fn anchors_on_removed_nodes_become_orphaned() {
    let q = quadruped();
    let mut state = state_with(&["horns"]);
    state.removed = vec!["horn.left".to_string()];
    let g = compile(&q, &make_env(&q, &Spec::adult().shape(&horned_shape(&q))), &state).unwrap();
    let anchor = |id: &str, node: &str| FeatureAnchor {
        id: id.to_string(),
        kind: "scar".to_string(),
        node: node.to_string(),
        coord: AnchorCoord::default(),
        size: fx(0.01),
        strength: Fx::ONE,
        color: String::new(),
        created_tick: 0,
        status: AnchorStatus::Active,
    };
    let out = migrate_anchors(&g, &[anchor("ev-1", "horn.left"), anchor("ev-2", "horn.right")]);
    assert_eq!(out[0].status, AnchorStatus::Orphaned);
    assert_eq!(out[1].status, AnchorStatus::Active);
    assert_eq!(out[1], anchor("ev-2", "horn.right"));
}

#[test]
fn joints_contain_the_bind_pose_and_chains_connect_to_their_parents() {
    for sp in [quadruped(), biped()] {
        let g = compile(&sp, &env(&sp, &[], 1.0, &[]), &all_features()).unwrap();
        for n in &g.nodes {
            for (i, s) in n.segments.iter().enumerate() {
                let j = &s.joint;
                for k in 0..3 {
                    assert!(j.min_deg[k] <= 0.0 && j.max_deg[k] >= 0.0, "{} axis {k}", s.id);
                }
                if j.kind == JointKind::Hinge {
                    assert_eq!([j.min_deg[1], j.min_deg[2], j.max_deg[1], j.max_deg[2]], [0.0; 4], "{}", s.id);
                }
                if i > 0 {
                    assert_eq!(s.start, n.segments[i - 1].end, "{} is disconnected", s.id);
                }
            }
            if let Some(p) = &n.parent {
                // A head with a face cage: its surface is the head form the cage lies on.
                let form = thrum_gen_design::head_form::HeadForm::from_graph(&g).filter(|_| thrum_gen_design::head_form::selected(&g));
                let inside = match form {
                    Some(f) if node(&g, p).kind == StructureKind::Head => f.sdf_world(v(n.segments[0].start)) <= 0.0,
                    _ => inside_node(node(&g, p), v(n.segments[0].start)),
                };
                assert!(inside, "{} root outside {p}", n.id);
            }
        }
    }
}

#[test]
fn bounds_enclose_every_segment_mass_and_part() {
    for sp in [quadruped(), biped()] {
        let g = compile(&sp, &env(&sp, &[], 1.0, &[]), &all_features()).unwrap();
        let inside = |c: [f32; 3], r: f32| (0..3).all(|k| c[k] - r >= g.bounds_min[k] - 1e-6 && c[k] + r <= g.bounds_max[k] + 1e-6);
        for n in &g.nodes {
            for s in &n.segments {
                assert!(inside(s.start, reach(s.radii_start, &s.shape_start)) && inside(s.end, reach(s.radii_end, &s.shape_end)), "{}", s.id);
            }
            for b in &n.blobs {
                assert!(inside(b.center, max3(b.radii)), "{}:{}", n.id, b.name);
            }
            for p in &n.parts {
                if p.kind == PartKind::Loft {
                    // A loft is bounded by its path and sections, not by its chord box.
                    for (q, sec) in p.path.iter().zip(&p.sections) {
                        assert!(inside(*q, sec[0].max(sec[1])), "{}:{}", n.id, p.name);
                    }
                } else {
                    assert!(inside(p.center, max3(p.size)), "{}:{}", n.id, p.name);
                }
            }
        }
    }
}

#[test]
fn compiled_quadruped_keeps_the_fixture_bone_naming() {
    let g = adult(&quadruped());
    let f = quadruped_graph(1.0);
    for b in &f.nodes {
        let a = node(&g, &b.id);
        assert_eq!(
            (&a.parent, &a.attach_anchor, &a.parent_segment, &a.role, a.kind, a.side, &a.mirror_of, a.category),
            (&b.parent, &b.attach_anchor, &b.parent_segment, &b.role, b.kind, b.side, &b.mirror_of, b.category),
            "{}",
            a.id
        );
        assert_eq!(a.stiffness, b.stiffness, "{}", a.id);
        for k in b.anchors.keys() {
            assert!(a.anchors.contains_key(k), "{} lacks anchor {k}", a.id);
        }
        let bones =
            |n: &AnatomyNode| -> Vec<(String, String, JointKind)> { n.segments.iter().map(|s| (s.id.clone(), s.joint.role.clone(), s.joint.kind)).collect() };
        if a.kind == StructureKind::Torso {
            let ids: Vec<String> = a.segments.iter().map(|s| s.id.clone()).collect();
            assert_eq!(ids.first().map(String::as_str), Some("torso/pelvis"));
            assert_eq!(ids.last().map(String::as_str), Some("torso/chest"));
            for (i, id) in ids.iter().enumerate().skip(1).take(ids.len() - 2) {
                assert_eq!(id, &format!("torso/spine{i}"));
            }
        } else {
            assert_eq!(bones(a), bones(b));
        }
    }
    // Fixture nodes come in the same relative order.
    let order: Vec<usize> = f.nodes.iter().map(|n| g.node_index(&n.id).unwrap()).collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]));
}

fn docked_tail(frac: f64) -> AnatomyNode {
    let q = quadruped();
    let mut state = DevelopmentState::default();
    state.truncated.insert("tail".to_string(), fx(frac));
    let g = compile(&q, &env(&q, &[], 1.0, &[]), &state).unwrap_or_else(|e| panic!("tail cut at {frac}: {e}"));
    let tail = node(&g, "tail").clone();
    assert_eq!(g.landmarks["tail_tip"].position, tail.segments.last().unwrap().end);
    tail
}

#[test]
fn docked_tail_keeps_no_mass_beyond_the_cut() {
    let q = quadruped();
    let whole = compile(&q, &env(&q, &[], 1.0, &[]), &DevelopmentState::default()).unwrap();
    assert!(node(&whole, "tail").blobs.iter().any(|b| b.name == "tuft"), "the full tail carries a tuft");

    let tail = docked_tail(0.6);
    let root = v(tail.segments[0].start);
    let len = tail.chain_length();
    for b in &tail.blobs {
        let d = (v(b.center) - root).length();
        assert!(d <= len + b.blend, "blob `{}` is {d} from the root; chain {len}, blend {}", b.name, b.blend);
    }
    assert!(tail.blobs.iter().all(|b| b.name != "tuft"));

    // The tuft sits on the last segment, just past its end: a cut inside that
    // segment leaves it beyond the new tip, so it goes too.
    assert!(docked_tail(0.9).blobs.iter().all(|b| b.name != "tuft"));
}

#[test]
fn docked_tail_never_ends_in_a_stub_segment() {
    for frac in [0.5002, 0.25, 0.75, 0.9999] {
        let tail = docked_tail(frac);
        for s in &tail.segments {
            let l = (v(s.end) - v(s.start)).length();
            assert!(l >= 1e-3 - 1e-6, "cut at {frac}: segment `{}` is {l} m long", s.id);
        }
    }
    // A cut just past the second joint ends the chain at that joint.
    assert_eq!(docked_tail(0.5002).segments.len(), 2);
}

#[test]
fn left_nodes_lie_on_the_left_and_right_nodes_on_the_right() {
    for sp in [quadruped(), biped()] {
        let g = compile(&sp, &env(&sp, &[], 1.0, &[]), &all_features()).unwrap();
        for n in g.nodes.iter().filter(|n| n.side != thrum_gen_core::Side::Center) {
            let sign = if n.side == thrum_gen_core::Side::Left { 1.0 } else { -1.0 };
            let xs =
                n.segments.iter().flat_map(|s| [s.start[0], s.end[0]]).chain(n.blobs.iter().map(|b| b.center[0])).chain(n.parts.iter().map(|p| p.center[0]));
            for x in xs {
                assert!(sign * x >= -1e-4, "{}: {} lies on the wrong side (x = {x})", sp.id, n.id);
            }
        }
        for name in ["shoulder.left", "elbow.left", "hip.left", "stifle.left", "hock.left", "eye.left", "ear_base.left"] {
            assert!(g.landmarks[name].position[0] > 0.0, "{}: {name}", sp.id);
        }
        let foot = if sp.family == "biped" { "foot.leg.left" } else { "foot.leg.front.left" };
        assert!(g.landmarks[foot].position[0] > 0.0);
        // The torso's left-hand masses are on the left too.
        let t = node(&g, "torso");
        for b in t.blobs.iter().filter(|b| b.name.ends_with(".left")) {
            assert!(b.center[0] > 0.0, "{}: torso {}", sp.id, b.name);
        }
    }
}

/// Gauge of a shaped section (docs/geometry.md, "Section shape"): 1 on the surface.
fn gauge(r: [f32; 2], sh: &SectionShape, x: f32, z: f32) -> f32 {
    let (mul, pinch) = if z >= 0.0 { (sh.dorsal, sh.pinch_top) } else { (sh.ventral, sh.pinch_bottom) };
    let xn = x / r[0];
    let zn = z / (r[1] * mul);
    let s2 = xn * xn + zn * zn;
    let w = if pinch > 0.0 && s2 > 1e-30 { 1.0 - pinch.min(0.85) * zn * zn / s2 } else { 1.0 };
    let (ax, az) = ((xn / w).abs(), zn.abs());
    if sh.square <= 0.0 {
        return (ax * ax + az * az).sqrt();
    }
    let n = 2.0 + 6.0 * sh.square;
    let m = ax.max(az);
    m * ((ax / m).powf(n) + (az / m).powf(n)).powf(1.0 / n)
}

#[test]
fn eyes_sit_in_their_orbits_and_the_face_has_its_parts() {
    // The default individual (for the quadruped the soft archetype, which has no horns) and a
    // horned one.
    let cases = [quadruped(), biped()].into_iter().flat_map(|sp| {
        let horned = horned_shape(&sp);
        [(sp.clone(), BTreeMap::new()), (sp, horned)]
    });
    for (sp, shape) in cases {
        let g = build(&sp, &Spec::adult().t("horn_potential", 0.9).f("horns").shape(&shape));
        let head = node(&g, "head");
        let skull = &head.segments[0];
        let (a, b) = (v(skull.start), v(skull.end));
        let y = (b - a).normalize();
        let up = v(skull.up);
        let z = (up - y * up.dot(y)).normalize();
        let x = y.cross(z);
        for side in ["left", "right"] {
            let ball = &node(&g, &format!("eye.{side}")).parts[0];
            let c = v(ball.center);
            let s = ((c - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
            let off = c - a.lerp(b, s);
            let lerp = |p: f32, q: f32| p + (q - p) * s;
            let r = [lerp(skull.radii_start[0], skull.radii_end[0]), lerp(skull.radii_start[1], skull.radii_end[1])];
            let sh = SectionShape {
                dorsal: lerp(skull.shape_start.dorsal, skull.shape_end.dorsal),
                ventral: lerp(skull.shape_start.ventral, skull.shape_end.ventral),
                square: lerp(skull.shape_start.square, skull.shape_end.square),
                pinch_top: lerp(skull.shape_start.pinch_top, skull.shape_end.pinch_top),
                pinch_bottom: lerp(skull.shape_start.pinch_bottom, skull.shape_end.pinch_bottom),
            };
            let d = off.length();
            let surface = d / gauge(r, &sh, off.dot(x), off.dot(z));
            let r = ball.size[0];
            assert!(surface - d <= 0.26 * r && surface - d >= -0.35 * r, "{} {side}: eye centre {} inside, radius {r}", sp.id, surface - d);
            assert!(r >= 0.013, "{}: eye radius {r}", sp.id);
        }
        let nose = head.blobs.iter().find(|m| m.name == "nose").expect("nose pad");
        assert_eq!((nose.tissue, nose.zone.as_str()), (Tissue::Pad, "nose"));
        assert!(nose.radii[0] > nose.radii[1], "the nose pad is wider than tall");
        assert!(head.blobs.iter().all(|m| !m.subtract), "{}: the head carries no carving", sp.id);
        assert!(g.landmarks.contains_key("nostril.left") && g.landmarks.contains_key("mouth_corner.right"));
        // The mandible runs under the whole muzzle (measured from the muzzle's own root, which a
        // muzzle set forward of the skull's end moves forward with it).
        let muzzle = &head.segments[1];
        let root = g.landmarks.get("muzzle.root").map_or(v(muzzle.start), |l| v(l.position));
        let muzzle_len = (v(muzzle.end) - root).length();
        let mandible = node(&g, "jaw").blobs.iter().find(|m| m.name == "mandible").expect("mandible");
        assert!(2.0 * mandible.radii[1] >= 0.8 * muzzle_len, "{}: mandible {} muzzle {muzzle_len}", sp.id, 2.0 * mandible.radii[1]);
        assert!(muzzle.radii_end[1] < muzzle.radii_start[1], "the muzzle is deeper at its base");
        // A squared muzzle, unless the archetype's face sets its roundness (`0.7 (1 - roundness)`).
        match g.art.get("face.muzzle.roundness") {
            Some(r) => assert!((muzzle.shape_end.square - 0.7 * (1.0 - r)).abs() < 1e-3),
            None => assert!(muzzle.shape_end.square >= 0.15),
        }
        for side in ["left", "right"] {
            let Some(horn) = g.node(&format!("horn.{side}")) else {
                assert!(hornless(&sp, &g.design.as_ref().expect("designed").archetype), "{}: horns missing", sp.id);
                continue;
            };
            let boss = horn.blobs.iter().find(|m| m.name == "boss").expect("horn boss");
            assert_eq!(boss.tissue, Tissue::Bone);
        }
    }
}

/// Share of an eye's visible front (its disc seen along the gaze) that the head, its
/// masses, the brow and the lids at rest leave uncovered.
fn eye_visibility(g: &AnatomyGraph, side: &str) -> f32 {
    let ball = &node(g, &format!("eye.{side}")).parts[0];
    let (c, r) = (v(ball.center), ball.size[0]);
    let ax = [v(ball.axes[0]), v(ball.axes[1]), v(ball.axes[2])];
    let lids: Vec<f32> = ["upper", "lower"].iter().map(|l| 1.691 * node(g, &format!("lid.{l}.{side}")).parts[0].params[0]).collect();
    let head = node(g, "head");
    let brow = node(g, &format!("brow.{side}"));
    // Inside the shaped tube between its end sections.
    let inside_seg = |s: &thrum_gen_core::Segment, p: Vec3| {
        let (a, b) = (v(s.start), v(s.end));
        let t = (p - a).dot(b - a) / (b - a).length_squared();
        if !(0.0..=1.0).contains(&t) {
            return false;
        }
        let y = (b - a).normalize();
        let up = v(s.up);
        let z = (up - y * up.dot(y)).normalize();
        let x = y.cross(z);
        let off = p - a.lerp(b, t);
        let l = |p: f32, q: f32| p + (q - p) * t;
        let sh = SectionShape {
            dorsal: l(s.shape_start.dorsal, s.shape_end.dorsal),
            ventral: l(s.shape_start.ventral, s.shape_end.ventral),
            square: l(s.shape_start.square, s.shape_end.square),
            pinch_top: l(s.shape_start.pinch_top, s.shape_end.pinch_top),
            pinch_bottom: l(s.shape_start.pinch_bottom, s.shape_end.pinch_bottom),
        };
        let r = [l(s.radii_start[0], s.radii_end[0]), l(s.radii_start[1], s.radii_end[1])];
        gauge(r, &sh, off.dot(x), off.dot(z)) <= 1.0
    };
    let (mut total, mut free) = (0, 0);
    for i in -12..=12 {
        for j in -12..=12 {
            let (u, w) = (i as f32 / 12.0, j as f32 / 12.0);
            let q = u * u + w * w;
            if q > 0.98 {
                continue;
            }
            total += 1;
            let d = ax[0] * u + ax[1] * (1.0 - q).sqrt() + ax[2] * w;
            // Lids: a lid covers directions whose angle from its pole toward the gaze is
            // below its rest angle.
            let upper = d.dot(ax[1]).atan2(d.dot(ax[2]));
            let lower = d.dot(ax[1]).atan2(-d.dot(ax[2]));
            if upper < lids[0] || lower < lids[1] {
                continue;
            }
            let p = c + d * (1.02 * r);
            let in_mass = |n: &AnatomyNode| n.blobs.iter().any(|b| !b.subtract && inside_ellipsoid(b.center, &b.axes, b.radii, p, 1.0));
            if head.segments.iter().any(|s| inside_seg(s, p)) || in_mass(head) || in_mass(brow) {
                continue;
            }
            free += 1;
        }
    }
    free as f32 / total as f32
}

#[test]
fn most_of_each_eye_is_visible_at_rest() {
    for sp in [quadruped(), biped()] {
        for growth in [0.0, 1.0] {
            let g = build(&sp, &Spec::adult().growth(growth));
            for side in ["left", "right"] {
                let seen = eye_visibility(&g, side);
                assert!(seen >= 0.55, "{} growth {growth} {side}: {:.0} % of the eye is visible", sp.id, 100.0 * seen);
            }
        }
    }
}

#[test]
fn carving_finer_than_the_surface_grid_is_refused() {
    let sp = quadruped();
    let mut g = adult(&sp);
    assert!(validate_anatomy(&sp, &g).iter().all(|d| d.code != "anatomy.sub_resolution" && d.code != "anatomy.thin"));
    let head = g.node_index("head").unwrap();
    let mut groove = g.nodes[head].blobs[0].clone();
    groove.name = "groove".to_string();
    groove.subtract = true;
    groove.radii = [0.05, 0.05, 0.004];
    g.nodes[head].blobs.push(groove);
    let mut sliver = g.nodes[head].blobs[0].clone();
    sliver.name = "sliver".to_string();
    sliver.radii = [0.05, 0.05, 0.001];
    g.nodes[head].blobs.push(sliver);
    let codes: Vec<String> = validate_anatomy(&sp, &g).into_iter().map(|d| d.code).collect();
    assert!(codes.iter().any(|c| c == "anatomy.sub_resolution"), "{codes:?}");
    assert!(codes.iter().any(|c| c == "anatomy.thin"), "{codes:?}");
}

fn family_graphs(sp: &SpeciesDefinition) -> Vec<(String, AnatomyGraph)> {
    families(sp).into_iter().map(|(id, shape)| (id, build(sp, &Spec::adult().shape(&shape)))).collect()
}

#[test]
fn shape_families_give_clearly_different_silhouettes() {
    for sp in [quadruped(), biped()] {
        let graphs = family_graphs(&sp);
        let ratios = |g: &AnatomyGraph| {
            let body = node(g, "torso").chain_length();
            let head = node(g, "head").chain_length();
            [body / g.height(), node(g, "neck").chain_length() / body, node(g, "ear.left").chain_length() / head, node(g, "tail").chain_length() / body]
        };
        let all: Vec<[f32; 4]> = graphs.iter().map(|(_, g)| ratios(g)).collect();
        let mut distinct = 0;
        for k in 0..4 {
            let (lo, hi) = all.iter().fold((f32::MAX, f32::MIN), |(lo, hi), r| (lo.min(r[k]), hi.max(r[k])));
            if hi >= 1.15 * lo {
                distinct += 1;
            }
        }
        assert!(distinct >= 3, "{}: only {distinct} of 4 silhouette ratios differ by 15 % across families: {all:?}", sp.id);
        let ids: Vec<Vec<String>> = graphs.iter().map(|(_, g)| node_ids(g)).collect();
        assert!(ids.windows(2).all(|w| w[0] == w[1]), "families keep the same nodes");
    }
}

#[test]
fn limbs_taper_to_slim_cannons() {
    let g = adult(&quadruped());
    for leg in ["leg.front.left", "leg.hind.left"] {
        let n = node(&g, leg);
        let forearm = n.segments[1].radii_start[0];
        let carpus = n.segments[2].radii_start[0];
        let cannon = n.segments[2].radii_end[0];
        assert!(carpus <= 0.6 * forearm + 1e-6, "{leg}: carpus {carpus} forearm {forearm}");
        assert!(cannon <= 0.5 * forearm + 1e-6, "{leg}: cannon {cannon} forearm {forearm}");
    }
}

#[test]
fn coat_tufts_break_the_outline_and_water_removes_them() {
    let q = quadruped();
    let shaggy = build(&q, &Spec::adult().t("mane_potential", 1.0).t("coat_thickness", 1.0).a("insulation", 1.0));
    let count = |g: &AnatomyGraph, id: &str, prefix: &str| node(g, id).blobs.iter().filter(|b| b.name.starts_with(prefix)).count();
    assert!(count(&shaggy, "neck", "tuft.mane.") >= 2, "a mane of tufts");
    assert!(count(&shaggy, "neck", "tuft.ruff.") >= 2, "a chest ruff");
    assert!(count(&shaggy, "head", "tuft.cheek.left.") >= 1);
    assert!(count(&shaggy, "leg.front.left", "tuft.feather.") >= 1);
    for n in &shaggy.nodes {
        for b in n.blobs.iter().filter(|b| b.name.starts_with("tuft.")) {
            assert_eq!(b.tissue, Tissue::Fur, "coat tufts are fur: a tenth the density of flesh");
            assert!(!b.zone.is_empty());
        }
    }
    let sleek = build(&q, &Spec::adult().t("mane_potential", 1.0).t("coat_thickness", 1.0).a("aquatic", 1.0));
    assert!(sleek.nodes.iter().all(|n| n.blobs.iter().all(|b| !b.name.starts_with("tuft."))), "aquatic coats carry no tufts");
    assert!(errors(&q, &shaggy).is_empty() && errors(&q, &sleek).is_empty());
}

#[test]
fn a_mass_floating_free_of_its_node_is_detached() {
    let sp = quadruped();
    let mut g = adult(&sp);
    assert!(validate_anatomy(&sp, &g).iter().all(|d| d.code != "anatomy.detached"));
    let ear = g.node_index("ear.left").unwrap();
    let mut stray = g.nodes[ear].blobs[0].clone();
    stray.name = "stray".to_string();
    stray.bind2 = None;
    // Well outside the creature: half its largest extent beyond its left bound.
    let extent = (0..3).map(|k| g.bounds_max[k] - g.bounds_min[k]).fold(0.0f32, f32::max);
    stray.center[0] = g.bounds_max[0] + stray.radii.iter().copied().fold(0.0f32, f32::max) + 0.5 * extent;
    g.nodes[ear].blobs.push(stray);
    let codes: Vec<String> = validate_anatomy(&sp, &g).into_iter().filter(|d| d.code == "anatomy.detached").flat_map(|d| d.subjects).collect();
    assert!(codes.iter().any(|s| s == "ear.left"), "{codes:?}");
}

/// Parameter repairs, without the masses pulled inward to stay attached.
fn constraint_repairs(g: &AnatomyGraph) -> Vec<thrum_gen_core::Repair> {
    g.repairs.iter().filter(|r| r.constraint != "anatomy.detached").cloned().collect()
}

#[test]
fn feathering_stays_off_the_ground_and_out_of_the_support() {
    let q = quadruped();
    let g = build(&q, &Spec::adult().t("coat_thickness", 1.0).t("mane_potential", 1.0).a("insulation", 1.0));
    for n in g.nodes.iter().filter(|n| n.kind == StructureKind::Limb) {
        for b in n.blobs.iter().filter(|b| b.name.starts_with("tuft.")) {
            assert!(ellipsoid_low(b.center, &b.axes, b.radii) > 0.005, "{}:{} reaches the ground", n.id, b.name);
        }
    }
    assert!(errors(&q, &g).is_empty(), "{:?}", errors(&q, &g));
}
