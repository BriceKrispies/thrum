# Contracts, schemas and compatibility

Every artifact the generation crates read or write follows a versioned contract. The Rust types in `crates/thrum-gen-*` are the source of truth. The JSON Schemas in `assets/gen/schemas/` describe the serialised forms, and some of the crates' tests check that real data validates against them. This document lists the contracts, their version strings, the schema files, which tests use them, and how documents saved by Ontogen remain loadable.

## Compatibility with Ontogen

The version strings and `$id` values are the ones Ontogen wrote. They were kept deliberately. A document saved by Ontogen names the contract `ontogen.creature/1`, and the species, event and design data carry the schema strings `ontogen.species/1`, `ontogen.event/1`, `ontogen.design/1` and the others below. Because those strings are unchanged, such a document still loads in these crates, subject to the generator version rule.

The crate names changed (`ontogen-core` became `thrum-gen-core`), but no string inside the data changed. The schema `$id`s stay under `https://ontogen.dev/schemas/`, so the schemas can be registered without network access, as the schema README describes.

## Contract table

| Contract | Version string | Rust type | Schema file | Source |
|---|---|---|---|---|
| Species definition | `ontogen.species/1` (`SPECIES_SCHEMA`) | `SpeciesDefinition` | `species.schema.json` | `thrum-gen-core/src/species.rs` |
| Event envelope | `ontogen.event/1` (`EVENT_SCHEMA`) | `EventEnvelope` | `event.schema.json` | `thrum-gen-core/src/event.rs` |
| Creature document | `ontogen.creature/1` (`CREATURE_CONTRACT`) | `CreatureDocument` | `creature.schema.json` | `thrum-gen-core/src/document.rs` |
| Anatomy graph | `ontogen.anatomy/2` (`ANATOMY_SCHEMA`) | `AnatomyGraph` | none (in-memory) | `thrum-gen-core/src/anatomy.rs` |
| Art direction | `ontogen.art/1` (`ART_SCHEMA`) | `ArtDirection` | `art.schema.json` | `thrum-gen-core/src/species.rs` |
| Art profile | `ontogen.artprofile/1` (`ARTPROFILE_SCHEMA`) | `ArtProfile` | `artprofile.schema.json` | `thrum-gen-design/src/profile.rs` |
| Creature design | `ontogen.design/1` (`DESIGN_SCHEMA`) | `CreatureDesign` | `design.schema.json` | `thrum-gen-design/src/ir.rs` |
| Design critique observation | `ontogen.observation/1` (`OBSERVATION_SCHEMA`) | `Observation` | `observation.schema.json` | `thrum-gen-design/src/critique.rs` |
| Face vocabulary | `ontogen.face/1` (`FACE_SCHEMA`) | `FaceParam`, `FaceKind` tables | none | `thrum-gen-design/src/face.rs` |
| Head sculpt stack | `ontogen.sculpt/1` (`SCULPT_SCHEMA`) | `SculptStack`, `SculptEdit` | none | `thrum-gen-core/src/sculpt.rs` |
| Articulation | `ontogen.articulation/1` (`ARTICULATION_SCHEMA`) | `Articulation` | `articulation.schema.json` | `thrum-gen-rig/src/articulate.rs` |
| Generation semantics | `ontogen-gen/2` (`GENERATOR_VERSION`) | `&str` constant | none | `thrum-gen-core/src/lib.rs` |
| Random algorithm | `ontogen-rng/1` (`RNG_ALGORITHM`) | `&str` constant | none | `thrum-gen-core/src/rng.rs` |
| Mesh geometry hash tag | `thrum-gen-mesh/1` | byte tag in `MeshData::canonical_bytes` | none | `thrum-gen-core/src/artifact.rs` |
| Rig hash tag | `thrum-gen-rig/1` | byte tag in `RigData::canonical_bytes` | none | `thrum-gen-core/src/artifact.rs` |

The generator version is `ontogen-gen/2` in the vendored source. Ontogen's own `contracts.md` at the same commit gives `ontogen-gen/1` and `ontogen.anatomy/1`. The Rust constants are the authority, so the values above follow the code. The rig and mesh tags are new in the vendored source and do not appear in Ontogen's documents.

The `ontogen.package/1` interchange package, `ontogen.graph/1` and the motion contracts are named by the schema files below. Their Rust types are not vendored (see "Not vendored").

## The creature document

`CreatureDocument` (`document.rs`) has these top-level fields, in declaration order: `contract`, `creature_id`, `species` (a `SpeciesRef`), `seed`, `generator` (a `GeneratorInfo`), `anatomy_schema`, `genome`, `development`, `events` (an `EventLogRef`), `morphology`, `material`, `rig`, `animation`, `personality`, `features`, `assets`, `hashes`, `provenance` and `design`, which is optional.

