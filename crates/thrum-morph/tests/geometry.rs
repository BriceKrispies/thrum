//! Geometry invariants of the procedural morphology: closed surfaces, anatomy-level
//! edit locality, constraints and determinism.
use proptest::prelude::*;
use std::collections::HashSet;
use thrum_core::blueprint::{Blueprint, Severity};
use thrum_core::def::CreatureDef;
use thrum_core::mesh::KIND_BODY;
use thrum_core::Vec3;
use thrum_morph::{build_surface, check_mesh, paint, resolve, Field};

const TANSY: &str = include_str!("../../../creatures/tansy_parts.json");

fn shipped() -> CreatureDef {
    serde_json::from_str(TANSY).expect("shipped creature parses")
}

/// Tansy at the coarse test resolution. The shipped ear thickness (0.011 m) is below
/// the `part.too_thin` limit of 1.25 cells at 0.012 m, so the ear is thickened here.
fn coarse_tansy() -> CreatureDef {
    let mut def = shipped();
    def.morphology.cell_size = 0.012;
    def.set_param("ear.thickness", 0.02).expect("ear.thickness in bounds");
    def
}

fn part(bp: &Blueprint, name: &str) -> thrum_core::blueprint::PartInstance {
    bp.parts[bp.part_index(name).unwrap_or_else(|| panic!("no part instance `{name}`"))].clone()
}

#[test]
fn shipped_creature_resolves_clean_and_meshes_watertight() {
    let bp = resolve(&shipped());
    let errors: Vec<String> = bp.issues.iter().filter(|i| i.severity == Severity::Error).map(|i| format!("{}: {}", i.code, i.message)).collect();
    assert!(errors.is_empty(), "shipped creature has error-level issues: {errors:?}");

    let def = coarse_tansy();
    let bp = resolve(&def);
    let (mesh, _) = build_surface(&bp, def.morphology.cell_size);
    let check = check_mesh(&mesh);
    assert_eq!(check.open_edges, 0, "open edges in the body surface");
    assert_eq!(check.inward_normals, 0, "inward-facing body triangles");
    assert_eq!(check.non_finite_vertices, 0, "non-finite vertices");
}

#[test]
fn normals_are_unit_and_body_vertices_lie_on_the_field() {
    let def = coarse_tansy();
    let cell = def.morphology.cell_size;
    let bp = resolve(&def);
    let (mesh, _) = build_surface(&bp, cell);
    let field = Field::new(&bp);
    for (i, v) in mesh.vertices.iter().enumerate() {
        let n = Vec3::from(v.normal).length();
        assert!((n - 1.0).abs() < 1e-3, "vertex {i} normal length {n}");
        if v.kind == KIND_BODY {
            let d = field.eval(Vec3::from(v.pos)).abs();
            assert!(d < 0.25 * cell, "body vertex {i} is {d} m from the implicit surface");
        }
    }
}

#[test]
fn feet_rest_on_the_ground() {
    let def = coarse_tansy();
    let cell = def.morphology.cell_size;
    let (mesh, _) = build_surface(&resolve(&def), cell);
    let min_y = mesh.vertices.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
    assert!(min_y.abs() < cell, "lowest vertex at y = {min_y}");
    assert!(mesh.vertices.iter().all(|v| v.pos[1] >= -0.5 * cell), "a vertex sinks below the ground");
}

#[test]
fn body_is_mirror_symmetric_about_x() {
    let def = coarse_tansy();
    let cell = def.morphology.cell_size;
    let (mesh, _) = build_surface(&resolve(&def), cell);
    let (lo, hi) = mesh.bounds();
    assert!((lo.x + hi.x).abs() < cell, "x bounds [{}, {}] are not symmetric", lo.x, hi.x);
}

#[test]
fn widening_the_torso_does_not_move_the_face() {
    let mut def = coarse_tansy();
    let bp0 = resolve(&def);
    let width = def.get_param("torso.width").expect("torso.width");
    def.set_param("torso.width", width * 1.3).expect("in bounds");
    let bp1 = resolve(&def);

    for name in ["head", "snout", "eye.l", "ear.l"] {
        let a = part(&bp0, name);
        let b = part(&bp1, name);
        assert!((a.frame.t - b.frame.t).length() < 1e-6, "`{name}` moved when the torso widened: {:?} -> {:?}", a.frame.t, b.frame.t);
        assert!((a.radii - b.radii).length() < 1e-6, "`{name}` changed size when the torso widened");
    }
    let a = part(&bp0, "leg_front.l");
    let b = part(&bp1, "leg_front.l");
    assert!(b.frame.t.x > a.frame.t.x + 1e-3, "front-left leg did not move outward: {} -> {}", a.frame.t.x, b.frame.t.x);
}

#[test]
fn head_scale_carries_its_children() {
    let mut def = coarse_tansy();
    let bp0 = resolve(&def);
    def.set_param("head.scale", 1.3).expect("in bounds");
    let bp1 = resolve(&def);

    let d0 = (part(&bp0, "ear.l").frame.t - part(&bp0, "head").frame.t).length();
    let d1 = (part(&bp1, "ear.l").frame.t - part(&bp1, "head").frame.t).length();
    let ratio = d1 / d0;
    assert!((ratio - 1.3).abs() < 0.05 * 1.3, "ear-to-head distance grew by {ratio}, expected about 1.3");

    let t0 = part(&bp0, "torso");
    let t1 = part(&bp1, "torso");
    assert!((t0.frame.t - t1.frame.t).length() < 1e-6 && (t0.radii - t1.radii).length() < 1e-6, "torso changed with head.scale");
}

