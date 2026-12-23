# Ontogen JSON Schemas

JSON Schemas (draft 2020-12) for the project's data contracts. Each schema has a
`$id` under `https://ontogen.dev/schemas/`, and cross-schema references use those
ids, so the files can be registered together without network access.

The Rust types in `crates/ontogen-core` are the source of truth. The schemas
mirror them, and `crates/ontogen-core/tests/schemas.rs` checks that real data
produced by the Rust code validates against them.

**`species.schema.json`** (`https://ontogen.dev/schemas/species/1`, `ontogen.species/1`)
describes a species definition: inherited traits, life stages, growth, response
rules, features, phenotype expressions, body plan, integrity constraints,
material rules (with marking programs), animation, topology transitions, the shape language
and personality expressions. Objects are closed, so an
unknown field is an error. Fixed-point values are JSON numbers.

**`art.schema.json`** (`https://ontogen.dev/schemas/art/1`, `ontogen.art/1`)
describes an art direction document: an id and name plus numeric values grouped as
`art.<group>.<field>`. It is independent of species and of canonical creature state.

**`event.schema.json`** (`https://ontogen.dev/schemas/event/1`, `ontogen.event/1`)
describes one entry of a creature's developmental history: a common envelope
(`id`, `tick`, `seq`, `source`, `creature_id`) plus one of twelve event types, each
selected by its `type` and carrying its own `params`.

**`creature.schema.json`** (`https://ontogen.dev/schemas/creature/1`, `ontogen.creature/1`)
describes the canonical creature document: the species reference, genome,
developmental state (including `social` and `skills`), `genome.shape_families`, personality, event log reference, morphology, material, rig, animation
capabilities, features, assets, content hashes and provenance. The species and
event schemas are referenced for inlined definitions and event lists. Objects
are open, so unknown fields are not rejected.

**`package-manifest.schema.json`** (`https://ontogen.dev/schemas/package/1`, `ontogen.package/1`)
describes the manifest of an interchange package: the creature it holds, the
species and state hashes it pins, the event count, and the list of artifacts
with their hashes, sizes and dependencies.

The motion-subsystem schemas below are self-contained: each file defines everything it needs
under `$defs`, so it validates on its own, with no cross-file `$ref`. Small shared definitions
(`TimeRef`, `Track`, `RevisionId`, ...) are repeated in each file that uses them. The Rust types
in `ontogen-motion`, `ontogen-deform`, `ontogen-observe`, `ontogen-rig` and `ontogen-intent` are
the source of truth; `crates/ontogen-observe/tests/schemas.rs` checks that the real documents and
values built from those types validate, and that malformed copies are rejected. Tagged unions are
`oneOf` over a constant discriminator (`kind`, or `op` for operations).

| Schema | `$id` | Document |
|---|---|---|
| `motion.schema.json` | `https://ontogen.dev/schemas/motion/1` | `ontogen.motion/1`: a performance document, the base performance and its revision log. `$defs.MotionOp` holds every revision operation. |
| `motion-template.schema.json` | `https://ontogen.dev/schemas/motion-template/1` | `ontogen.motion-template/1`: a performance whose numbers may be parameter references `{"$": name, "scale"?, "offset"?}`, with declared parameters and target slots. |
| `style.schema.json` | `https://ontogen.dev/schemas/style/1` | `ontogen.style/1`: reusable movement characteristics (style key to value). |
| `scene.schema.json` | `https://ontogen.dev/schemas/scene/1` | `ontogen.scene/1`: ground, surfaces and targets. |
| `pose.schema.json` | `https://ontogen.dev/schemas/pose/1` | `ontogen.pose/1`: a library of named poses in channel units. |
| `repertoire.schema.json` | `https://ontogen.dev/schemas/repertoire/1` | `ontogen.repertoire/1`: the capabilities a performer selects from, with their templates. |
| `deform.schema.json` | `https://ontogen.dev/schemas/deform/1` | `ontogen.deform/1`: a deform spec and its revision log. `$defs.DeformOp` holds every revision operation. |
| `motion-critique.schema.json` | `https://ontogen.dev/schemas/motion-critique/1` | `ontogen.motion-critique/1`: artistic observations and rechecks of a performance. |
| `finding.schema.json` | `https://ontogen.dev/schemas/finding/1` | One `MotionFinding` from the motion diagnostics; `$defs` also holds the evidence manifest entry. |
| `articulation.schema.json` | `https://ontogen.dev/schemas/articulation/1` | `ontogen.articulation/1`: a creature's controls, chains, supports and landmarks, as `articulation.show --detail full` returns it. Derived, never authored. |
| `intention.schema.json` | `https://ontogen.dev/schemas/intention/1` | An intention a creature mind sends to the performer. |

Style and scene documents carry no `schema` string, because their Rust types have no such field
and deny unknown fields.