It does not use `deny_unknown_fields`, so an unknown field in a creature document is not an error. Species definitions use `deny_unknown_fields`, so a misspelt rule is an error.

The document separates three kinds of data:

* Canonical data, which fully determines the creature: the species identity, the seed, the generator version, the genome, the development state and the ordered event log. It is fixed point and hashed.
* Derived descriptors, which the pipeline computes and the document stores so consumers can read them without running it: the morphology, the material, the rig and the animation capabilities. Their consistency is checked by recomputation, not trusted.
* References: the assets (typed by `asset:<kind>/<name>`, with a role, a relative path and a content hash), and the provenance.

`creature_id` is `cr-` followed by 16 hex digits, derived from the species id, revision, species hash, seed and generator version (`derive_creature_id`).

`SpeciesRef` holds `id`, `revision`, `content_hash`, and either the inline definition (`inline`) or a relative `uri` into an interchange package. `EventLogRef` holds `count`, `hash`, and either the events inline or a `uri` to an NDJSON log. The standalone form inlines both, so the file is self-contained.

`Hashes` holds `state`, `genome`, `events` and `species`, and optionally `geometry` and `rig`. `CreatureDocument::compute_state_hash` covers the identity and the canonical state (see `determinism.md`).

## Stable identifiers

The identifiers in the anatomy and rig are stable across regeneration and growth. They do not depend on vertex or bone indices:

* Structure id, such as `leg.front`: a `StructureDef` in the species body plan.
* Node id, such as `leg.front.left`: a compiled anatomical node. A paired structure gets `.left` and `.right` suffixes.
* Segment and bone id, such as `leg.front.left/upper`: the node id followed by `/` and the segment's name. The rig uses the segment id as the bone id. Segment ids must be unique across the graph and must not be `root`. A repeated id is `rig.duplicate_bone`.
* Feature id, such as `horns`: a species feature.
* Anchor id: the id of the event that created the scar, mark or truncation.
* Event id: unique within a creature's log.
* Part id in the design, such as `head/eye.left`: a path of lowercase segments separated by `/` (`thrum-gen-design/src/id.rs`).

## Feature anchors

A persistent feature is a `FeatureAnchor` with the fields `id`, `kind`, `node`, `coord`, `size`, `strength`, `color`, `created_tick` and `status`. `coord` is an `AnchorCoord` of `(t, angle, depth)`: the fraction along the node's chain, the turn about its axis, and the depth from the axis to the surface. Anchors are resolved against the current geometry, so they follow their structure through growth and remeshing.

`AnchorStatus` is `Active`, `Migrated` or `Orphaned`. When a node is truncated, anchors beyond the cut move to the new tip (`Migrated`), and the others are rescaled to keep their physical position. When a node is lost, its anchors become `Orphaned`. Orphaned anchors are kept for history and are not drawn. The migration code is in `thrum-gen-development/src/apply.rs` and `thrum-gen-anatomy/src/anchors.rs`.

## Schema files

The schema files are in `assets/gen/schemas/`. Each is JSON Schema draft 2020-12. Each `$id` is under `https://ontogen.dev/schemas/`.

| File | `$id` | Document |
|---|---|---|
| `species.schema.json` | `https://ontogen.dev/schemas/species/1` | `ontogen.species/1`. Closed objects, so an unknown field is an error. |
| `event.schema.json` | `https://ontogen.dev/schemas/event/1` | `ontogen.event/1`: the envelope and its kinds. |
| `creature.schema.json` | `https://ontogen.dev/schemas/creature/1` | `ontogen.creature/1`. Open objects. |
| `package-manifest.schema.json` | `https://ontogen.dev/schemas/package/1` | `ontogen.package/1`: the manifest of an interchange package. |
| `art.schema.json` | `https://ontogen.dev/schemas/art/1` | `ontogen.art/1`: art-direction values. |
| `artprofile.schema.json` | `https://ontogen.dev/schemas/artprofile/1` | `ontogen.artprofile/1`. |
| `design.schema.json` | `https://ontogen.dev/schemas/design/1` | `ontogen.design/1`. |
| `revision.schema.json` | `https://ontogen.dev/schemas/revision/1` | The design revision log (`RevisionLog`), titled `ontogen.design/1 revision log`. Its description still names the old `crates/ontogen-design/src/revise.rs` path. |
| `observation.schema.json` | `https://ontogen.dev/schemas/observation/1` | `ontogen.observation/1`. |
| `articulation.schema.json` | `https://ontogen.dev/schemas/articulation/1` | `ontogen.articulation/1`. Derived, never authored. |
| `graph.schema.json` | `https://ontogen.dev/schemas/graph/1` | `ontogen.graph/1`: a motion graph document. Its Rust type is not vendored. |
| `motion.schema.json` | `https://ontogen.dev/schemas/motion/1` | `ontogen.motion/1`. Not vendored. |
| `motion-template.schema.json` | `https://ontogen.dev/schemas/motion-template/1` | `ontogen.motion-template/1`. Not vendored. |
| `motion-critique.schema.json` | `https://ontogen.dev/schemas/motion-critique/1` | `ontogen.motion-critique/1`. Not vendored. |
| `finding.schema.json` | `https://ontogen.dev/schemas/finding/1` | One motion finding. Not vendored. |
| `deform.schema.json` | `https://ontogen.dev/schemas/deform/1` | `ontogen.deform/1`. Not vendored. |
| `pose.schema.json` | `https://ontogen.dev/schemas/pose/1` | `ontogen.pose/1`: named poses in channel units. Not vendored. |
| `repertoire.schema.json` | `https://ontogen.dev/schemas/repertoire/1` | `ontogen.repertoire/1`. Not vendored. |
| `scene.schema.json` | `https://ontogen.dev/schemas/scene/1` | `ontogen.scene/1`: ground, surfaces and targets. Not vendored. |
| `style.schema.json` | `https://ontogen.dev/schemas/style/1` | `ontogen.style/1`. Not vendored. |
| `intention.schema.json` | `https://ontogen.dev/schemas/intention/1` | An intention a mind sends to a performer. Not vendored. |

