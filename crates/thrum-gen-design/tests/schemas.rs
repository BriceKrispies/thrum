//! The design, profile, revision and observation schemas under `assets/gen/schemas/` must accept what the
//! Rust types really write, and reject the malformed copies checked below.

use jsonschema::{Registry, Validator};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_core::JointKind;
use thrum_gen_design::{
    apply_transaction, derive, ArchetypeInput, ArtProfile, Author, AuthorKind, Axis, Band, Binding, Category, Continuity, CreatureDesign, DeformationDesign,
    DeriveInput, DesignContext, DesignRevision, DevelopmentInput, Evidence, FormLevel, IdentityInput, Impression, JointRange, LoadedProfile, MarkingElement,
    MeshCorrection, MirrorPlane, ModuleContext, ModuleDeclaration, ModuleId, ModuleRegistry, ModuleSchema, Observation, ParamDeclaration, ParamSpec,
    PartDeclaration, PartId, ProfileSet, ProposedRevision, RegionClass, Relation, RelationKind, RevisionId, RevisionLog, RevisionOp, Scope, ShapeAspect,
    Source, SurfaceDesign, Unit, OBSERVATION_SCHEMA,
};

const DESIGN_TEXT: &str = include_str!("../../../assets/gen/schemas/design.schema.json");
const PROFILE_TEXT: &str = include_str!("../../../assets/gen/schemas/artprofile.schema.json");
const REVISION_TEXT: &str = include_str!("../../../assets/gen/schemas/revision.schema.json");
const OBSERVATION_TEXT: &str = include_str!("../../../assets/gen/schemas/observation.schema.json");
const STORYBOOK: &str = include_str!("../../../assets/gen/profiles/storybook.json");

const DESIGN_ID: &str = "https://ontogen.dev/schemas/design/1";
const PROFILE_ID: &str = "https://ontogen.dev/schemas/artprofile/1";
const REVISION_ID: &str = "https://ontogen.dev/schemas/revision/1";
const OBSERVATION_ID: &str = "https://ontogen.dev/schemas/observation/1";

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("file is valid JSON")
}

fn registry() -> Registry<'static> {
    Registry::new()
        .add(DESIGN_ID, parse(DESIGN_TEXT))
        .expect("design $id is a valid URI")
        .add(PROFILE_ID, parse(PROFILE_TEXT))
        .expect("artprofile $id is a valid URI")
        .add(REVISION_ID, parse(REVISION_TEXT))
        .expect("revision $id is a valid URI")
        .add(OBSERVATION_ID, parse(OBSERVATION_TEXT))
        .expect("observation $id is a valid URI")
        .prepare()
        .expect("schema resources prepare")
}

fn validator(registry: &Registry<'_>, text: &str) -> Validator {
    jsonschema::options().with_registry(registry).build(&parse(text)).expect("schema compiles to a validator")
}

fn assert_valid(v: &Validator, instance: &Value, what: &str) {
    let found: Vec<String> = v.iter_errors(instance).map(|e| format!("{e} (at {})", e.instance_path())).collect();
    assert!(found.is_empty(), "{what} must validate, but got:\n  {}", found.join("\n  "));
}

fn assert_invalid(v: &Validator, instance: &Value, what: &str) {
    assert!(!v.is_valid(instance), "{what} must be rejected");
}

fn part(s: &str) -> PartId {
    PartId::new(s).unwrap()
}

fn storybook() -> LoadedProfile {
    ArtProfile::from_json(STORYBOOK).expect("storybook profile loads")
}

fn spec(name: &str, unit: Unit, range: (f32, f32), default: f32, binding: Binding) -> ParamSpec {
    ParamSpec { name: name.into(), unit, range: Band(range.0, range.1), default, binding }
}

