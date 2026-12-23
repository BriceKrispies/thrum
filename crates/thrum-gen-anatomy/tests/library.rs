//! The construction library and the designed compile (docs/design-ir.md, sections 1-9).

mod common;

use common::*;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_anatomy::{compile_anatomy, compile_designed, module_ids, registry, validate_modules, validate_relations, DesignInputs};
use thrum_gen_core::{content_hash, AnatomyGraph, PartKind, SpeciesDefinition, StructureKind};
use thrum_gen_design::{
    apply_transaction, resolve_overrides, ArtProfile, Author, AuthorKind, CreatureDesign, DesignContext, DesignOverrides, IdentityInput, LevelMask,
    LoadedProfile, ModuleId, PartId, ProfileSet, ProposedRevision, RelationId, RelationKind, RevisionLog, RevisionOp, Subject, SurfaceDesign,
};

fn storybook_profile() -> LoadedProfile {
    ArtProfile::from_json(include_str!("../../../assets/gen/profiles/storybook.json")).expect("the storybook profile loads")
}

fn part(s: &str) -> PartId {
    PartId::new(s).unwrap()
}

/// Compile `spec` with the design layer: `(graph, default design)`.
fn designed(sp: &SpeciesDefinition, spec: &Spec, overrides: &DesignOverrides, mask: LevelMask) -> (AnatomyGraph, CreatureDesign) {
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
    let inputs = DesignInputs { profile: &profile, identity: &identity, personality: &personality, surface: &surface, overrides, mask };
    compile_designed(sp, &e.phenotype, &|n| e.lookup(n), &e.state(), &storybook(), &inputs)
        .unwrap_or_else(|err| panic!("{} {spec:?}: {err} {:?}", sp.id, err.diagnostics))
}

fn default_design(sp: &SpeciesDefinition, spec: &Spec) -> (AnatomyGraph, CreatureDesign) {
    designed(sp, spec, &DesignOverrides::default(), LevelMask::ALL)
}

/// Every archetype of both species, adult and young.
fn individuals() -> Vec<(SpeciesDefinition, Spec, String)> {
    let mut out = Vec::new();
    for sp in [quadruped(), biped()] {
        for (family, values) in families(&sp) {
            for growth in [1.0, 0.35] {
                out.push((sp.clone(), Spec::adult().growth(growth).shape(&values), format!("{} {family} g{growth}", sp.id)));
            }
        }
    }
    out
}

/// Apply one revision to a default design and resolve its overrides.
fn revise(design: &CreatureDesign, ops: Vec<RevisionOp>) -> DesignOverrides {
    let modules = registry();
    let mut profiles = ProfileSet::new();
    profiles.insert(storybook_profile());
    let proposal = ProposedRevision {
        ops,
        reason: "test".to_string(),
        author: Author { kind: AuthorKind::Tool, name: "test".to_string() },
        resolves: Vec::new(),
        allow_identity_change: Vec::new(),
    };
    let (_, revised) = apply_transaction(design, &RevisionLog::default(), proposal, DesignContext { modules: &modules, profiles: &profiles })
        .unwrap_or_else(|r| panic!("revision rejected: {:?}", r.findings));
    resolve_overrides(design, &revised).expect("overrides resolve")
}

fn node<'a>(g: &'a AnatomyGraph, id: &str) -> &'a thrum_gen_core::AnatomyNode {
    g.nodes.iter().find(|n| n.id == id).unwrap_or_else(|| panic!("no node `{id}`"))
}

