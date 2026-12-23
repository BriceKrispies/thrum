//! Generated creatures: build from a generator definition, live generator edits, undo and
//! determinism. Quality is low and the texture size 256 to keep the bake cheap.
use thrum_core::def::{CreatureDef, ParamInfo};
use thrum_core::Vec3;
use thrum_sim::{Creature, World};

const TANSY: &str = include_str!("../../../creatures/tansy.json");
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const ID: &str = "gen_test";

/// Tansy's personality, behaviour and motor sections with the morphology replaced by a generator.
fn generated_def() -> CreatureDef {
    let mut v: serde_json::Value = serde_json::from_str(TANSY).expect("shipped creature parses");
    v["id"] = ID.into();
    v["morphology"]["parts"] = serde_json::json!([]);
    v["generator"] = serde_json::json!({
        "species": "assets/gen/species/quadruped.json",
        "seed": 42,
        "quality": "low",
        "texture_size": 256
    });
    serde_json::from_value(v).expect("generated definition parses")
}

fn world_with(def: CreatureDef) -> World {
    let mut w = World::new();
    w.set_asset_root(ROOT);
    w.add_creature(def, Vec3::ZERO, 0.0).expect("generated creature builds");
    w
}

fn creature(w: &World) -> &Creature {
    w.creature(ID).expect("creature present")
}

fn finite(c: &Creature) -> bool {
    c.skin_matrices().iter().all(|m| m.to_cols_array().iter().all(|x| x.is_finite()))
}

fn base_colour(c: &Creature) -> Vec<u8> {
    c.assets.textures.as_ref().map(|t| t.base_color.rgba.clone()).unwrap_or_default()
}

fn positions(c: &Creature) -> Vec<[f32; 3]> {
    c.assets.mesh.vertices.iter().map(|v| v.pos).collect()
}

fn gen_params(w: &mut World, prefix: &str) -> Vec<ParamInfo> {
    let c = w.creature_mut(ID).expect("creature present");
    c.param_infos().expect("parameters list").into_iter().filter(|p| p.path.starts_with(prefix)).collect()
}

#[test]
fn generated_creature_steps_with_textures_and_face() {
    let mut w = world_with(generated_def());
    w.advance(120);
    let c = creature(&w);
    assert!(finite(c), "skin matrices must be finite after 120 ticks");
    assert!(c.assets.textures.is_some(), "generated creature carries baked textures");
    assert_eq!(c.assets.face.as_ref().map(|f| f.eyes.len()), Some(2), "two face eyes");
}

#[test]
fn material_edit_replaces_only_textures() {
    let mut w = world_with(generated_def());
    let (verts, bones, colour_before, seq_before) = {
        let c = creature(&w);
        (c.assets.mesh.vertices.len(), c.assets.skeleton.bones.len(), base_colour(c), c.revisions.head().seq)
    };
    let report = w.set_param(ID, "gen.material.base.r", 0.05, "test").expect("material edit applies");
    assert!(report.changed.iter().any(|s| s == "def.generator.material"));
    assert!(report.rebuilt.iter().any(|(n, _)| n == "textures"), "textures rebuilt");
    assert!(!report.rebuilt.iter().any(|(n, _)| n == "generated_geometry"), "geometry kept");
    let c = creature(&w);
    assert_eq!(c.assets.mesh.vertices.len(), verts);
    assert_eq!(c.assets.skeleton.bones.len(), bones);
    assert_ne!(base_colour(c), colour_before, "base colour texture changed");
    assert!(c.revisions.head().seq > seq_before, "edit recorded as a revision");
}

#[test]
fn genome_edit_changes_mesh_and_out_of_range_is_rejected() {
    let mut w = world_with(generated_def());
    let trait_param = gen_params(&mut w, "gen.genome.leg_length").into_iter().next().expect("species has a leg_length trait");
    let before = positions(creature(&w));
    // Move to the bound farther from the current value, so the change is real.
    let target = if trait_param.value - trait_param.min > trait_param.max - trait_param.value { trait_param.min } else { trait_param.max };
    w.set_param(ID, &trait_param.path, target, "test").expect("in-range genome edit applies");
    assert_ne!(positions(creature(&w)), before, "mesh changes with the genome");

    let def_before = creature(&w).def.clone();
    let seq_before = creature(&w).revisions.head().seq;
    let out_of_range = trait_param.max as f32 + 1.0;
    assert!(w.set_param(ID, &trait_param.path, out_of_range, "test").is_err(), "out-of-range value is rejected");
    assert_eq!(creature(&w).def, def_before, "definition unchanged");
    assert_eq!(creature(&w).revisions.head().seq, seq_before, "no revision recorded");
}

#[test]
fn undo_restores_previous_textures() {
    let mut w = world_with(generated_def());
    let colour_before = base_colour(creature(&w));
    w.set_param(ID, "gen.material.base.r", 0.05, "test").expect("material edit applies");
    assert_ne!(base_colour(creature(&w)), colour_before);
    let c = w.creature_mut(ID).expect("creature present");
    c.undo().expect("a revision to undo to");
    assert_eq!(base_colour(creature(&w)), colour_before, "undo restores the previous textures");
    assert!(creature(&w).def.generator.as_ref().is_some_and(|g| !g.overrides.contains_key("material.base.r")));
}

#[test]
fn identical_worlds_have_equal_state_hashes_after_300_ticks() {
    let mut a = world_with(generated_def());
    let mut b = world_with(generated_def());
    a.advance(300);
    b.advance(300);
    assert_eq!(a.state_hash(), b.state_hash());
}

#[test]
fn part_based_definition_serializes_without_generator_key() {
    let def: CreatureDef = serde_json::from_str(include_str!("../../../creatures/tansy_parts.json")).expect("shipped creature parses");
    let v = serde_json::to_value(&def).expect("serializes");
    assert!(v.get("generator").is_none());
}