fn modules() -> ModuleRegistry {
    let mut r = ModuleRegistry::new();
    let m = |id: &str, class: RegionClass, params: Vec<ParamSpec>| ModuleSchema {
        id: ModuleId::new(id).unwrap(),
        context: ModuleContext { classes: vec![class], structures: Vec::new() },
        params,
        parts: Vec::new(),
    };
    for schema in [
        m(
            "quadruped_trunk",
            RegionClass::Trunk,
            vec![
                spec(
                    "round_top",
                    Unit::Exponent,
                    (1.5, 4.0),
                    2.2,
                    Binding::Form { chain: "trunk".into(), region: "chest".into(), control: "round_top".into() },
                ),
                spec("depth", Unit::Ratio, (0.6, 1.6), 1.0, Binding::Structure { structure: "torso".into(), param: "depth".into() }),
            ],
        ),
        m("skull", RegionClass::Head, vec![spec("size", Unit::Ratio, (0.6, 1.6), 1.0, Binding::Structure { structure: "head".into(), param: "size".into() })]),
        m(
            "eye_socket",
            RegionClass::Face,
            vec![spec("size", Unit::Ratio, (0.5, 1.8), 1.0, Binding::Part { node: "{node}".into(), part: "eye".into(), field: "size".into() })],
        ),
        m(
            "tail",
            RegionClass::Appendage,
            vec![
                spec("length", Unit::Ratio, (0.3, 2.0), 1.0, Binding::Structure { structure: "tail".into(), param: "length".into() }),
                spec("lift", Unit::Fraction, (0.0, 1.0), 0.4, Binding::Motion { key: "tail.lift".into() }),
                spec("tint", Unit::Fraction, (0.0, 1.0), 0.5, Binding::Surface { key: "tail.tint".into() }),
            ],
        ),
    ] {
        r.register(schema).unwrap();
    }
    r
}

fn declared(value: f32, range: (f32, f32), unit: Unit, source: Source, binding: Binding) -> ParamDeclaration {
    ParamDeclaration { value, range: Band(range.0, range.1), unit, source, binding }
}