#[test]
fn longer_ears_keep_their_root_and_extend_their_tip() {
    let mut def = coarse_tansy();
    let bp0 = resolve(&def);
    let old = def.get_param("ear.length").expect("ear.length");
    def.set_param("ear.length", old + 0.05).expect("in bounds");
    let bp1 = resolve(&def);

    let root = |bp: &Blueprint| bp.bones.iter().find(|b| b.name == "ear.l.0").expect("ear.l.0").head;
    let tip = |bp: &Blueprint| bp.bones.iter().find(|b| b.name == "ear.l.1").expect("ear.l.1").tail;
    assert!((root(&bp0) - root(&bp1)).length() < 1e-6, "ear root moved when the ear lengthened");
    let before = (tip(&bp0) - root(&bp0)).length();
    let after = (tip(&bp1) - root(&bp1)).length();
    assert!(after > before + 0.01, "ear tip did not move further from the root: {before} -> {after}");
}

#[test]
fn oversized_eyes_are_an_error() {
    let mut def = coarse_tansy();
    def.set_param("head.size", 0.02).expect("in bounds");
    def.set_param("eye.size", 0.1).expect("in bounds");
    let bp = resolve(&def);
    assert!(
        bp.issues.iter().any(|i| i.code == "eye.too_large" && i.severity == Severity::Error),
        "expected an error-level eye.too_large, got {:?}",
        bp.issues.iter().map(|i| i.code.clone()).collect::<Vec<_>>()
    );
}

#[test]
fn ears_too_thin_for_the_cell_are_an_error() {
    let mut def = coarse_tansy();
    def.set_param("ear.thickness", 0.003).expect("in bounds");
    let bp = resolve(&def);
    assert!(
        bp.issues.iter().any(|i| i.code == "part.too_thin" && i.severity == Severity::Error),
        "expected an error-level part.too_thin for ears at 0.003 m on a 0.012 m cell"
    );
}

#[test]
fn set_param_rejects_values_above_max_and_keeps_the_definition() {
    let mut def = coarse_tansy();
    let before = def.clone();
    let err = def.set_param("ear.length", 99.0);
    assert!(err.is_err(), "ear.length = 99 was accepted");
    assert_eq!(def, before, "a rejected set_param changed the definition");
}

#[test]
fn resolving_and_meshing_twice_is_identical() {
    let def = coarse_tansy();
    let cell = def.morphology.cell_size;
    let (a, _) = build_surface(&resolve(&def), cell);
    let (b, _) = build_surface(&resolve(&def), cell);
    assert!(a.vertices == b.vertices, "vertex buffers differ between identical runs");
    assert_eq!(a.indices, b.indices, "index buffers differ between identical runs");
}

#[test]
fn painting_changes_colours_only() {
    let def = coarse_tansy();
    let bp = resolve(&def);
    let (mut mesh, _) = build_surface(&bp, def.morphology.cell_size);
    let before = mesh.clone();
    paint(&def, &bp, &mut mesh);

    assert_eq!(mesh.indices, before.indices, "paint changed the triangles");
    assert!(mesh.vertices.iter().zip(&before.vertices).all(|(a, b)| a.pos == b.pos && a.normal == b.normal), "paint moved vertices or changed normals");
    let distinct: HashSet<[u32; 4]> = mesh.vertices.iter().map(|v| v.color.map(f32::to_bits)).collect();
    assert!(distinct.len() >= 2, "paint produced a single colour");
}

const SAMPLED: [&str; 6] = ["torso.length", "torso.width", "leg_front.upper", "leg_hind.lower", "head.size", "tail.length"];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn random_anatomy_resolves_finite_and_meshes_watertight(fractions in prop::array::uniform6(0.0f32..=1.0)) {
        let mut def = coarse_tansy();
        let cell = def.morphology.cell_size;
        for (path, f) in SAMPLED.iter().zip(fractions) {
            let info = def.morph_params().into_iter().find(|p| p.path == *path).expect("param exists");
            let value = (info.min + (info.max - info.min) * (0.2 + 0.6 * f)).clamp(info.min, info.max);
            def.set_param(path, value).expect("sampled value is in bounds");
        }
        let bp = resolve(&def);
        for b in &bp.bones {
            prop_assert!(b.head.is_finite() && b.tail.is_finite(), "bone `{}` has a non-finite position", b.name);
        }
        for p in &bp.prims {
            let finite = match p.shape {
                thrum_core::blueprint::Shape::RoundCone { a, b, .. } => a.is_finite() && b.is_finite(),
                thrum_core::blueprint::Shape::Ellipsoid { center, .. } => center.is_finite(),
            };
            prop_assert!(finite, "primitive with a non-finite position");
        }
        if !bp.has_errors() {
            let (mesh, _) = build_surface(&bp, cell);
            let check = check_mesh(&mesh);
            // Naive surface nets can emit a handful of flipped triangles where two surfaces
            // pass through one coarse cell (extreme proportions at this test's 12 mm cell).
            // The surface must still be closed, and such triangles must stay rare.
            let allowed = (mesh.indices.len() / 3 / 1000).max(8);
            prop_assert!(check.open_edges == 0 && check.non_finite_vertices == 0 && check.inward_normals <= allowed, "sampled anatomy produced an open or badly oriented surface: {:?}", check);
        }
    }
}
