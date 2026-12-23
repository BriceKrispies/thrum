# Anatomy: the body-plan grammar compiler

`crates/thrum-gen-anatomy` turns a species' declarative body plan, together with the phenotype, the development state and the art direction, into an `AnatomyGraph`. That graph is the single coordinate system the mesh, rig, materials and articulation are derived from. The crate doc says the compiler is deterministic: a fixed sequence of `f32` operations gives the same graph on the same build and target.

## Entry points

| Function | Signature (abridged) | Use |
|---|---|---|
| `compile_anatomy` | `(species, phenotype, env, state, art) -> Result<AnatomyGraph>` | Compile without a design. |
| `compile_designed` | `(species, phenotype, env, state, art, inputs: &DesignInputs) -> Result<(AnatomyGraph, CreatureDesign)>` | Compile with the design. It derives the default design, applies overrides from a revised design or a level mask, and compiles again when needed. |
| `validate_relations` | `(design, graph) -> Vec<Finding>` | Check a design's relations against a realised graph. |
| `validate_modules` | `(design, graph) -> Vec<Finding>` | Check a design's module parameters against a realised graph. |
| `registry`, `module_ids`, `face_measures` | | The construction-module registry, its ids, and the face measurements read by critique. |

The `env` argument is a closure from variable name to `Fx`. The compiler reads `art.*` values through `art` and phenotype values through `phenotype`.