fn input() -> DeriveInput {
    let trunk = PartDeclaration {
        id: part("body/trunk"),
        level: FormLevel::Primary,
        class: RegionClass::Trunk,
        anatomy: vec!["torso".into()],
        params: BTreeMap::from([
            (
                "round_top".to_string(),
                declared(
                    2.6,
                    (1.5, 4.0),
                    Unit::Exponent,
                    Source::Archetype,
                    Binding::Form { chain: "trunk".into(), region: "chest".into(), control: "round_top".into() },
                ),
            ),
            (
                "depth".to_string(),
                declared(1.1, (0.6, 1.6), Unit::Ratio, Source::Inherited, Binding::Structure { structure: "torso".into(), param: "depth".into() }),
            ),
        ]),
        protected: false,
    };
    let head = PartDeclaration {
        id: part("head"),
        level: FormLevel::Primary,
        class: RegionClass::Head,
        anatomy: vec!["head".into()],
        params: BTreeMap::from([(
            "size".to_string(),
            declared(1.0, (0.6, 1.6), Unit::Ratio, Source::Development, Binding::Structure { structure: "head".into(), param: "size".into() }),
        )]),
        protected: true,
    };
    let eye = |side: &str| PartDeclaration {
        id: part(&format!("head/eye.{side}")),
        level: FormLevel::Tertiary,
        class: RegionClass::Face,
        anatomy: vec![format!("eye.{side}")],
        params: BTreeMap::from([(
            "size".to_string(),
            declared(1.0, (0.5, 1.8), Unit::Ratio, Source::Species, Binding::Part { node: format!("eye.{side}"), part: "eye".into(), field: "size".into() }),
        )]),
        protected: true,
    };
    let tail = PartDeclaration {
        id: part("tail"),
        level: FormLevel::Primary,
        class: RegionClass::Appendage,
        anatomy: vec!["tail".into()],
        params: BTreeMap::from([
            (
                "length".to_string(),
                declared(
                    0.9,
                    (0.3, 2.0),
                    Unit::Ratio,
                    Source::Acquired("ev-0002".into()),
                    Binding::Structure { structure: "tail".into(), param: "length".into() },
                ),
            ),
            ("lift".to_string(), declared(0.4, (0.0, 1.0), Unit::Fraction, Source::Species, Binding::Motion { key: "tail.lift".into() })),
            ("tint".to_string(), declared(0.5, (0.0, 1.0), Unit::Fraction, Source::Profile, Binding::Surface { key: "tail.tint".into() })),
        ]),
        protected: false,
    };
    let r = |kind: RelationKind, a: &str, b: &str| Relation::new(kind, part(a), part(b));
    // Every relation kind appears once, so the schema sees all of them.
    let relations = vec![
        r(RelationKind::ContinuesFrom, "head", "body/trunk"),
        r(RelationKind::AttachedTo { region: "orbit".into(), depth: 0.3 }, "head/eye.left", "head"),
        r(RelationKind::EmergesFrom { region: "orbit".into() }, "head/eye.right", "head"),
        r(RelationKind::ContinuesFrom, "tail", "body/trunk"),
        r(RelationKind::ArticulatesWith { joint: "neck".into() }, "head", "body/trunk"),
        r(RelationKind::FlowsInto { continuity: Continuity::G1 }, "body/trunk", "tail"),
        r(RelationKind::Overlaps { amount: 0.1 }, "tail", "body/trunk"),
        r(RelationKind::Encloses, "head", "head/eye.left"),
        r(RelationKind::Supports, "body/trunk", "head"),
        r(RelationKind::DeformsWith { weight: 0.5 }, "tail", "body/trunk"),
        r(RelationKind::Mirrors { plane: MirrorPlane::Sagittal }, "head/eye.right", "head/eye.left"),
        r(RelationKind::TapersToward { ratio: 0.4 }, "tail", "body/trunk"),
        r(RelationKind::AlignsWith { axis: Axis::Long }, "tail", "body/trunk"),
        r(RelationKind::ProportionalTo { quantity: "mass".into(), ratio: 0.05, band: 0.02 }, "head", "body/trunk"),
    ];
    let decl =
        |module: &str, parts: Vec<PartDeclaration>, relations: Vec<Relation>| ModuleDeclaration { module: ModuleId::new(module).unwrap(), parts, relations };
    DeriveInput {
        identity: IdentityInput {
            species: "quadruped.lurra".into(),
            species_revision: 3,
            creature_id: "cr-0123456789abcdef".into(),
            seed: 7,
            lineage: vec!["soft".into()],
            inherited: BTreeMap::from([("shape.round".to_string(), 0.7)]),
            acquired: vec![thrum_gen_design::AcquiredTrait { event: "ev-0002".into(), kind: "injury".into(), target: "tail".into(), value: 0.1, tick: 120 }],
        },
        personality: BTreeMap::from([("curiosity".to_string(), 0.5)]),
        archetype: ArchetypeInput {
            id: "soft".into(),
            targets: BTreeMap::from([("heads_tall".to_string(), 2.3)]),
            forms: BTreeMap::new(),
            gesture: [[0.0, 0.0], [0.9, 0.0], [1.0, 0.8], [1.5, 0.7]],
            motif: "ears".into(),
            designs: BTreeMap::new(),
            palettes: vec!["sand".into()],
        },
        development: DevelopmentInput { tick: 200, stage: "juvenile".into(), growth: 0.5, maturation: 0.4, elder: 0.0, adaptations: BTreeMap::new() },
        declarations: vec![
            decl("quadruped_trunk", vec![trunk], Vec::new()),
            decl("skull", vec![head], Vec::new()),
            decl("eye_socket", vec![eye("left"), eye("right")], Vec::new()),
            decl("tail", vec![tail], relations),
        ],
        surface: SurfaceDesign {
            palette: "sand".into(),
            regions: BTreeMap::from([(
                part("head"),
                thrum_gen_design::MaterialRegion { tissue: thrum_gen_core::Tissue::Soft, zone: "face".into(), roughness: 0.7 },
            )]),
            markings: vec![MarkingElement { id: "mask".into(), kind: "mask".into(), anchor: part("head"), strength: 0.5, color: "#332211".into() }],
            values: BTreeMap::from([("roughness.coat".to_string(), json!(0.75))]),
            aging: vec![thrum_gen_design::AgeChange { stage: "elder".into(), key: "roughness.coat".into(), value: json!(0.85) }],
        },
        behavior: DeformationDesign {
            joints: BTreeMap::from([(part("head"), JointRange { kind: JointKind::Ball, min_deg: [-30.0, -40.0, -10.0], max_deg: [30.0, 40.0, 10.0] })]),
            soft_tissue: BTreeMap::from([(part("body/trunk"), 0.3)]),
            facial: BTreeMap::from([("blink".to_string(), 1.0)]),
            springs: BTreeMap::from([(part("tail"), thrum_gen_design::Spring { stiffness: 30.0, damping: 4.0 })]),
        },
        profile: storybook(),
    }
}