#[test]
fn every_module_schema_validates_its_own_defaults() {
    let r = registry();
    let ids: BTreeSet<ModuleId> = module_ids().into_iter().collect();
    assert_eq!(r.iter().map(|m| m.id.clone()).collect::<BTreeSet<_>>(), ids, "every module is registered once");
    for m in r.iter() {
        assert!(!m.id.as_str().is_empty());
        for p in &m.params {
            assert!(p.range.is_valid(), "{} {}: range {}", m.id, p.name, p.range);
            assert!(p.default.is_finite() && p.range.contains(p.default), "{} {}: default {} outside {}", m.id, p.name, p.default, p.range);
        }
    }
    for id in [
        "quadruped_trunk",
        "biped_trunk",
        "vertebrate_limb",
        "shoulder_transition",
        "haunch",
        "paw",
        "hoof",
        "cranium",
        "muzzle",
        "mouth",
        "cheek",
        "eye_socket",
        "eyelid",
        "ear.floppy",
        "ear.pricked",
        "ear.round",
        "tail",
        "juvenile_proportions",
        "soft_tissue_overlap",
        "joint_deformation",
    ] {
        assert!(ids.contains(&ModuleId::new(id).unwrap()), "the library has `{id}`");
    }
    // Ear designs share one schema, so a design swap keeps every parameter.
    let ear = |id: &str| {
        let m = r.get(&ModuleId::new(id).unwrap()).unwrap();
        m.all_params().map(|p| (p.name.clone(), p.unit)).collect::<Vec<_>>()
    };
    assert_eq!(ear("ear.floppy"), ear("ear.pricked"));
    assert_eq!(r.get(&ModuleId::new("paw").unwrap()).unwrap().params, r.get(&ModuleId::new("hoof").unwrap()).unwrap().params);
}

#[test]
fn the_default_design_of_every_archetype_validates() {
    let modules = registry();
    for (sp, spec, name) in individuals() {
        let (_, design) = default_design(&sp, &spec);
        if let Err(errors) = design.validate(&modules) {
            panic!("{name}: {}", errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"));
        }
        assert!(design.plan.parts.len() > 30, "{name}: {} parts", design.plan.parts.len());
    }
}

#[test]
fn the_default_design_compiles_to_the_plain_graph() {
    for (sp, spec, name) in individuals() {
        let e = make_env(&sp, &spec);
        let plain = compile_anatomy(&sp, &e.phenotype, &|n| e.lookup(n), &e.state(), &storybook()).unwrap();
        let (graph, design) = default_design(&sp, &spec);
        assert_eq!(content_hash(&graph).unwrap(), content_hash(&plain).unwrap(), "{name}: the designed graph is the plain one");
        // An unrevised design resolves to no overrides, so the second pass never runs for it.
        assert!(resolve_overrides(&design, &design).unwrap().is_empty(), "{name}");
    }
}

#[test]
fn the_quadruped_parts_are_named_as_the_mesh_names_vertices() {
    let (_, design) = default_design(&quadruped(), &Spec::adult());
    let mut fixed: BTreeSet<String> = [
        "body",
        "body/trunk",
        "body/trunk/pelvis",
        "body/trunk/waist",
        "body/trunk/ribcage",
        "body/neck",
        "head",
        "head/skull",
        "head/muzzle",
        "head/nose",
        "head/mouth",
        "head/jaw",
        // The face vocabulary's finer parts (docs/face-vocabulary.md).
        "head/forehead",
        "head/stop",
        "head/muzzle/bridge",
        "head/chin",
        "head/mouth/lip.upper",
        "head/mouth/lip.lower",
        "head/mouth/interior",
        // Painted or volume-only face parts: no vertex of their own, a texel region or a mass.
        "head/mouth/line",
        "head/nose/philtrum",
        "head/throat",
        "tail",
        "tail/root",
        "tail/tip",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for side in ["left", "right"] {
        for p in ["cheek", "brow", "eye", "ear"] {
            fixed.insert(format!("head/{p}.{side}"));
        }
        fixed.insert(format!("head/eye.{side}/lid.upper"));
        fixed.insert(format!("head/eye.{side}/lid.lower"));
        for p in ["canthus.inner", "canthus.outer", "sclera", "iris", "pupil", "highlight.primary", "highlight.secondary", "socket", "ring"] {
            fixed.insert(format!("head/eye.{side}/{p}"));
        }
        for p in ["root", "base", "leather", "rim", "tip", "fur"] {
            fixed.insert(format!("head/ear.{side}/{p}"));
        }
        for p in [
            format!("head/temple.{side}"),
            format!("head/zygomatic.{side}"),
            format!("head/cheek.{side}/ruff"),
            format!("head/muzzle/whisker_pad.{side}"),
            format!("head/nose/nostril.{side}"),
            format!("head/mouth/corner.{side}"),
        ] {
            fixed.insert(p);
        }
        for p in ["", "/shoulder", "/upper", "/elbow", "/lower", "/wrist", "/paw"] {
            fixed.insert(format!("limb.fore.{side}{p}"));
        }
        for p in ["", "/hip", "/haunch", "/upper", "/knee", "/lower", "/ankle", "/paw"] {
            fixed.insert(format!("limb.hind.{side}{p}"));
        }
    }
    // The default archetype's ruff: the volume on the neck, under its fur lobes.
    fixed.insert("body/neck/ruff".to_string());
    let detail = |id: &str| {
        let leaf = id.rsplit('/').next().unwrap_or("");
        (id.contains("/paw/") && ["claw.", "nail.", "toe.", "hoof.", "dewclaw."].iter().any(|p| leaf.starts_with(p)))
            || leaf.starts_with("clump.")
            || leaf.starts_with("lobe.")
    };
    let ids: BTreeSet<String> = design.plan.parts.keys().map(|p| p.to_string()).collect();
    let structural: BTreeSet<String> = ids.iter().filter(|id| !detail(id)).cloned().collect();
    assert_eq!(structural, fixed, "design parts against the mesh's part names");
    let claws: Vec<&String> = ids.iter().filter(|id| id.contains("/paw/claw.") || id.contains("/paw/nail.")).collect();
    assert!(!claws.is_empty(), "the paws carry claws or nails");
    for c in claws {
        let (limb, leaf) = c.split_once("/paw/").unwrap();
        assert!(fixed.contains(limb), "{c} is under a limb");
        let n = leaf.strip_prefix("claw.").or_else(|| leaf.strip_prefix("nail.")).unwrap();
        assert!(n == "dew" || n.chars().all(|ch| ch.is_ascii_digit()), "{c}");
    }
    // Fur lobes sit under a part that exists: `<part>/<site>/lobe.<k>`.
    for l in ids.iter().filter(|id| id.rsplit('/').next().unwrap_or("").starts_with("lobe.")) {
        let site = l.rsplit_once('/').unwrap().0;
        assert!(ids.contains(site), "{l} lies under `{site}`, which is a part");
    }
}

// ------------------------------------------------------------------ the storybook dog's form

fn soft_adult() -> (AnatomyGraph, CreatureDesign) {
    let sp = quadruped();
    let shape = families(&sp).into_iter().find(|(f, _)| f == "soft").expect("a soft family").1;
    default_design(&sp, &Spec::adult().shape(&shape))
}

fn graph_node<'a>(g: &'a AnatomyGraph, id: &str) -> &'a thrum_gen_core::AnatomyNode {
    g.nodes.iter().find(|n| n.id == id).unwrap_or_else(|| panic!("no node `{id}`"))
}