`compile_designed` runs in this order, as its code shows: a first `compile_pass`, then `derive_design` (the default design from the construction library's declarations), then, when `inputs.overrides` is not empty or the level mask is not `ALL`, a second `compile_pass` with the overrides applied. Each binding is applied where its construction meaning is.

## Core types

These are defined in `crates/thrum-gen-core/src/anatomy.rs` and are the public output of the compiler. The schema string is `ontogen.anatomy/2` (`ANATOMY_SCHEMA`).

`AnatomyGraph` holds:

| Field | Meaning |
|---|---|
| `schema`, `family` | Schema string and body-plan family. |
| `nodes: Vec<AnatomyNode>` | The anatomical nodes, in graph order. |
| `bounds_min`, `bounds_max` | Bounding box of the graph. |
| `landmarks: BTreeMap<String, Landmark>` | Named points, each bound to a node and a segment. |
| `repairs: Vec<Repair>` | Bounded adjustments made to satisfy constraints. Each records the constraint code, the structure, the parameter and the values before and after. |
| `mass_kg`, `center_of_mass` | Mass and centre of mass. |
| `art: BTreeMap<String, f32>` | The art-direction values read by the compile (`proportion.*`, `form.*`, `detail.*`, `color.*`, `material.*`, `paint.*`, `face.*`, `silhouette.*`, `shading.*`, `outline.*`). `ART_DEFAULTS` gives the defaults. |
| `design: Option<Design>` | The archetype, gesture, ratios, motif and design ids the compile used. |
| `face: BTreeMap<String, f32>` | The resolved face vocabulary values. |
| `form: Option<BodyForm>` | The designed body form, when one exists. The mesh crate reads it. |
| `sculpt`, `junctions` | Sculpt edits and junction edits carried through from the design. |

`AnatomyNode` holds the node's `id`, `structure` (the species structure id), `kind` (`StructureKind`), `role`, `category` (`NodeCategory`), `parent`, `attach_anchor`, `parent_segment`, `side` (`Side`: `center`, `left` or `right`), `mirror_of`, `segments`, `blobs`, `anchors`, `blend`, `stiffness`, `growth`, `truncation`, `collision_radius`, `tissue`, `zone` and `parts`.

`Segment` is one swept piece of a node: `id`, `start`, `end`, `up`, `radii_start`, `radii_end`, the joint (`JointDef`), and the section shapes at each end (`SectionShape`). A `SectionShape` has `dorsal` and `ventral` half-height multipliers, `square`, and `pinch_top` and `pinch_bottom`.

`Blob` is a volume that is not a swept segment: `name`, `segment`, `center`, `radii`, `axes`, `blend`, a `subtract` flag, `tissue` and `zone`. A `MassBinding` ties a mass to a second bone across a joint.

`Part` is an analytic part: a `PartKind` (the variants `Eyeball`, `EyelidUpper`, `EyelidLower`, `Claw`, `Hoof`, `Tooth`, `Loft`, `Clump` and `FootCage`), a segment, a centre, axes, size, tissue and zone, four numbers of parameters, and optional `path`, `sections` and `profile` data.

`JointDef` holds `role`, `kind` (`JointKind`: `ball`, `hinge` or `fixed`), and `min_deg` and `max_deg` limits. `Tissue` has nine kinds: `soft`, `muscle`, `fat`, `bone`, `keratin`, `pad`, `cartilage`, `membrane` and `eye`. `NodeCategory` has five: `core`, `limb`, `appendage`, `sensory` and `ornament`.

## Structure kinds

A structure in the species body plan has a `kind` (`StructureKind`). The kinds are `torso`, `neck`, `head`, `limb`, `tail`, `ear`, `horn`, `fin`, `jaw`, `eye`, `eyelid`, `brow` and `digit`. `digit` is a toe of a limb and has no parameters of its own.

The grammar is defined in `crates/thrum-gen-anatomy/src/spec.rs`:

| Kind | Parent kinds | Anchors offered | Category | Stiffness | Tissue (zone) |
|---|---|---|---|---|---|
| `torso` | none (root) | `neck`, `tail`, `back`, `belly`, `chest`, `shoulder` (pair), `hip` (pair), `flank` (pair) | core | 0.2 | soft (`flank`) |
| `neck` | `torso` | `head` | core | 0.2 | soft (`neck`) |
| `head` | `neck`, `torso` | `ear` (pair), `horn` (pair), `eye` (pair), `brow` (pair), `crown`, `nose`, `jaw` | core | 0.8 | soft (`face`) |
| `limb` | `torso` | `foot`, `knee` | limb | 0.3 | soft |
| `tail` | `torso` | `tip` | appendage | 0.1 | soft |
| `ear` | `head` | `tip` | sensory | 0.5 | cartilage (`ear_outer`) |
| `horn` | `head` | `tip` | ornament | 0.9 | keratin (`horn`) |
| `fin` | `torso`, `head`, `tail` | `tip` | appendage | 0.5 | membrane (`crest` under a head, otherwise `fin`) |
| `jaw` | `head` | `chin` | core | 0.9 | soft (`face`) |
| `eye` | `head` | none | sensory | 1.0 | eye (`eye`) |
| `eyelid` | `head` | none | sensory | 0.9 | soft (`eyelid`) |
| `brow` | `head` | none | core | 0.6 | soft (`face`) |
| `digit` | none | none | limb | 0.3 | soft |

The stiffness values are the ones the code assigns (`stiffness(kind)`). A pair structure has `symmetry: pair` in the species file and produces `<id>.left` and `<id>.right` node ids. An unpaired structure produces its own id.

### Parameters

Each kind has a fixed table of named parameters with defaults and a checking class (`spec.rs`). The tables have these sizes: `torso` 20, `neck` 12, `head` 23, `limb` 25, `tail` 16, `ear` 13, `horn` 8, `fin` 4, `jaw` 5, `eye` 2, `eyelid` 3 and `brow` 2. A parameter is either an expression in the species (`StructureDef.params`) or its default.

Each parameter is checked by its class:

* `Length` in metres, finite, at least 5 mm.
* `Angle` in degrees, any finite value.
* `OptAngle` in degrees, or unset (`NaN`), which means the construction's own value applies.
* `Unit`, a strength clamped to `0..1`.
* `Fraction`, a signed fraction clamped to `-0.5..0.5`.
* `Count(min, max)`, rounded and clamped to the range.
* `Range(min, max)`, clamped to the range.

Examples from the torso table: `length` (default 0.5 m), `pitch` (0 degrees), `segments` (5, between 2 and 24), `withers`, `croup`, `tail_lift` (20 degrees). Examples from the head table: `eye_size` (0.028 m), `muzzle_drop` (12 degrees), `smile` and `button` (both unit values, default 0). Each parameter has a documented meaning in `spec.rs`.

### Attachment and the body plan

A structure's `parent` names a structure declared earlier. `anchor` names the attachment point on the parent. `anchors_of(kind)` lists the anchors each kind offers, so a `limb` may attach to a torso's `shoulder` or `hip` anchor. `grammar.rs` checks that the parent kind is allowed, that the anchor exists for the parent, and that a `requires_feature` structure is only present while its feature is active (`active_structures`).

`TopologyTransition` entries in the species say which structures injury may change: `emerge` makes a structure appear when a feature activates, `truncate` shortens it, and `loss` removes it. `grammar::has_transition` reads them.

## Body plans in the shipped data

The body plan of each species is the `body_plan.structures` list in its file in `assets/gen/species/`. Structure ids for the shipped species, read from those files:

| Species | Structures (kind; `pair` where mirrored) |
|---|---|
| `avian` | torso, neck, head, jaw, eye (pair), lid.upper (pair), lid.lower (pair), brow (pair), wing (limb, pair), leg (limb, pair), tail |
| `biped` | torso, neck, head, jaw, eye, lid.upper, lid.lower, brow, ear (pair), horn (pair), crest (fin), arm (limb, pair), leg (limb, pair), tail, fin.dorsal (fin) |
| `gastropod` | torso, head, jaw, eye, lid.upper, lid.lower, brow |
| `hexapod` | torso, neck, head, jaw, eye, lid.upper, lid.lower, leg.front, leg.mid, leg.hind (limb, pair each), tail |
| `hopper` | torso, neck, head, jaw, eye, lid.upper, lid.lower, brow, ear (pair), arm (limb, pair), leg (limb, pair), tail |
| `quadruped` | torso, neck, head, jaw, eye, lid.upper, lid.lower, brow, ear (pair), horn (pair), crest (fin), leg.front (limb, pair), leg.hind (limb, pair), tail, fin.dorsal (fin) |
| `serpent` | torso, neck, head, jaw, eye, lid.upper, lid.lower, tail |
| `theropod` | torso, neck, head, jaw, eye, lid.upper, lid.lower, brow, arm (limb, pair), leg (limb, pair), tail |

The `lid.upper` and `lid.lower` structures are of kind `eyelid`. The shipped `quadruped.json` declares `crest` and `fin.dorsal` as fins with `requires_feature` set to `crest` and `dorsal_fin`.

### Body-plan graphs

`assets/gen/graph/quadruped.graph.json` and `assets/gen/graph/hexapod.graph.json` are not body plans. They are documents of the schema `ontogen.graph/1`, with a `base` holding `postures`, `performances`, `relationships`, `defaults` and `binding`, and a `log` of revisions with heads. They describe motion, and the motion crates that read them are not vendored. The body plan of a species is in its species file, as above.

## Design solve

`crates/thrum-gen-anatomy/src/design.rs` (the "archetype character sheets") runs after the phenotype is evaluated and before constraint repair. The archetype of the individual's shape family fixes the ratios between parts:

* `choose` picks the archetype whose family is nearest the individual's shape values, by squared distance over the species' shape axes (`round`, `taper`, `angular`, `heft` and `flow` in the quadruped). A family that lacks a value for an axis counts that axis as `0.5`. The first archetype with the smallest distance wins.
* The archetype's `targets` set ratio bands. The target names used in the code include `heads_tall`, `leg_clearance`, `neck_trunk`, `hind_fore`, `trunk_depth`, `chest_mass`, `haunch_mass`, `head_mass`, `tail_body` and `ear_head`, and `horn_head` in the juvenile proportions. Each `DesignTarget` gives a `value`, a `band` and an optional `trait` that moves the position within the band.
* `gesture` gives the line of action as four cubic control points. `motif` names the signature feature to exaggerate, and `designs` picks a design id per part kind.
* `design.<target>` phenotype parameters move the targets, so development changes the design without bypassing it.

Measurements of the solved design are made by `measure` and `body_metrics`. The body metrics in `metrics.rs` include mass, contact, and stress checks. The limits are `CONTACT_PRESSURE_LIMIT` (100000), `LIMB_STRESS_LIMIT` (250000) and `NECK_STRESS_LIMIT` (120000). Tissue densities come from `tissue_density`.

## Constraint repair

Where a constraint would fail, the compiler makes a bounded deterministic adjustment and records it as a `Repair` on the graph. The repair code (`repair.rs`) is the constraint that would have failed, for example `anatomy.intersection`. The adjustment is one parameter moved from one value to another. A repair is never silent: it appears in `AnatomyGraph.repairs`.

## Validation and invariants

`check_graph` in `crates/thrum-gen-anatomy/src/validate.rs` runs the graph invariants. It checks the structure and the order of declaration (`anatomy.grammar.parent_order`, `anatomy.grammar.root`, `anatomy.grammar.duplicate`), the dimensions, the support of the standing body (`anatomy.support`), the symmetry of pairs (`anatomy.symmetry`), the attachment of each node (`anatomy.attachment`), detached nodes (`anatomy.detached`), the bindings of masses (`anatomy.binding`), the clearance between nodes (`anatomy.intersection`), the thickness floor (`anatomy.thin`), and load limits (`anatomy.load`, `anatomy.neck_load`). `grammar.rs` adds `anatomy.grammar.parent_kind`, `anatomy.grammar.anchor` and `anatomy.grammar.transition`. The proportions are checked as `anatomy.proportion`.

The compile returns `anatomy.invalid` when any error-level diagnostic is found, listing the subjects and codes.

## Face vocabulary

The face vocabulary (`ontogen.face/1`, `FACE_SCHEMA` in `crates/thrum-gen-design/src/face.rs`) names every face part and its parameters in head-relative units:

* `hw`: skull width, the unit of every width on the face.
* `hh`: skull height.
* `hl`: head length, occiput to nose tip.
* `er`: eyeball radius.
* `ml`: muzzle length, stop to nose tip.

Angles are in degrees. Each parameter belongs to one part kind (`FaceKind`) and is realised by one stage (`Stage`):

* `Anatomy`: the construction modules read it while building the head, jaw, brows, eyes, lids and ears. It is bound as `Binding::Part { node: "head", part: "face.<key>", field: <name> }`.
* `Mesh`: the head cage and the loft builder read it from the art map under `face.<key>.<name>`. It is bound like an anatomy parameter, so a revision recompiles the cage.
* `Material`: painted features, such as the iris, pupil, highlights, lid margins, lip line, eye ring, nose gloss, nostrils and face spots. It is bound as `Binding::Surface { key: "face.<key>.<name>" }`, so a revision reaches the material without recompiling the anatomy.

The `PARAMS` table in `face.rs` declares 206 parameters. Their groups, by name prefix, include `ear`, `teeth`, `muzzle`, `lid`, `mouth`, `skull`, `nose`, `jaw`, `highlight`, `canthus`, `tongue`, `eye`, `brow`, `forehead`, `cheek`, `nostril`, `lip`, `iris`, `whisker_pad` and `pupil`.

A key the art map does not carry means the stage's own legacy behaviour. A creature whose archetype sets no face values is built as before. `face_measures` reads the resolved face values for critique and identity.

Values come from the archetype's `face` map (`Archetype.face`, keyed `<kind>.<param>`) and from revisions. The face-vocabulary implementation sits in `crates/thrum-gen-anatomy/src/library/face.rs`.

## Anchors

Anchors are the attachment and feature points that survive remeshing. `FeatureAnchor` (in `thrum-gen-core`) stores a coordinate `(t, angle, depth)` on a node: `t` is the fraction along the node's chain, `angle` the turn about its axis, and `depth` the distance from the axis to the surface. `resolve_anchor(graph, node, coord)` returns the position on the current geometry. `migrate_anchors(graph, anchors)` moves anchors to a new geometry. `topology_hash(graph)` hashes the topology of the graph. The anchor lifecycle (`active`, `migrated`, `orphaned`) is described in `development.md`.

## The construction library

`crates/thrum-gen-anatomy/src/library/` holds the construction modules that realise the parts of a body plan. Each module's file header says what it builds:

| Module file | Builds |
|---|---|
| `mod.rs` | The registry (`registry`), the module ids (`module_ids`) and the module validators (`validate_modules`). |
| `quadruped_trunk.rs` | The torso as a spine of shaped sections with its masses and limb sockets, and the neck. |
| `biped_trunk.rs` | The biped trunk: pelvis, belly, chest and shoulders over an upright spine. |
| `vertebrate_limb.rs` | Limbs of three bones, the girdle and the muscle masses that make them emerge from the body. |
| `shoulder_transition.rs` | Where a forelimb or arm emerges from the chest, with the scapula. |
| `haunch.rs` | The gluteal mass over the hip, rising toward the croup. |
| `soft_tissue_overlap.rs` | Masses that bridge into what carries them: scapula, haunch, tail root. |
| `joint_deformation.rs` | The articulations of the limbs and the masses that mark them. |
| `paw.rs`, `hand.rs`, `hoof.rs` | Paws with pads, toes and a furred foot cage; hands with palm and fingers; hooves as keratin walls. |
| `tail.rs` | The tail's bone chain with its root mass, tip tuft, fluke and plume. |
| `skull_muzzle.rs` | The head: skull planes, orbits, cheek, brow ridge, stop, muzzle, nose pad and lips. |
| `head_form.rs` | The anatomy on the head's primary form, for archetypes with a face cage. |
| `eye_socket.rs`, `eyelid.rs` | The eyeball in its orbit, and the eyelids hinged on the eye's horizontal axis. |
| `ear.rs` | A two-bone cartilage leaf on the skull and its designed loft. |
| `horn.rs` | Three keratin pieces on a bony pedicle. |
| `fin.rs` | Membrane blades on a fleshy base, for fins and crests. |
| `wing.rs` | A three-bone wing (`upper`, `fore`, `hand`) carrying the wing surface. |
| `clump.rs`, `fur.rs` | Tuft masses and tapered clump strips for fur, and the fur lobes that break up the silhouette. |
| `face.rs` | The face vocabulary in construction (see above). |
| `juvenile_proportions.rs` | The proportion rules of the archetype solve for juvenile creatures. |

## Source files

* `crates/thrum-gen-anatomy/src/lib.rs`: entry points and the crate doc.
* `crates/thrum-gen-anatomy/src/build.rs`: graph assembly, attaching pieces, landmarks, truncation.
* `crates/thrum-gen-anatomy/src/spec.rs`: per-kind parameter tables, anchors, parents, categories, stiffness, tissue.
* `crates/thrum-gen-anatomy/src/grammar.rs`: species grammar checks and active structures.
* `crates/thrum-gen-anatomy/src/design.rs`: the archetype design solve.
* `crates/thrum-gen-anatomy/src/form.rs`: the body form profiles.
* `crates/thrum-gen-anatomy/src/repair.rs`: constraint repair.
* `crates/thrum-gen-anatomy/src/validate.rs`: graph invariants.
* `crates/thrum-gen-anatomy/src/relations.rs`, `overrides.rs`: design relations and overrides.
* `crates/thrum-gen-anatomy/src/metrics.rs`: body metrics and limits.
* `crates/thrum-gen-anatomy/src/anchors.rs`: anchor resolution and migration.
* `crates/thrum-gen-anatomy/src/art.rs`: art defaults.
* `crates/thrum-gen-anatomy/tests/`: the anatomy, design, face, library and body-plan tests, and `tests/data/graph_hashes.txt`.