fn sample_design() -> CreatureDesign {
    derive(&input()).expect("declarations are consistent")
}

#[test]
fn every_schema_file_is_valid_json_and_compiles() {
    let reg = registry();
    for (name, text) in [("design", DESIGN_TEXT), ("artprofile", PROFILE_TEXT), ("revision", REVISION_TEXT), ("observation", OBSERVATION_TEXT)] {
        let schema = parse(text);
        assert_eq!(schema["$schema"], "https://json-schema.org/draft/2020-12/schema", "{name}: must declare draft 2020-12");
        jsonschema::options().with_registry(&reg).build(&schema).unwrap_or_else(|e| panic!("{name} schema does not compile: {e}"));
    }
}

#[test]
fn storybook_profile_validates_and_malformed_copies_are_rejected() {
    let reg = registry();
    let v = validator(&reg, PROFILE_TEXT);
    let profile = parse(STORYBOOK);
    assert_valid(&v, &profile, "assets/gen/profiles/storybook.json");
    assert_valid(&v, &serde_json::to_value(storybook().profile()).unwrap(), "the storybook profile as Rust writes it");

    let mut wrong_schema = profile.clone();
    wrong_schema["schema"] = json!("ontogen.artprofile/2");
    assert_invalid(&v, &wrong_schema, "profile with schema ontogen.artprofile/2");

    let mut bad_op = profile.clone();
    bad_op["intent_rules"][0]["effects"][0]["op"] = json!("pow");
    assert_invalid(&v, &bad_op, "intent effect with op pow");

    let mut bad_class = profile.clone();
    bad_class["detail"]["budgets"]["wing"] = json!(0.5);
    assert_invalid(&v, &bad_class, "detail budget for an unknown region class");

    let mut unknown_input = profile.clone();
    unknown_input["impressions"]["juvenile"]["terms"]["mood"] = json!(1.0);
    assert_invalid(&v, &unknown_input, "impression mapping over an unknown input");

    let mut unknown_field = profile.clone();
    unknown_field["palette"] = json!({});
    assert_invalid(&v, &unknown_field, "profile with an unknown top-level field");
}