The motion-related schemas describe documents the vendored crates do not read. They are included because the assets directory holds the data for them. The schema README says that the motion schemas are self-contained, with each file defining what it needs under `$defs`. Style and scene documents carry no `schema` string, because their Rust types have none and deny unknown fields.

Two schema files describe types that are vendored. `observation.schema.json` describes `Observation`, the critique observation. `finding.schema.json` describes a motion diagnostic, which is not the vendored design `Finding`.

## Tests that check the schemas

The schemas are checked by two test files in the vendored crates:

* `crates/thrum-gen-core/tests/schemas.rs` loads `species`, `event`, `creature`, `package-manifest` and `art`, and checks that real values built from the Rust types validate, and that malformed copies are rejected.
* `crates/thrum-gen-design/tests/schemas.rs` loads `design`, `artprofile`, `revision` and `observation`.

The data files that the tests read are in `assets/gen/`. For example, `crates/thrum-gen-core/tests/species_example.rs` reads `assets/gen/species/quadruped.json`, and the anatomy, mesh and design tests read the other species files and `assets/gen/art/default.json` and `assets/gen/profiles/storybook.json`.

## Compatibility rules

* Readers. A build reads the contract revisions in `SUPPORTED_CONTRACTS`, which is `["ontogen.creature/1"]`. Any other revision is refused with `contract.unsupported`.
* No silent reinterpretation. A document written under another generator version is refused with `generator.version_mismatch`. A document with another RNG tag is refused with `generator.rng_mismatch`. `CreatureDocument::check_compatibility` performs both checks.
* Additive changes, such as a new optional field with a default, keep the contract version. Readers of creature documents ignore unknown fields. Species definitions are strict, because a misspelt rule must not be silently dropped.
* Incompatible changes, such as renamed or re-typed fields, take a new contract version.
* Species revisions. Any semantic change to a species definition must bump its `revision`. Saved creatures keep the definition they were generated with, because it is inlined by content hash.

## Errors

Every failure is an `OntogenError` with the fields `code`, `message`, `subjects`, `hint` and `diagnostics` (`thrum-gen-core/src/error.rs`). `code` is a stable dotted identifier meant to be branched on. `subjects` names the things involved, and `hint` says what to do. Validation returns `Diagnostic` lists, each with a severity, a code, a message, subjects and a hint.

The code prefixes used in the vendored crates include `species.`, `genome.`, `event.`, `anatomy.`, `mesh.`, `rig.`, `skin.`, `material.`, `surface.`, `design.`, `art.`, `color.`, `generator.`, `contract.`, `canonical.`, `creature.` and `proportion.`. Several of them are listed with their crates in the other documents of this set. Some codes named in the Ontogen docs belong to runtime crates that are not vendored, and are not listed here.

## Not vendored

The following are named by the contracts above but their Rust types are not in `crates/`:

* `ontogen.package/1` (`PackageManifest`), the interchange package.
* `ontogen.graph/1` and the motion contracts (`ontogen.motion/1`, `ontogen.motion-template/1`, `ontogen.deform/1` and the others in the table), which belong to the motion, behaviour and deformation crates.
* The `creature.integrity` error, which the Ontogen contracts document names for operations on saved documents. No vendored code defines it.
