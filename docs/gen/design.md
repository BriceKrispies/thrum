# Creature design: IR, profiles, revisions and critique

`crates/thrum-gen-design` holds the Creature Design IR (`ontogen.design/1`, `DESIGN_SCHEMA`), the art-direction profiles (`ontogen.artprofile/1`), the recorded revisions that edit a design, the resolution of a design into construction overrides, and the critique types. Its crate doc gives the pipeline:

```text
anatomy compile -> derive (default design) -> revise (recorded revisions)
                -> resolve (overrides by binding) -> anatomy re-compile -> realize
                -> grammar::measure_shape / check_profile + critique
```

Everything in the crate is deterministic: ordered maps, no clocks, no randomness. The design is a pure function of the species, the archetype, the art profile, the phenotype and the development state, plus the recorded revisions. The design itself is never mutated in place.

## Modules

| Module | Contents |
|---|---|
| `id` | Part paths (`PartId`), relation ids (`RelationId`), revision ids, issue ids, impressions (`Impression`), module ids (`ModuleId`) and part patterns (`PartPattern`). |
| `ir` | The design types and their enums. |
| `validate` | `CreatureDesign::validate` and `ValidationError`. |
| `module` | Construction-module schemas (`ModuleRegistry`) that parameters are checked against. |
| `profile` | Art-direction profiles, `ArtProfile`, `LoadedProfile`, `ProfileSet`. |
| `grammar` | Shape-target resolution, `measure_shape`, `check_profile`, `RealizedForm`. |
| `derive` | The default design from plain-data inputs: `derive`, `impressions`. |
| `revise` | Revisions: `RevisionOp`, `DesignRevision`, `RevisionLog`, `apply`, `apply_transaction`, `diff`. |
| `resolve` | `resolve_overrides`, `DesignOverrides`, `LevelMask`. |
| `critique` | `Finding`, `Observation`, `CritiqueReport`, `Evidence`, `Category`. |
| `head_form` | Head designs. The registry `HEAD_DESIGNS` holds one design, the face cage `FACE_CAGE` (`face.round.v2`). |
| `face` | The face vocabulary, `ontogen.face/1`. See `anatomy.md`. |
| `junction` | Junction specifications for the head form. |
| `ear_outline` | The ear outline shape rule. |
| `identity` | The identity signature: measurement, drift and the allowed-change list. |
| `fixture` | Test-only storybook fixture (`cfg(test)`). |

## The design

`CreatureDesign` (`ir.rs`) has these fields:

| Field | Type | Meaning |
|---|---|---|
| `schema` | string | Must equal `ontogen.design/1`. |
| `identity` | `Identity` | Lineage, development and the measured invariants. |
| `intent` | `Intent` | What the design is meant to read as. |
| `plan` | `BodyPlanGraph` | The parts and the relations between them. |
| `surface` | `SurfaceDesign` | Material regions, markings and ageing. |
| `behavior` | `DeformationDesign` | Joint ranges, soft tissue, facial values and springs. |
| `profile` | `ProfileRef` | The art-direction profile the shape targets were resolved under. |
| `sculpt` | `Vec<SculptEdit>` | Edits to the head's sculpt stack, in order. Only present when set. |
| `junctions` | map | Edits to head-form junctions, keyed by junction id. Only present when set. |

`Identity` holds `species`, `species_revision`, `archetype`, `lineage`, `creature_id`, `seed`, `tick`, `stage`, `growth`, `inherited` (trait values), `acquired` (`AcquiredTrait`, from events) and `signature` (`IdentitySignature`).

`Intent` holds `impressions` (a map from `Impression` to a weight), `shape_language` (`ShapeLanguage`), `focal` (a list of `Focal { part, weight }`), `silhouette` (`SilhouetteIntent`) and `detail` (a map from `RegionClass` to a density budget). `ShapeLanguage` has `roundness`, `angularity`, `taper`, `heft`, `flow`, a `gesture` of four control points and a `proportions` map. `SilhouetteIntent` holds `must_read` (parts that must read in silhouette), `negative_spaces`, and `max_lobes`.

### Parts and parameters

`BodyPlanGraph` holds `parts: BTreeMap<PartId, Part>` and `relations: Vec<Relation>`.

`Part` holds:

* `id: PartId`: a path of lowercase segments separated by `/`, with `.left` and `.right` on paired parts. Examples in the module docs are `head/eye.left` and `limb.fore.left/paw/toe.2`. Ids come from the structure ids of the species, so they stay stable across regeneration and revision.
* `level: FormLevel`: `primary`, `secondary` or `tertiary`.
* `class: RegionClass`: `trunk`, `neck`, `head`, `face`, `limb`, `extremity`, `appendage` or `ornament`.
* `module: ModuleId`: the construction module that realises the part.
* `anatomy: Vec<String>`: the anatomy node ids the part covers.
* `params: ParamSet`: a map from parameter name to `Param`.
* `shape: ShapeTargets`: a map from `ShapeAspect` to `ShapeTarget`.
* `protected: bool`: whether the part is part of the identity signature.
* `corrections: Vec<MeshCorrection>`: per-part mesh corrections, each with a `region`, an `offset` and a `smooth`.

`Param` holds `value`, `range` (a `Band`, a closed interval written as a two-element array), `unit`, `source`, `binding`, `base` and `base_source`. The `base` value is what the module declared before the profile and intent layers. Shape resolution always restarts from the base, so a revision that changes an impression re-resolves without compounding earlier effects. A value set by a revision keeps `Source::Revision`.

`Unit` is one of `ratio`, `fraction`, `metres`, `degrees`, `exponent` or `count`.

`Source` records where a value came from: `species`, `archetype`, `intent` (with an impression), `profile`, `development`, `inherited`, `acquired` (with the event), or `revision` (with the revision id).

`Binding` says where a parameter is written when the design is resolved:

| Variant | Fields | Written to |
|---|---|---|
| `structure` | `structure`, `param` | An anatomy structure parameter (proportion solve). |
| `form` | `chain`, `region`, `control` | A body-form profile control. |
| `part` | `node`, `part`, `field` | A construction part, such as a loft or a foot cage. |
| `surface` | `key` | A material or marking value. |
| `motion` | `key` | An animation parameter, spring or morph gain. |

`ShapeAspect` is one of `exponent`, `plane`, `taper`, `mass` or `detail`. `ShapeTarget` holds a `value`, a `band` and a `source`.

### Relations

`Relation { id, kind, a, b }` links two parts. Ends read as "`a` <kind> `b`". For the structural kinds `a` is the child and `b` the parent. For `Mirrors`, `a` is generated as the mirror of `b`.

`RelationKind` has thirteen variants: `AttachedTo`, `EmergesFrom`, `ArticulatesWith`, `FlowsInto`, `Overlaps`, `Encloses`, `Supports`, `DeformsWith`, `Mirrors`, `TapersToward`, `AlignsWith`, `ContinuesFrom` and `ProportionalTo`. Some carry data, such as `AttachedTo { region, depth }`.

`CreatureDesign::structural_parent` returns the parent of a part through its structural relation, and `mirror_of` returns the counterpart through a `Mirrors` relation.

### Invariants

`CreatureDesign::validate(&ModuleRegistry)` (in `validate.rs`) returns `ValidationError`s. It checks that every relation's ends exist, that every part's module exists, that every parameter satisfies its module schema (names, units and ranges), that every non-root part has exactly one structural parent, that `Mirrors` pairs have identical schemas, and that the structural graph is a tree.

## Surface and deformation

`SurfaceDesign` holds `palette`, `regions` (a map from `PartId` to `MaterialRegion`), `markings` (`MarkingElement` values anchored to parts), `values` (free-form keyed values, such as `paint.*` and `face.*`) and `aging` (`AgeChange` values). `MaterialRegion` holds `tissue`, `zone` and `roughness`. `MarkingElement` holds `id`, `kind`, `anchor` (a part), `strength`, `color` and `stage`. The material pipeline that reads these is in `materials.md`.

`DeformationDesign` holds `joints` (a map from `PartId` to `JointRange`, which has `kind`, `min_deg` and `max_deg`), `soft_tissue` (a coefficient per part), `facial` (morph names and gains) and `springs` (a map from `PartId` to `Spring`, which has `stiffness` and `damping`).

## Art-direction profiles

A profile is a JSON document with the schema string `ontogen.artprofile/1` (`ARTPROFILE_SCHEMA`). `ArtProfile` has `id`, `version`, `name`, `description`, `art` (optional: the `ontogen.art/1` direction the profile pairs with), `shape_families` (a list of families per `RegionClass`), `curvature` (`CurvatureRule` values), `angularity` (`AngularityBudget`), `proportion_band`, `exaggeration`, `detail` (`DetailHierarchy`), `materials` (`MaterialConventions`), `markings` (`MarkingConventions`), `asymmetry`, `surface_treatment`, `integration`, `silhouette`, `impressions`, `intent_rules` and `identity` (`IdentityPolicy`).

The shipped profile is `assets/gen/profiles/storybook.json`, with id `storybook` and version 1. Its description reads "The current look: broad, rounded primary volumes that carry the read". Its impressions include `juvenile`, `ancient`, `curious`, `bold`, `nervous`, `playful`, `gentle`, `heavy`, `athletic` and `elegant`. The default design profile named by a creature document is also `storybook` (`DEFAULT_DESIGN_PROFILE`).