#[test]
fn derived_design_validates_and_malformed_copies_are_rejected() {
    let reg = registry();
    let v = validator(&reg, DESIGN_TEXT);
    let design = sample_design();
    design.validate(&modules()).expect("the sample design satisfies its invariants");
    let value = serde_json::to_value(&design).expect("design serializes");
    assert_valid(&v, &value, "a CreatureDesign derived in Rust");
    let kinds: std::collections::BTreeSet<&str> = value["plan"]["relations"].as_array().unwrap().iter().map(|r| r["kind"]["type"].as_str().unwrap()).collect();
    assert_eq!(kinds.len(), 13, "the sample covers every relation kind");

    let mut wrong_schema = value.clone();
    wrong_schema["schema"] = json!("ontogen.design/2");
    assert_invalid(&v, &wrong_schema, "design with schema ontogen.design/2");

    let mut bad_part_key = value.clone();
    let parts = bad_part_key["plan"]["parts"].as_object_mut().unwrap();
    let head = parts.remove("head").unwrap();
    parts.insert("Head".into(), head);
    assert_invalid(&v, &bad_part_key, "design with an upper-case part id");

    let mut bad_kind = value.clone();
    bad_kind["plan"]["relations"][0]["kind"]["type"] = json!("glued_to");
    assert_invalid(&v, &bad_kind, "relation of an unknown kind");

    let mut bad_source = value.clone();
    bad_source["plan"]["parts"]["tail"]["params"]["length"]["source"] = json!("vibes");
    assert_invalid(&v, &bad_source, "parameter with an unknown source");

    let mut bad_aspect = value.clone();
    bad_aspect["plan"]["parts"]["head"]["shape"]["wobble"] = json!({"value": 1.0, "band": [0.0, 2.0], "source": "profile"});
    assert_invalid(&v, &bad_aspect, "shape target with an unknown aspect");

    let mut unknown_field = value.clone();
    unknown_field["plan"]["parts"]["head"]["colour"] = json!("red");
    assert_invalid(&v, &unknown_field, "part with an unknown field");
    assert!(serde_json::from_value::<CreatureDesign>(unknown_field).is_err(), "Rust rejects unknown fields too");
}

fn revision_ops(revision: &RevisionId) -> Vec<RevisionOp> {
    vec![
        RevisionOp::SetParam { part: part("tail"), param: "length".into(), value: 1.2 },
        RevisionOp::ScaleParam { part: part("tail"), param: "lift".into(), factor: 1.1 },
        RevisionOp::SetModule { part: part("tail"), module: ModuleId::new("tail").unwrap() },
        RevisionOp::SetIntent { impression: Impression::new("playful").unwrap(), weight: 0.5 },
        RevisionOp::SetShape { part: part("head"), target: ShapeAspect::Mass, value: 1.1 },
        RevisionOp::SetRelation {
            relation: Relation::new(RelationKind::Overlaps { amount: 0.0 }, part("tail"), part("body/trunk")).id,
            field: "amount".into(),
            value: 0.2,
        },
        RevisionOp::SetSurface { key: "palette".into(), value: json!("cocoa") },
        RevisionOp::SetProfile { profile: "storybook".into() },
        RevisionOp::MeshCorrection { part: part("tail"), correction: MeshCorrection { region: "root".into(), offset: 0.002, smooth: 0.5 } },
        RevisionOp::Sculpt { edit: thrum_gen_core::sculpt::SculptEdit::Set { name: "cheek.mass".into(), param: "amount".into(), value: 0.03 } },
        RevisionOp::Rollback { to: revision.clone() },
    ]
}