#[test]
fn pendant_ears_hang_below_the_jaw_with_real_thickness_from_the_skull() {
    let (g, design) = soft_adult();
    assert_eq!(design.part(&part("head/ear.left")).unwrap().module.as_str(), "ear.floppy");
    let chin = g.landmarks["chin"].position[1];
    let mouth = g.landmarks["mouth_corner.left"].position[1];
    for side in ["left", "right"] {
        let ear = graph_node(&g, &format!("ear.{side}"));
        let loft = ear.parts.iter().find(|p| p.kind == PartKind::Loft).expect("an ear loft");
        assert_eq!(loft.design, "pendant");
        // The tip hangs below the mouth line, the root above the jaw.
        let tip = loft.path.last().unwrap()[1];
        assert!(tip < mouth, "ear.{side}: tip at {tip}, mouth corner at {mouth}");
        assert!(loft.path[0][1] > chin, "ear.{side}: the root hangs from the skull, above the jaw");
        // It hangs: every point after the fold is lower than the one before.
        for w in loft.path[2..].windows(2) {
            assert!(w[1][1] < w[0][1], "ear.{side}: the hang rises at {:?}", w[1]);
        }
        // Real volume: at the widest section the thickness is at least a fifth of the width.
        let widest = loft.sections.iter().copied().fold([0.0f32, 0.0], |a, s| if s[0] > a[0] { s } else { a });
        assert!(widest[1] / widest[0] >= 0.2, "ear.{side}: thickness / width {}", widest[1] / widest[0]);
        // A teardrop: narrow at the root fold, widest well down the leaf.
        assert!(loft.sections[0][0] < 0.6 * widest[0], "ear.{side}: the root fold is not narrow");
    }
    // The root is seated in the skull's attachment band and the attachment holds.
    let findings: Vec<String> = validate_modules(&design, &g)
        .into_iter()
        .chain(validate_relations(&design, &g))
        .filter(|f| f.subject.to_string().contains("ear."))
        .map(|f| format!("{}: {}", f.subject, f.summary))
        .collect();
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn lobed_paws_carry_three_or_more_toes_and_blunt_oval_nails() {
    let (g, design) = soft_adult();
    for limb in ["limb.fore.left", "limb.fore.right", "limb.hind.left", "limb.hind.right"] {
        let toes = design.plan.parts.keys().filter(|p| p.as_str().starts_with(&format!("{limb}/paw/toe."))).count();
        assert!(toes >= 3, "{limb}: {toes} toe lobes");
        let nails = design.plan.parts.keys().filter(|p| p.as_str().starts_with(&format!("{limb}/paw/nail."))).count();
        assert_eq!(nails, toes, "{limb}: a nail at the front of every toe");
        assert!(!design.plan.parts.keys().any(|p| p.as_str().starts_with(&format!("{limb}/paw/claw."))), "{limb}: no spike claws");
    }
    for leg in ["leg.front.left", "leg.hind.right"] {
        let n = graph_node(&g, leg);
        let nails: Vec<_> = n.parts.iter().filter(|p| p.name.starts_with("nail.")).collect();
        assert!(nails.len() >= 3);
        for p in nails {
            assert_eq!(p.kind, PartKind::Claw);
            // Short and blunt: length over width at most 1.6.
            assert!(p.size[1] / p.size[0] <= 1.6, "{leg} {}: {:?}", p.name, p.size);
            assert!(p.center[1] - p.size[2] > -1e-4, "{leg} {}: above the ground", p.name);
        }
        let lobes: Vec<_> = n.parts.iter().filter(|p| p.kind == PartKind::FootCage && p.design == "toe").collect();
        assert!(lobes.len() >= 3, "{leg}: {} toe lobes", lobes.len());
        // Neighbouring toes overlap a little (a groove between them), never a single blob.
        let lateral = |p: &thrum_gen_core::Part| p.center[0];
        let mut xs: Vec<f32> = lobes.iter().map(|p| lateral(p)).collect();
        xs.sort_by(f32::total_cmp);
        let w = lobes[0].size[0];
        for pair in xs.windows(2) {
            let gap = pair[1] - pair[0];
            assert!(gap > 1.2 * w && gap < 2.0 * w, "{leg}: toe spacing {gap} for half width {w}");
        }
    }
}

#[test]
fn a_curled_plume_tail_rises_from_the_rump_with_a_tip_of_lobes() {
    let (g, _) = soft_adult();
    let tail = graph_node(&g, "tail");
    let root = tail.segments.first().unwrap().start;
    let tip = tail.segments.last().unwrap().end;
    // Up from the rump (+Y) and still behind its root (+Z is forward).
    assert!(tip[1] > root[1], "the tip ({tip:?}) is above the root ({root:?})");
    assert!(tip[2] < root[2], "the tip ({tip:?}) is behind the root ({root:?})");
    let first = tail.segments.first().unwrap();
    assert!(first.end[1] > first.start[1], "the tail rises from the rump");
    // The tip is fur lobes, not spikes; no clumps.
    let lobes: Vec<_> = tail.parts.iter().filter(|p| p.name.starts_with("lobe.tip.")).collect();
    assert!(lobes.len() >= 5, "{} tip lobes", lobes.len());
    assert!(!tail.parts.iter().any(|p| p.name.starts_with("clump.")), "no spike clumps on the tail");
    for p in lobes {
        for s in &p.sections {
            assert!(s[1] >= 0.2 * s[0], "{}: a sheet {s:?}", p.name);
        }
    }
}

#[test]
fn the_ruff_is_layered_lobes_never_thinner_than_a_fifth_of_their_width() {
    let (g, design) = soft_adult();
    assert!(design.part(&part("body/neck/ruff")).is_some(), "the ruff is a part");
    let neck = graph_node(&g, "neck");
    let lobes: Vec<_> = neck.parts.iter().filter(|p| p.name.starts_with("lobe.ruff.")).collect();
    assert!(lobes.len() >= 12, "{} ruff lobes", lobes.len());
    assert!(!neck.parts.iter().any(|p| p.name.starts_with("clump.")), "no spike clumps on the chest");
    for p in &lobes {
        assert_eq!(p.design, "lobe");
        for s in &p.sections {
            assert!(s[1] >= 0.2 * s[0], "{}: thickness {} for width {}", p.name, s[1], s[0]);
        }
        // Tapered at both ends: widest inside the lobe, not at its root or tip.
        let widest = p.sections.iter().map(|s| s[0]).fold(0.0f32, f32::max);
        assert!(p.sections[0][0] < widest && p.sections[4][0] < widest, "{}: {:?}", p.name, p.sections);
        // A leaf, not a spike: its widest width is a good part of its length.
        let (a, b) = (p.path[0], p.path[4]);
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
        assert!(2.0 * widest >= 0.4 * len, "{}: width {} for length {len}", p.name, 2.0 * widest);
    }
    // Every lobe and the ruff pass their relation and module checks.
    let findings: Vec<String> = validate_modules(&design, &g)
        .into_iter()
        .chain(validate_relations(&design, &g))
        .filter(|f| f.subject.to_string().contains("lobe.") || f.subject.to_string().contains("ruff"))
        .map(|f| format!("{}: {}", f.subject, f.summary))
        .collect();
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn the_soft_head_is_large_with_large_eyes() {
    let (g, _) = soft_adult();
    let head = graph_node(&g, "head");
    let width = 2.0 * head.segments[0].radii_start[0];
    let eye = graph_node(&g, "eye.left").parts.iter().find(|p| p.kind == PartKind::Eyeball).expect("an eyeball").size[0];
    let ratio = 2.0 * eye / width;
    // The archetype's eye target is 0.48 ± 0.02 of the skull's width in design space (the dog
    // target's opening, docs/head-sculpt.md round 10); the art direction's eye exaggeration
    // applies on top.
    let art = g.art["proportion.eye"];
    assert!((0.45..=0.51).contains(&(ratio / art)), "eye diameter / skull width {ratio} (art {art})");
    // Head over trunk: a big head, inside the family band, but not a head as long as the body.
    let r = g.design.as_ref().unwrap().ratios["head_trunk"];
    assert!((0.22..=0.5).contains(&r), "head / trunk {r}");
    // Head length over the whole body (rump to nose) about 0.4.
    let rump = g.nodes.iter().find(|n| n.kind == StructureKind::Torso).unwrap().segments[0].start[2];
    let nose = g.landmarks["nose"].position[2];
    let back = head.segments[0].start[2];
    let share = (nose - back) / (nose - rump);
    assert!((0.18..=0.45).contains(&share), "head share of the body length {share}");
}

#[test]
fn every_relation_passes_its_validator_on_default_designs() {
    let mut kinds = BTreeSet::new();
    for (sp, spec, name) in individuals() {
        let (graph, design) = default_design(&sp, &spec);
        let findings = validate_relations(&design, &graph);
        assert!(findings.is_empty(), "{name}: {}", findings.iter().map(|f| format!("{}: {}", f.subject, f.summary)).collect::<Vec<_>>().join("\n"));
        let module_findings = validate_modules(&design, &graph);
        assert!(
            module_findings.is_empty(),
            "{name}: {}",
            module_findings.iter().map(|f| format!("{}: {}", f.subject, f.summary)).collect::<Vec<_>>().join("\n")
        );
        kinds.extend(design.plan.relations.iter().map(|r| r.kind.name()));
    }
    for k in [
        "attached_to",
        "emerges_from",
        "continues_from",
        "flows_into",
        "articulates_with",
        "overlaps",
        "encloses",
        "supports",
        "mirrors",
        "tapers_toward",
        "proportional_to",
    ] {
        assert!(kinds.contains(k), "some default design declares a `{k}` relation");
    }
}

#[test]
fn an_ear_root_off_the_skull_is_an_attached_to_finding() {
    let (mut graph, design) = default_design(&quadruped(), &Spec::adult());
    let lift = 2.0 * node(&graph, "head").chain_length();
    let ear = graph.nodes.iter_mut().find(|n| n.id == "ear.left").unwrap();
    for s in &mut ear.segments {
        s.start[1] += lift;
        s.end[1] += lift;
    }
    for b in &mut ear.blobs {
        b.center[1] += lift;
    }
    let findings = validate_relations(&design, &graph);
    let id = RelationId::new("attached_to", &part("head/ear.left"), &part("head/skull")).unwrap();
    let f = findings.iter().find(|f| f.subject == Subject::Relation(id.clone())).unwrap_or_else(|| panic!("no attached_to finding: {findings:?}"));
    assert!(f.summary.contains("head/ear.left"), "{}", f.summary);
    assert!(f.violated.contains(&id.to_string()));
    assert!(f.scope.parts.contains(&part("head/ear.left")));
    assert!(f.evidence.iter().any(|e| e.value.is_some_and(|v| v < 0.0)), "the measured sink is negative: {:?}", f.evidence);
    assert!(f.recommendation.is_some());
    // The untouched ear keeps its attachment; the pair no longer mirrors.
    let right = RelationId::new("attached_to", &part("head/ear.right"), &part("head/skull")).unwrap();
    assert!(!findings.iter().any(|f| f.subject == Subject::Relation(right.clone())));
    let mirror = RelationId::new("mirrors", &part("head/ear.right"), &part("head/ear.left")).unwrap();
    assert!(findings.iter().any(|f| f.subject == Subject::Relation(mirror.clone())));
}

#[test]
fn a_haunch_volume_revision_changes_the_haunch_sections_only() {
    let sp = quadruped();
    let spec = Spec::adult();
    let (before, design) = default_design(&sp, &spec);
    let overrides = revise(&design, vec![RevisionOp::ScaleParam { part: part("limb.hind.left/haunch"), param: "volume".into(), factor: 1.3 }]);
    assert!(overrides.form.get("trunk").is_some_and(|r| r.contains_key("haunch")), "{overrides:?}");
    let (after, design2) = designed(&sp, &spec, &overrides, LevelMask::ALL);
    assert_eq!(design.hash().unwrap(), design2.hash().unwrap(), "the default design does not depend on the overrides");
    // Every node, the head and ears included, is bit for bit the same: the haunch is a form control.
    assert_eq!(before.nodes, after.nodes);
    assert_eq!(before.landmarks, after.landmarks);
    let trunk = |g: &AnatomyGraph| g.form.as_ref().unwrap().chains.iter().find(|c| c.id == "trunk").unwrap().clone();
    let (t0, t1) = (trunk(&before), trunk(&after));
    let at = |c: &thrum_gen_core::FormChain, s: &str| c.sections[c.stations[s] as usize];
    assert!(at(&t1, "haunch").half_width > at(&t0, "haunch").half_width * 1.05, "the haunch widens");
    assert!(at(&t1, "haunch").top > at(&t0, "haunch").top * 1.05, "and deepens");
    // The chest and withers keep their place and extents (their frames are carried along the
    // chain, so only their position and size are compared).
    for s in ["chest", "withers"] {
        let (a, b) = (at(&t0, s), at(&t1, s));
        assert_eq!((a.center, a.half_width, a.top, a.bottom), (b.center, b.half_width, b.top, b.bottom), "the {s} stays");
    }
}

#[test]
fn an_ear_design_swap_changes_the_ears_only() {
    let sp = quadruped();
    let spec = Spec::adult();
    let (before, design) = default_design(&sp, &spec);
    let current = design.part(&part("head/ear.left")).unwrap().module.clone();
    let to = if current.as_str() == "ear.pricked" { "ear.floppy" } else { "ear.pricked" };
    let overrides = revise(&design, vec![RevisionOp::SetModule { part: part("head/ear.left"), module: ModuleId::new(to).unwrap() }]);
    assert_eq!(overrides.modules.keys().cloned().collect::<Vec<_>>(), vec![part("head/ear.left"), part("head/ear.right")]);
    assert!(overrides.structure.is_empty() && overrides.form.is_empty() && overrides.part.is_empty(), "{overrides:?}");
    let (after, _) = designed(&sp, &spec, &overrides, LevelMask::ALL);
    assert_ne!(node(&before, "ear.left"), node(&after, "ear.left"), "the ear changes");
    assert_ne!(node(&before, "ear.right"), node(&after, "ear.right"));
    // Nothing but the ears changes. The one coupling allowed is the thin-feature floor: every
    // section and mass is at least one grid cell thick, and the cell follows the creature's
    // largest extent without its ears, which the swap can move only through what the ears drag
    // with them; radii held at that floor (in either graph) are compared as floored, everything
    // else bit for bit.
    let floor = thrum_gen_anatomy::thickness_floor_radius;
    let (f0, f1) = (floor(&before), floor(&after));
    let (lo, hi) = (f0.min(f1), f0.max(f1));
    let floored = |n: &thrum_gen_core::AnatomyNode| {
        let mut n = n.clone();
        let fix = |r: &mut f32| {
            if *r >= lo * 0.999 && *r <= hi * 1.001 {
                *r = 0.0;
            }
        };
        for b in &mut n.blobs {
            b.radii.iter_mut().for_each(fix);
        }
        for s in &mut n.segments {
            s.radii_start.iter_mut().chain(s.radii_end.iter_mut()).for_each(fix);
        }
        n
    };
    assert!((hi - lo) <= 0.01 * hi, "the floor moves by at most 1 %: {f0} vs {f1}");
    for n in before.nodes.iter().filter(|n| n.kind != StructureKind::Ear && n.kind != StructureKind::Limb) {
        assert_eq!(floored(n), floored(node(&after, &n.id)), "`{}` is unchanged by the ear swap", n.id);
    }
    let loft = |g: &AnatomyGraph| node(g, "ear.left").parts.iter().find(|p| p.kind == PartKind::Loft).map(|p| p.design.clone());
    assert_ne!(loft(&before), loft(&after), "the ear loft takes the new design");
}

#[test]
fn level_masks_realize_only_their_levels() {
    let sp = quadruped();
    let spec = Spec::adult();
    let (all, _) = default_design(&sp, &spec);
    let (primary, _) = designed(&sp, &spec, &DesignOverrides::default(), LevelMask::PRIMARY);
    let (secondary, _) = designed(&sp, &spec, &DesignOverrides::default(), LevelMask::PRIMARY_SECONDARY);
    let parts =
        |g: &AnatomyGraph, k: PartKind| g.nodes.iter().flat_map(|n| n.parts.iter().filter(move |p| p.kind == k).map(move |p| (n.kind, p.name.clone()))).count();
    for k in [PartKind::Claw, PartKind::Clump, PartKind::FootCage, PartKind::Eyeball, PartKind::EyelidUpper, PartKind::EyelidLower] {
        assert_eq!(parts(&primary, k), 0, "primary realizes no {k:?}");
    }
    let lofts: Vec<StructureKind> = primary.nodes.iter().filter(|n| n.parts.iter().any(|p| p.kind == PartKind::Loft)).map(|n| n.kind).collect();
    assert!(lofts.iter().all(|k| *k == StructureKind::Tail), "only the tail's primary volume is a loft: {lofts:?}");
    let head = node(&primary, "head");
    let names: BTreeSet<&str> = head.blobs.iter().map(|b| b.name.as_str()).collect();
    assert!(names.iter().all(|n| ["cranium", "frontal", "occiput", "nasal"].contains(n)), "the primary head is skull and muzzle masses: {names:?}");
    assert!(names.contains("cranium"));
    // Secondary forms come back with primary+secondary; tertiary details do not.
    assert!(parts(&secondary, PartKind::Loft) > parts(&primary, PartKind::Loft), "ear lofts are secondary");
    assert!(parts(&secondary, PartKind::FootCage) > 0, "foot cages are secondary");
    assert_eq!(parts(&secondary, PartKind::Claw) + parts(&secondary, PartKind::Clump), 0);
    assert!(parts(&all, PartKind::Claw) > 0);
    // The primary trunk has no keel, tuck or plane breaks; the full one has.
    let trunk = |g: &AnatomyGraph| g.form.as_ref().unwrap().chains.iter().find(|c| c.id == "trunk").unwrap().clone();
    assert!(trunk(&primary).sections.iter().all(|s| s.plane == 0.0 && s.round_top == s.round_bottom), "plain primary sections");
    assert!(trunk(&all).sections.iter().any(|s| s.plane > 0.0 && s.round_bottom < s.round_top), "the full trunk keels and breaks");
    // No muscle bellies, narrowings or joint bulges on primary limbs.
    let limb_sections = |g: &AnatomyGraph| g.form.as_ref().unwrap().chains.iter().filter(|c| c.id.starts_with("leg.")).map(|c| c.sections.len()).sum::<usize>();
    // Primary limbs carry no secondary modulation: no section is wider than both its neighbours by a
    // joint bulge, so the widths along a primary limb have at most one interior maximum.
    let _ = limb_sections;
    for c in primary.form.as_ref().unwrap().chains.iter().filter(|c| c.id.starts_with("leg.")) {
        let w: Vec<f32> = c.sections.iter().map(|s| s.half_width).collect();
        let peaks = (1..w.len() - 1).filter(|&i| w[i] > w[i - 1] * 1.02 && w[i] > w[i + 1] * 1.02).count();
        assert!(peaks <= 1, "{}: {peaks} bulges on a primary limb", c.id);
    }
    // The skeleton is primary: every bone stays.
    for n in &all.nodes {
        assert_eq!(node(&primary, &n.id).segments, n.segments, "{}", n.id);
    }
}

#[test]
fn the_designed_compile_is_deterministic() {
    let sp = quadruped();
    let spec = Spec::adult().growth(0.6);
    let (_, design) = default_design(&sp, &spec);
    let overrides = revise(
        &design,
        vec![
            RevisionOp::ScaleParam { part: part("tail"), param: "length".into(), factor: 1.2 },
            RevisionOp::SetParam { part: part("head/ear.left/root"), param: "sink".into(), value: 0.3 },
        ],
    );
    let (a, da) = designed(&sp, &spec, &overrides, LevelMask::ALL);
    let (b, db) = designed(&sp, &spec, &overrides, LevelMask::ALL);
    assert_eq!(content_hash(&a).unwrap(), content_hash(&b).unwrap());
    assert_eq!(da.hash().unwrap(), db.hash().unwrap());
    let (plain, _) = default_design(&sp, &spec);
    assert!(node(&a, "tail").chain_length() > 1.05 * node(&plain, "tail").chain_length(), "the tail revision lengthens the tail");
}

#[test]
fn relation_and_param_revisions_have_their_construction() {
    let sp = quadruped();
    let spec = Spec::adult();
    let (before, design) = default_design(&sp, &spec);
    let attach = design
        .plan
        .relations
        .iter()
        .find(|r| r.a == part("head/ear.left") && matches!(r.kind, RelationKind::AttachedTo { .. }))
        .expect("the ear is attached to the skull")
        .clone();
    let RelationKind::AttachedTo { depth, .. } = attach.kind else { unreachable!() };
    let deeper = if depth > 0.5 { depth - 0.3 } else { depth + 0.3 };
    let overrides = revise(&design, vec![RevisionOp::SetRelation { relation: attach.id.clone(), field: "depth".into(), value: deeper }]);
    let (after, _) = designed(&sp, &spec, &overrides, LevelMask::ALL);
    let root = |g: &AnatomyGraph| node(g, "ear.left").segments[0].start;
    assert_ne!(root(&before), root(&after), "a revised attachment depth moves the ear root");
    assert_eq!(node(&before, "head"), node(&after, "head"), "the skull stays");
    // The ear's thickness (over its width) thickens the leather: the ear's bones and its loft get
    // thicker, never wider or longer.
    let overrides = revise(&design, vec![RevisionOp::ScaleParam { part: part("head/ear.left"), param: "thickness".into(), factor: 1.5 }]);
    let (thick, _) = designed(&sp, &spec, &overrides, LevelMask::ALL);
    let loft = |g: &AnatomyGraph| node(g, "ear.left").parts.iter().find(|p| p.kind == PartKind::Loft).unwrap().sections.clone();
    assert!(loft(&thick).iter().zip(loft(&before)).all(|(a, b)| a[1] > b[1] && a[0] == b[0]), "thicker, not wider");
    for (a, b) in node(&before, "ear.left").segments.iter().zip(&node(&thick, "ear.left").segments) {
        assert_eq!((a.start, a.end, a.radii_start[0], a.radii_end[0]), (b.start, b.end, b.radii_start[0], b.radii_end[0]));
        assert!(b.radii_start[1] > a.radii_start[1], "the ear's bones are thicker");
    }
}
