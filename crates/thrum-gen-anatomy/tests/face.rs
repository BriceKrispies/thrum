//! The face vocabulary (`ontogen.face/1`, docs/face-vocabulary.md): module schemas, the parameters
//! the contract names, the contract landmarks and their order, the derived face measures of the
//! soft dog against its target, construction locality per parameter group, determinism.

mod common;

use common::*;
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_anatomy::{compile_designed, face_measures, registry, DesignInputs};
use thrum_gen_core::{content_hash, AnatomyGraph, SpeciesDefinition};
use thrum_gen_design::{
    apply_transaction, resolve_overrides, ArtProfile, Author, AuthorKind, CreatureDesign, DesignContext, DesignOverrides, IdentityInput, LevelMask,
    LoadedProfile, ModuleId, PartId, ProfileSet, ProposedRevision, RevisionLog, RevisionOp, SurfaceDesign,
};

fn storybook_profile() -> LoadedProfile {
    ArtProfile::from_json(include_str!("../../../assets/gen/profiles/storybook.json")).expect("the storybook profile loads")
}

fn designed(sp: &SpeciesDefinition, spec: &Spec, overrides: &DesignOverrides) -> (AnatomyGraph, CreatureDesign) {
    let e = make_env(sp, spec);
    let profile = storybook_profile();
    let identity = IdentityInput {
        species: sp.id.clone(),
        species_revision: sp.revision,
        creature_id: "cr-test".to_string(),
        seed: 42,
        lineage: Vec::new(),
        inherited: spec.shape.iter().map(|(k, v)| (format!("shape.{k}"), *v as f32)).collect(),
        acquired: Vec::new(),
    };
    let personality: BTreeMap<String, f32> = [("curiosity", 0.5), ("boldness", 0.5), ("calm", 0.5)].map(|(k, v)| (k.to_string(), v)).into();
    let surface = SurfaceDesign::default();
    let inputs = DesignInputs { profile: &profile, identity: &identity, personality: &personality, surface: &surface, overrides, mask: LevelMask::ALL };
    compile_designed(sp, &e.phenotype, &|n| e.lookup(n), &e.state(), &storybook(), &inputs)
        .unwrap_or_else(|err| panic!("{} {spec:?}: {err} {:?}", sp.id, err.diagnostics))
}

/// The soft (storybook dog) adult of the quadruped species.
fn soft() -> (SpeciesDefinition, Spec) {
    let sp = quadruped();
    let values = families(&sp).into_iter().find(|(f, _)| f == "soft").expect("a soft family").1;
    (sp, Spec::adult().shape(&values))
}

fn revise(design: &CreatureDesign, ops: Vec<RevisionOp>) -> DesignOverrides {
    let modules = registry();
    let mut profiles = ProfileSet::new();
    profiles.insert(storybook_profile());
    let proposal = ProposedRevision {
        ops,
        reason: "test".to_string(),
        author: Author { kind: AuthorKind::Tool, name: "test".to_string() },
        resolves: Vec::new(),
        allow_identity_change: design.plan.parts.keys().map(|p| p.to_string()).collect(),
    };
    let (_, revised) = apply_transaction(design, &RevisionLog::default(), proposal, DesignContext { modules: &modules, profiles: &profiles })
        .unwrap_or_else(|r| panic!("revision rejected: {:?}", r.findings));
    resolve_overrides(design, &revised).expect("overrides resolve")
}

fn set(part: &str, param: &str, value: f32) -> RevisionOp {
    RevisionOp::SetParam { part: PartId::new(part).unwrap(), param: param.to_string(), value }
}

fn param(design: &CreatureDesign, part: &str, name: &str) -> f32 {
    design.part(&PartId::new(part).unwrap()).and_then(|p| p.params.get(name)).unwrap_or_else(|| panic!("{part}#{name}")).value
}

fn node<'a>(g: &'a AnatomyGraph, id: &str) -> &'a thrum_gen_core::AnatomyNode {
    g.nodes.iter().find(|n| n.id == id).unwrap_or_else(|| panic!("no node `{id}`"))
}

fn blob(g: &AnatomyGraph, name: &str) -> thrum_gen_core::Blob {
    node(g, "head").blobs.iter().find(|b| b.name == name).unwrap_or_else(|| panic!("no head mass `{name}`")).clone()
}