`ProfileSet` holds loaded profiles by id. `ArtProfile::from_json(text)` parses and checks a profile and returns a `LoadedProfile`, or a `Vec<ProfileError>` when it fails. `LoadedProfile::reference()` gives the `ProfileRef` (`id`, `version`, `hash`) that a design records.

### Art-direction values

Art direction is a separate document, `ontogen.art/1` (`ART_SCHEMA`, read by `ArtDirection` in `species.rs`). Values are grouped and read as `art.<group>.<field>`. The shipped `assets/gen/art/default.json` has the id `storybook`, and its groups are:

| Group | Fields |
|---|---|
| `proportion` | `head`, `eye`, `foot`, `ear`, `limb_girth`, `neck_girth`, `tail_girth`, `juvenile_boost` |
| `form` | `softness`, `mass_definition`, `edge` |
| `detail` | `density`, `normal_strength`, `fur_clump`, `pattern_irregularity` |
| `color` | `saturation_min`, `saturation_max`, `value_min`, `value_max`, `belly_lift`, `accent_contrast`, `harmony` |
| `material` | Roughness and sheen ranges for each tissue class (`soft`, `muscle`, `fat`, `bone`, `keratin`, `pad`, `cartilage`, `membrane`, `eye`). |
| `paint` | `occlusion`, `toplight`, `fur_breaks`, `coat_roughness`, `keratin_roughness`, `pad_roughness`, `marking_rim` |
| `face` | `eye_spacing`, `eye_forward`, `pupil`, `highlight`, `brow_strength` |
| `silhouette` | `gesture`, `taper_emphasis` |
| `shading` | Shadow, light, terminator and rim values, and shadow tint channels. |
| `outline` | `enabled` |

`ArtDirection::get("group.field")` returns one value. `flattened()` returns every value keyed by `group.field`. `validate_art` in the genetics crate checks the document.

## Derivation

`derive(&DeriveInput) -> Result<CreatureDesign, DeriveError>` in `derive.rs` builds the default design. Its input has the parts the compiler knows from the phenotype and the species:

* `IdentityInput`, `ArchetypeInput`, `DevelopmentInput`: the creature's lineage, archetype, stage and growth.
* `ParamDeclaration`, `PartDeclaration`, `ModuleDeclaration`: the declarations the construction library supplies.

`impressions(&DeriveInput)` returns the impression weights, computed from the growth, maturation and elder values, and from the personality, archetype, motif, shape, trait and adaptation inputs listed in `profile.rs` (`IMPRESSION_INPUTS` and `IMPRESSION_INPUT_PREFIXES`).

The compiler calls the derivation inside `compile_designed` (see `anatomy.md`). The derived design is the default that revisions are applied to.

## Revisions

Edits are recorded as revisions in an append-only `RevisionLog`. Applying the log walks from the head back to the root through `parent` links, and applies the revisions in order. A `Rollback` revision continues the walk at its target.

`RevisionOp` has eleven variants:

| Op | Fields | Effect |
|---|---|---|
| `SetParam` | `part`, `param`, `value` | Sets one parameter. |
| `ScaleParam` | `part`, `param`, `factor` | Scales a parameter. Relative, so it keeps its meaning as the creature grows. |
| `SetModule` | `part`, `module` | Changes the construction module of a part. |
| `SetIntent` | `impression`, `weight` | Sets an impression weight. |
| `SetShape` | `part`, `target`, `value` | Sets one shape aspect of a part. |
| `SetRelation` | `relation`, `field`, `value` | Sets a field of a relation. |
| `SetSurface` | `key`, `value` | Sets a surface value. `null` removes a key. |
| `SetProfile` | `profile` | Changes the art-direction profile. |
| `MeshCorrection` | `part`, `correction` | Sets an explicit mesh correction for a part. |
| `Sculpt` | `edit` | Adds, changes, disables or removes an operator of the head's sculpt stack. |
| `Rollback` | `to` | Returns to an earlier revision. Must be the only op of its revision. |

A `DesignRevision` holds `id`, `parent`, `seq`, `ops`, `reason`, `author` (`Author`, with an `AuthorKind`), `resolves` (issue ids it addresses) and `allow_identity_change`. Its id is a hash of the parent, sequence, ops and reason (`DesignRevision::compute_id`).

`apply_transaction(base, log, ProposedRevision, ctx)` appends a revision only when the result satisfies the design invariants, the module schemas and ranges, and the identity guard. It returns `Err(Rejection)` otherwise. A `Rejection` holds the `Finding`s that explain the refusal, and each finding names the rule it violated.