#[test]
fn revision_logs_validate_and_malformed_copies_are_rejected() {
    let reg = registry();
    let v = validator(&reg, REVISION_TEXT);
    let author = Author { kind: AuthorKind::Agent, name: "critic".into() };
    // A log built by the transaction, then a hand-made log covering every op.
    let (m, mut profiles) = (modules(), ProfileSet::new());
    profiles.insert(storybook());
    let base = sample_design();
    let proposal = ProposedRevision {
        ops: vec![RevisionOp::SetParam { part: part("tail"), param: "length".into(), value: 1.2 }],
        reason: "longer tail".into(),
        author: author.clone(),
        resolves: Vec::new(),
        allow_identity_change: Vec::new(),
    };
    let (log, revised) =
        apply_transaction(&base, &RevisionLog::default(), proposal, DesignContext { modules: &m, profiles: &profiles }).expect("the revision commits");
    assert_valid(&v, &serde_json::to_value(&log).unwrap(), "a log written by apply_transaction");
    assert_valid(&validator(&reg, DESIGN_TEXT), &serde_json::to_value(&revised).unwrap(), "a revised design with revision sources");

    let first = log.head.clone().unwrap();
    let mut all = log.clone();
    for (i, op) in revision_ops(&first).into_iter().enumerate() {
        let seq = all.revisions.len() as u32;
        let parent = all.head.clone();
        let reason = format!("op {i}");
        let id = DesignRevision::compute_id(&parent, seq, std::slice::from_ref(&op), &reason).unwrap();
        all.revisions.push(DesignRevision {
            id: id.clone(),
            parent,
            seq,
            ops: vec![op],
            reason,
            author: author.clone(),
            resolves: Vec::new(),
            allow_identity_change: vec!["head".into()],
        });
        all.head = Some(id);
    }
    let value = serde_json::to_value(&all).unwrap();
    assert_valid(&v, &value, "a log covering every revision op");

    let mut bad_op = value.clone();
    bad_op["revisions"][1]["ops"][0]["op"] = json!("teleport");
    assert_invalid(&v, &bad_op, "revision with op teleport");

    let mut bad_id = value.clone();
    bad_id["revisions"][0]["id"] = json!("rev-XYZ");
    assert_invalid(&v, &bad_id, "revision with a malformed id");

    let mut empty = value.clone();
    empty["revisions"][0]["ops"] = json!([]);
    assert_invalid(&v, &empty, "revision without ops");

    let mut missing_field = value.clone();
    missing_field["revisions"][1]["ops"][0].as_object_mut().unwrap().remove("value");
    assert_invalid(&v, &missing_field, "set_param without a value");
}

#[test]
fn observations_validate_and_malformed_copies_are_rejected() {
    let reg = registry();
    let v = validator(&reg, OBSERVATION_TEXT);
    let observation = Observation {
        schema: OBSERVATION_SCHEMA.into(),
        observer: "reviewer.a".into(),
        subject: thrum_gen_design::Subject::Part(part("tail")),
        category: Category::Silhouette,
        severity: thrum_gen_core::Severity::Warning,
        confidence: 0.6,
        summary: "the tail merges with the haunch in side view".into(),
        evidence: vec![Evidence::measured("hole_area", 0.01, Band(0.03, 1.0)), Evidence::note("left view")],
        views: vec!["left".into()],
        violated: vec!["silhouette.tail_arc".into()],
        recommendation: Some(vec![RevisionOp::SetParam { part: part("tail"), param: "lift".into(), value: 0.6 }]),
        scope: Scope { parts: vec![part("tail")], vertices: Some(400) },
    };
    let value = serde_json::to_value(&observation).unwrap();
    assert_valid(&v, &value, "an observation written by Rust");
    let relation = json!({"schema": OBSERVATION_SCHEMA, "observer": "r", "subject": {"relation": "continues_from:tail->body/trunk"}, "category": "form", "severity": "info", "confidence": 1.0, "summary": "s"});
    assert_valid(&v, &relation, "a minimal observation about a relation");
    assert_valid(
        &v,
        &json!({"schema": OBSERVATION_SCHEMA, "observer": "r", "subject": "design", "category": "art_direction", "severity": "error", "confidence": 0.0, "summary": "s"}),
        "an observation about the design",
    );

    for (field, bad, what) in [
        ("confidence", json!(1.5), "confidence above 1"),
        ("category", json!("vibes"), "an unknown category"),
        ("subject", json!({"part": "Tail"}), "a malformed part id"),
        ("schema", json!("ontogen.observation/2"), "schema ontogen.observation/2"),
        ("mood", json!("grumpy"), "an unknown field"),
    ] {
        let mut copy = value.clone();
        copy[field] = bad;
        assert_invalid(&v, &copy, &format!("observation with {what}"));
    }
}