fn lm(g: &AnatomyGraph, name: &str) -> Vec3 {
    Vec3::from_array(g.landmarks.get(name).unwrap_or_else(|| panic!("no landmark `{name}`")).position)
}

// ------------------------------------------------------------------ vocabulary

#[test]
fn every_face_module_schema_lists_its_kinds_and_validates() {
    let r = registry();
    for k in thrum_gen_design::face::KINDS {
        let modules: Vec<String> = if k.module == "ear" {
            ["ear.round", "ear.pricked", "ear.leaf", "ear.floppy"].iter().map(|s| s.to_string()).collect()
        } else {
            vec![k.module.to_string()]
        };
        for m in modules {
            let schema = r.get(&ModuleId::new(&m).unwrap()).unwrap_or_else(|| panic!("no module `{m}`"));
            let kind = schema.parts.iter().find(|s| s.kind == k.kind).unwrap_or_else(|| panic!("`{m}` lists no `{}`", k.kind));
            for p in k.params() {
                let spec = kind.params.iter().find(|s| s.name == p.name).unwrap_or_else(|| panic!("`{m}` {} has no `{}`", k.kind, p.name));
                assert_eq!(spec.unit, p.unit, "{} {}", k.kind, p.name);
                assert!(spec.range.contains(spec.default), "{} {}", k.kind, p.name);
            }
        }
    }
}

/// The contract parameters this implementation realizes (docs/face-vocabulary.md sections 1-7), as
/// `(part, parameter)` on the soft dog. Parameters left out are listed in the face vocabulary's
/// docs with the capability they need.
const CONTRACT: &[(&str, &[&str])] = &[
    ("head/skull", &["width", "height", "length", "dome", "crown_peak", "occiput", "temple_width", "parietal_flat"]),
    ("head/forehead", &["slope", "fullness", "height", "spot_size", "spot_side", "spot_height"]),
    ("head/stop", &["depth", "softness"]),
    ("head/brow.left", &["prominence", "arch", "inner_height", "outer_height", "thickness", "tilt", "spot_size", "spot_offset"]),
    ("head/temple.left", &["hollow"]),
    ("head/eye.left", &["diameter", "spacing", "height", "forward", "depth", "tilt", "bulge"]),
    ("head/eye.left/sclera", &["visible"]),
    ("head/eye.left/iris", &["diameter", "limbus_width", "limbus_darkness", "pattern", "gradient"]),
    ("head/eye.left/pupil", &["diameter", "shape", "offset_yaw", "offset_pitch"]),
    ("head/eye.left/highlight.primary", &["size", "clock", "radius", "sharpness"]),
    ("head/eye.left/highlight.secondary", &["size", "clock", "radius", "sharpness"]),
    ("head/eye.left/lid.upper", &["closure", "arc", "peak", "thickness", "crease_height", "overhang", "margin_darkness"]),
    ("head/eye.left/lid.lower", &["closure", "arc", "sag", "thickness", "margin_darkness"]),
    ("head/eye.left/canthus.inner", &["height", "sharpness", "tear_duct"]),
    ("head/eye.left/canthus.outer", &["height", "sharpness", "reach"]),
    ("head/eye.left/socket", &["rim", "depth", "shadow"]),
    ("head/eye.left/ring", &["width", "colour"]),
    (
        "head/muzzle",
        &[
            "length",
            "width_root",
            "width_tip",
            "depth_root",
            "depth_tip",
            "bridge_profile",
            "bridge_width",
            "pitch",
            "roundness",
            "patch_reach",
            "patch_cheek_reach",
        ],
    ),
    ("head/muzzle/bridge", &["flatness"]),
    ("head/muzzle/whisker_pad.left", &["fullness", "height", "forward"]),
    ("head/nose", &["width", "height", "depth", "protrusion", "tilt", "shape", "top_notch", "roundness", "gloss"]),
    ("head/nose/nostril.left", &["size", "spacing", "angle", "depth", "slit"]),
    ("head/nose/philtrum", &["depth", "width", "length"]),
    ("head/mouth/line", &["width", "curve", "corner_lift", "corner_depth", "front_drop", "thickness", "darkness"]),
    ("head/mouth/lip.upper", &["fullness", "overhang", "flew_length"]),
    ("head/mouth/lip.lower", &["fullness", "visible"]),
    ("head/mouth/corner.left", &["position", "tuck"]),
    ("head/mouth/interior", &["depth"]),
    ("head/chin", &["prominence", "width", "recede"]),
    ("head/jaw", &["width", "depth", "angle", "line_softness"]),
    ("head/cheek.left", &["fullness", "height", "forward", "width", "softness", "spot_size", "spot_height"]),
    ("head/cheek.left/ruff", &["length", "lobes", "direction"]),
    ("head/zygomatic.left", &["prominence"]),
    ("head/throat", &["fullness", "dewlap"]),
    ("head/ear.left", &["length", "width", "thickness"]),
    ("head/ear.left/root", &["angle", "forward", "width", "sink", "fold_angle"]),
    ("head/ear.left/base", &["lift", "burr", "arch"]),
    ("head/ear.left/leather", &["hang", "swing", "facing", "curl", "cup", "fullness", "taper", "widest_at"]),
    ("head/ear.left/rim", &["roundness"]),
    ("head/ear.left/tip", &["shape", "curl"]),
    ("head/ear.left/fur", &["length", "feathering"]),
];