`apply(base, log, ctx)` replays a log onto the base. `effective_chain(log)` gives the indices of the revisions that take effect. `diff(a, b)` gives a `DesignDiff` with changes to parameters, modules, shapes, relations, intent, and surface.

### The identity guard

`IdentitySignature` (`identity.rs`) holds the measured invariants that must survive edits: the `archetype`, the `palette`, the `markings`, the `protected` part ids, a map of signature values keyed by name (such as `param:head/eye.left#size`), and a `tolerance`. `measure_signature(design, tolerance)` measures them. `signature_drift(reference, measured)` lists the values that moved beyond tolerance.

A revision that would move a value outside tolerance is rejected with the `identity_guard` rule, unless the revision names that key or part in `allow_identity_change`. An accepted change updates the reference signature for those keys only.

## Resolution into overrides

`resolve_overrides(default, revised)` in `resolve.rs` compares the default design with the revised design and returns `DesignOverrides`. The overrides are grouped by binding:

* `structure`: keyed by structure, then parameter.
* `form`: keyed by chain, region and control.
* `part`: keyed by node, part and field.
* `surface`: a map of surface values.
* `motion`: a map of motion values.
* `shapes`: shape aspect values per part.

Each `Override` holds the `value`, the default value (`None` when the parameter exists only after a module swap), the `part`, the `param` and the `source`.

`LevelMask` selects which form levels are compiled with the overrides. `LevelMask::PRIMARY`, `PRIMARY_SECONDARY` and `ALL` include the primary, primary and secondary, and all three levels. `includes(level)` tests one level.

## Critique

`critique.rs` defines the evaluation types. `Category` is one of seven groups, each with a letter:

| Letter | Category |
|---|---|
| A | Silhouette |
| B | Anatomy |
| C | Form |
| D | Detail |
| E | Surface |
| F | Deformation |
| G | ArtDirection |

A `Finding` holds `id` (`IssueId`), `subject`, `category`, `severity`, `confidence`, `summary`, `evidence` (a list of `Evidence { metric, value, expected, note }`), `views`, `violated` (the rule ids it breaks) and an optional `recommendation` (revision ops that would address it). It is built with `Finding::deterministic(validator, subject, category, severity)` and refined with `summary` and `violating`. `Scope` says which parts or vertices a finding covers, and `Verification` says what to re-run to check a fix.

`CritiqueReport` holds `design` (the design's content hash), `deterministic` findings, and `observations`. An `Observation` is an artistic judgement with the schema `ontogen.observation/1` (`OBSERVATION_SCHEMA`), an `observer` and a severity and confidence. Deterministic findings come from validators. Observations come from reviewers and are kept apart.

`grammar::check_profile` checks a realised form against an art profile, and `grammar::measure_shape` measures the shape of a realised form. The category E surface findings come from `thrum-gen-material` (see `materials.md`).

## Sculpt stack and junctions

The head's sculpt stack is `SculptStack` in `thrum-gen-core/src/sculpt.rs`, with schema `ontogen.sculpt/1` (`SCULPT_SCHEMA`) and a maximum level of 2 (`SCULPT_MAX_LEVEL`). `SculptEdit` adds, changes, disables or removes operators, and is applied on top of the head archetype's default stack when the mesh is built (see `geometry.md`). `JunctionEdit` changes the head form's junctions, keyed by junction id or relation id. Both are recorded through `RevisionOp::Sculpt` and `SetRelation`.

## Source files

* `crates/thrum-gen-design/src/lib.rs`: the module list and crate doc.
* `crates/thrum-gen-design/src/ir.rs`: the design types.
* `crates/thrum-gen-design/src/id.rs`: identifiers.
* `crates/thrum-gen-design/src/validate.rs`: invariants.
* `crates/thrum-gen-design/src/profile.rs`: profiles and their loader.
* `crates/thrum-gen-design/src/derive.rs`: the default design.
* `crates/thrum-gen-design/src/revise.rs`: revisions and transactions.
* `crates/thrum-gen-design/src/resolve.rs`: overrides and level masks.
* `crates/thrum-gen-design/src/identity.rs`: the identity signature.
* `crates/thrum-gen-design/src/critique.rs`: findings, observations, reports.
* `crates/thrum-gen-design/src/grammar.rs`: shape targets and profile checks.
* `crates/thrum-gen-design/src/head_form.rs`: head designs.
* `crates/thrum-gen-design/tests/schemas.rs`: validates the design, profile, revision and observation schemas against real values.
* `assets/gen/profiles/storybook.json`, `assets/gen/art/default.json`: the shipped profile and art direction.