#[test]
fn every_contract_parameter_is_declared_with_a_binding_and_mirrored() {
    let (sp, spec) = soft();
    let (_, design) = designed(&sp, &spec, &DesignOverrides::default());
    design.validate(&registry()).unwrap_or_else(|e| panic!("{}", e.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")));
    for (part, params) in CONTRACT {
        let id = PartId::new(*part).unwrap();
        let p = design.part(&id).unwrap_or_else(|| panic!("no part `{part}`"));
        for name in *params {
            assert!(p.params.contains_key(*name), "`{part}` has no `{name}`");
        }
        if let Some(right) = id.mirrored() {
            let r = design.part(&right).unwrap_or_else(|| panic!("no mirror of `{part}`"));
            assert_eq!(r.params.keys().collect::<Vec<_>>(), p.params.keys().collect::<Vec<_>>(), "{right}");
        }
    }
}

// ------------------------------------------------------------------ landmarks and measures

#[test]
fn the_contract_landmarks_exist_and_sit_in_order() {
    let (sp, spec) = soft();
    let (g, _) = designed(&sp, &spec, &DesignOverrides::default());
    let mut names: Vec<String> =
        ["stop", "nose.tip", "nose.top", "nose.bottom", "philtrum.base", "lip.front", "chin", "crown", "occiput"].iter().map(|s| s.to_string()).collect();
    for s in ["left", "right"] {
        for n in ["centre", "canthus.inner", "canthus.outer", "lid.upper.peak", "lid.lower.low"] {
            names.push(format!("eye.{s}.{n}"));
        }
        for n in ["inner", "peak", "outer"] {
            names.push(format!("brow.{s}.{n}"));
        }
        for n in ["root.front", "root.back", "fold", "tip"] {
            names.push(format!("ear.{s}.{n}"));
        }
        names.extend([format!("nostril.{s}"), format!("mouth.corner.{s}"), format!("jaw.angle.{s}"), format!("cheek.{s}.peak")]);
    }
    for n in &names {
        assert!(g.landmarks.contains_key(n), "no landmark `{n}`");
    }
    let (up, fwd) = (Vec3::Y, Vec3::Z);
    let h = |n: &str| lm(&g, n).dot(up);
    let f = |n: &str| lm(&g, n).dot(fwd);
    assert!(h("eye.left.centre") > h("mouth.corner.left"), "the eye sits above the mouth corner");
    assert!(h("eye.left.lid.upper.peak") > h("eye.left.centre") && h("eye.left.centre") > h("eye.left.lid.lower.low"), "the lids bracket the eye");
    assert!(h("brow.left.peak") > h("eye.left.lid.upper.peak"), "the brow is over the lid");
    assert!(h("crown") > h("eye.left.centre"), "the crown is above the eyes");
    assert!(
        h("nose.top") > h("nose.bottom") && h("nose.bottom") > h("lip.front"),
        "nose over philtrum over lip: {} {} {}",
        h("nose.top"),
        h("nose.bottom"),
        h("lip.front")
    );
    assert!(h("lip.front") > h("chin"), "the chin is under the lip");
    for n in &names {
        assert!(f("nose.tip") >= f(n) - 1e-4 || n.starts_with("ear."), "the nose tip is the most forward point of the face, not `{n}`");
        assert!(f("occiput") <= f(n) + 1e-4 || n.starts_with("ear."), "the occiput is the rearmost point, not `{n}`");
    }
    assert!(lm(&g, "eye.left.centre").x > 0.0 && lm(&g, "eye.left.canthus.outer").x > lm(&g, "eye.left.canthus.inner").x, "outer corner outside");
    assert!(h("ear.left.root.front") > h("eye.left.centre"), "the ears are set above the eye line");
    assert!(h("ear.left.tip") < h("mouth.corner.left"), "pendant ears hang below the mouth line");
}

#[test]
fn the_soft_dog_face_measures_sit_in_their_target_bands() {
    let (sp, spec) = soft();
    let (g, _) = designed(&sp, &spec, &DesignOverrides::default());
    let m = face_measures(&g);
    println!("soft dog face measures: {m:?}");
    let band = |k: &str, lo: f32, hi: f32| {
        let v = *m.get(k).unwrap_or_else(|| panic!("no measure `{k}`: {m:?}"));
        assert!((lo..=hi).contains(&v), "{k} = {v} outside {lo}..{hi}; all: {m:?}");
    };
    // The dog target (docs/face-vocabulary.md): big eyes nearly a third of the skull's width (the
    // opening's size, docs/head-sculpt.md round 10), set
    // about half the skull's width apart, a short muzzle, a narrow smiling mouth, long ears.
    band("eye_size_ratio", 0.2, 0.33);
    band("interocular_ratio", 0.44, 0.6);
    band("muzzle_ratio", 0.15, 0.36);
    band("mouth_width_ratio", 0.3, 0.56);
    band("ear_length_ratio", 0.8, 1.6);
    band("symmetry_error", 0.0, 1e-3);
    band("babyness", 0.6, 1.0);
}

#[test]
fn the_face_compiles_deterministically() {
    let (sp, spec) = soft();
    let (a, da) = designed(&sp, &spec, &DesignOverrides::default());
    let (b, db) = designed(&sp, &spec, &DesignOverrides::default());
    assert_eq!(content_hash(&a).unwrap(), content_hash(&b).unwrap());
    assert_eq!(content_hash(&da).unwrap(), content_hash(&db).unwrap());
    assert_eq!(a.face, b.face);
    assert!(!a.face.is_empty() && a.art.keys().any(|k| k.starts_with("face.")), "the soft dog's face is set and recorded");
}

// ------------------------------------------------------------------ locality

/// Compile the soft dog with `ops` applied, returning the default and the revised graph.
fn revised(ops: Vec<RevisionOp>) -> (AnatomyGraph, AnatomyGraph, CreatureDesign) {
    let (sp, spec) = soft();
    let (before, design) = designed(&sp, &spec, &DesignOverrides::default());
    if ops.is_empty() {
        return (before.clone(), before, design);
    }
    let overrides = revise(&design, ops);
    let (after, _) = designed(&sp, &spec, &overrides);
    (before, after, design)
}

fn same_nodes(a: &AnatomyGraph, b: &AnatomyGraph, ids: &[&str]) {
    for id in ids {
        assert_eq!(node(a, id), node(b, id), "`{id}` is unrelated and must not change");
    }
}

#[test]
fn the_nose_changes_only_the_nose() {
    let (design_g, _, design) = revised(Vec::new());
    let w = param(&design, "head/nose", "width");
    let (a, b, _) = revised(vec![set("head/nose", "width", w * 1.25)]);
    let _ = design_g;
    same_nodes(&a, &b, &["ear.left", "ear.right", "eye.left", "eye.right", "lid.upper.left", "brow.left", "jaw"]);
    for name in ["cranium", "cheek.left", "orbit.left", "whisker_pad.left"] {
        assert_eq!(blob(&a, name), blob(&b, name), "head mass `{name}`");
    }
    assert!(blob(&b, "nose").radii[0] > blob(&a, "nose").radii[0]);
    assert!(face_measures(&b)["nose_size_ratio"] > face_measures(&a)["nose_size_ratio"]);
}

#[test]
fn the_ear_changes_only_the_ears() {
    let (a, b, design) = {
        let (a, _, d) = revised(Vec::new());
        let hang = param(&d, "head/ear.left/leather", "hang");
        let (_, b, _) = revised(vec![set("head/ear.left/leather", "hang", hang + 15.0)]);
        (a, b, d)
    };
    let _ = design;
    same_nodes(&a, &b, &["head", "eye.left", "eye.right", "jaw", "brow.left", "lid.lower.left"]);
    let out = |g: &AnatomyGraph| lm(g, "ear.left.tip").x;
    assert!(out(&b) > out(&a), "a wider hang swings the tip out");
}

#[test]
fn the_eyes_change_only_the_eyes_and_their_sockets() {
    let (a, _, d) = revised(Vec::new());
    let s = param(&d, "head/eye.left", "spacing");
    let (_, b, _) = revised(vec![set("head/eye.left", "spacing", s + 0.06)]);
    same_nodes(&a, &b, &["ear.left", "ear.right", "jaw"]);
    for name in ["nose", "cranium", "cheek.left", "whisker_pad.left", "nasal", "lip.left"] {
        assert_eq!(blob(&a, name), blob(&b, name), "head mass `{name}`");
    }
    assert!(blob(&b, "orbit.left").center[0] > blob(&a, "orbit.left").center[0], "the socket follows the eye");
    assert!(face_measures(&b)["interocular_ratio"] > face_measures(&a)["interocular_ratio"]);
}

#[test]
fn the_mouth_changes_only_the_mouth() {
    let (a, _, d) = revised(Vec::new());
    let w = param(&d, "head/mouth/line", "width");
    let (_, b, _) = revised(vec![set("head/mouth/line", "width", w + 0.08)]);
    same_nodes(&a, &b, &["ear.left", "eye.left", "brow.left", "lid.upper.left"]);
    for name in ["nose", "cranium", "cheek.left", "orbit.left"] {
        assert_eq!(blob(&a, name), blob(&b, name), "head mass `{name}`");
    }
    assert!(face_measures(&b)["mouth_width_ratio"] > face_measures(&a)["mouth_width_ratio"]);
}

#[test]
fn the_brows_and_cheeks_change_only_themselves() {
    let (a, _, d) = revised(Vec::new());
    let inner = param(&d, "head/brow.left", "inner_height");
    let (_, b, _) = revised(vec![set("head/brow.left", "inner_height", inner + 0.3)]);
    same_nodes(&a, &b, &["head", "ear.left", "eye.left", "jaw"]);
    assert!(lm(&b, "brow.left.inner").y > lm(&a, "brow.left.inner").y, "the inner end rises");
    let full = param(&d, "head/cheek.left", "fullness");
    let (_, c, _) = revised(vec![set("head/cheek.left", "fullness", full + 0.1)]);
    same_nodes(&a, &c, &["ear.left", "eye.left", "brow.left", "jaw"]);
    for name in ["nose", "orbit.left", "cranium"] {
        assert_eq!(blob(&a, name), blob(&c, name), "head mass `{name}`");
    }
    assert!(face_measures(&c)["cheek_fullness"] > face_measures(&a)["cheek_fullness"]);
}

#[test]
fn the_muzzle_length_and_the_stop_move_their_measures() {
    let (a, _, d) = revised(Vec::new());
    let l = param(&d, "head/muzzle", "length");
    let (_, b, _) = revised(vec![set("head/muzzle", "length", l + 0.06)]);
    same_nodes(&a, &b, &["ear.left", "eye.left", "brow.left"]);
    assert!(face_measures(&b)["muzzle_ratio"] > face_measures(&a)["muzzle_ratio"]);
    let s = param(&d, "head/stop", "depth");
    let (_, c, _) = revised(vec![set("head/stop", "depth", s + 0.1)]);
    same_nodes(&a, &c, &["ear.left", "eye.left", "jaw"]);
    assert!(face_measures(&c)["stop_depth"] > face_measures(&a)["stop_depth"]);
}

#[test]
fn the_lids_change_only_the_lids() {
    let (a, _, d) = revised(Vec::new());
    let c = param(&d, "head/eye.left/lid.upper", "closure");
    let (_, b, _) = revised(vec![set("head/eye.left/lid.upper", "closure", c + 0.3)]);
    same_nodes(&a, &b, &["head", "ear.left", "eye.left", "brow.left", "jaw", "lid.lower.left"]);
    let k = |g: &AnatomyGraph| node(g, "lid.upper.left").parts[0].params[0];
    assert!(k(&b) > k(&a), "the lid shuts further");
}
