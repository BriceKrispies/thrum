# Generation subsystem (`thrum-gen-*`)

The generation subsystem turns a species definition, a seed and an ordered history of events into a creature: its genome, its developmental state, its design, its anatomy, a mesh, a skeleton with skin weights, an articulation (the controls it can be moved by), and its surface appearance with baked textures. Every step is deterministic. The same inputs give the same canonical state on any platform, and the same geometry on the same build.

The subsystem is the Ontogen workspace vendored as 24 Rust crates under `crates/thrum-gen-*`, plus the Thrum-side facade `crates/thrum-gen` and the bridges `crates/thrum-gen-bridge` and `crates/thrum-gen-perform-bridge`. Data is under `assets/gen/`. The eight generation crates at the start of the pipeline (core, genetics, development, design, anatomy, mesh, rig, material) are documented in the first part of this index. The remaining crates are documented in the later documents. These documents describe what the vendored source does. Where an older Ontogen document says something the source does not, the source is followed, and the difference is named.

## Provenance

* Source: Ontogen, commit `4c17732`. Read-only for this subsystem.
* Vendoring commits in this repository:
  * `2e22680`, "Vendor Ontogen generation crates as thrum-gen-*", brought in the first eight crates.
  * `2c44163`, "Add thrum-gen facade over the vendored generation crates".
  * `b551b45`, "Vendor the rest of Ontogen as thrum-gen-*: animation, motion, locomotion, perform, relate, graph, intent, behaviour, observe, deform, export, render, runtime, cli, studio".
  * `84eb2dd`, "Add thrum-gen-perform-bridge: vendored performer behind Thrum's motor contract".
* Renamed mechanically: every `ontogen-x` crate is `thrum-gen-x` (for example `ontogen-core` to `thrum-gen-core`, `ontogen-runtime` to `thrum-gen-runtime`), and every `ontogen_x` Rust path is `thrum_gen_x`. The CLI crate `thrum-gen-cli` builds the binary `thrum-gen`.
* Checked against the Ontogen commit by comparing every vendored file of the first eight crates with its source after the rename. For 169 files the multiset of identifiers and numbers is identical. Of the 18 files that differ, 17 differ only in path strings (`examples/` became `assets/gen/`) and one in `Cargo.toml`. The token-level differences in the rest are layout and ordering: line wrapping, trailing commas, brace placement and the order of `use` lines. That comparison does not cover operators or punctuation, so it does not prove those are unchanged. It was not repeated for the other sixteen crates.
* Kept on purpose: every contract string inside the data and the code (`ontogen.species/1`, `ontogen.creature/1`, `ontogen.design/1` and the rest), the schema `$id`s under `https://ontogen.dev/schemas/`, the generator version `ontogen-gen/2` and the RNG tag `ontogen-rng/1`, and the environment variables `ONTOGEN_BAKE_THREADS`, `ONTOGEN_BAKE_STATS` and `ONTOGEN_ZONES`. Documents saved by Ontogen keep loading under the same rules.
* Data moved from `examples/` to `assets/gen/`: `species`, `profiles`, `art`, `graph`, `schemas`, and the other data directories listed under "Source layout".
* Differences in the vendored copy of the first eight crates:
  * `crates/thrum-gen-mesh/tests/sculptural.rs` is in the test set. It reads the evaluation harness through `thrum_gen_runtime`, which is a dev-dependency of `thrum-gen-mesh`.
  * `thrum-gen-mesh` dev-depends on `thrum-gen-anatomy` and `thrum-gen-runtime`.

## What is vendored and what Thrum calls

All 24 generation crates are present, and none is missing from the tree. Being present is not the same as being used. Thrum's own code reaches only part of the subsystem:

* `thrum-gen` (facade), `thrum-gen-core`, `thrum-gen-bridge` and `thrum-gen-runtime` are called by Thrum crates.
* The other vendored crates are reached only as dependencies of those crates, or they are not called from Thrum at all.

[thrum-integration.md](thrum-integration.md) gives the data flow from a creature's `generator` section to a rendered, moving creature, and says for each crate whether Thrum calls it. The "Wired into Thrum" section at the end of each document repeats that for the crate it describes.

Some code comments cite Ontogen's own documents, such as `docs/organism.md`, `docs/geometry.md`, `docs/rigging.md`, `docs/articulation.md` and `docs/face-vocabulary.md`. Those files are not in this tree. The documents in `docs/gen/` replace them as the reference for this subsystem.

## The pipeline

```text
species definition + seed + ordered events
  -> genome                      generate_genome(species, seed)                    thrum-gen-genetics
  -> development state           replay(species, genome, events, until_tick)       thrum-gen-development
  -> phenotype, personality      express_phenotype / express_personality           thrum-gen-development
  -> design and anatomy          compile_designed(...) (derives the default design, applies overrides) thrum-gen-anatomy, thrum-gen-design
     anatomy graph               AnatomyGraph (nodes, segments, parts, landmarks)
  -> mesh                        synthesize_mesh(graph, quality)                   thrum-gen-mesh
  -> rig and skin                build_rig(graph); skin_mesh(...)                  thrum-gen-rig
  -> articulation                articulate(graph, rig, mesh)                      thrum-gen-rig
  -> material context            resolve_material(species, seed, env, state)       thrum-gen-material
                                 prepare(descriptor, graph, marks)
  -> baked textures and fur map  bake_textures(ctx, mesh, graph, size)             thrum-gen-material
```

The design step runs inside the anatomy compile. `compile_designed` first compiles the anatomy, then derives the default design, and compiles again when it is given overrides or a level mask. The overrides come from a revised design (`resolve_overrides`), and the revisions themselves are applied with `apply` or `apply_transaction` in `thrum-gen-design`. The first pass is the one `compile_anatomy` performs on its own.

The vendored crates are libraries. They do not read files, open a database or run a service. The caller passes parsed values. The orchestration that calls these functions in order is `thrum-gen-runtime` (see [runtime.md](runtime.md)) and the facade `thrum-gen`, which is the entry point Thrum uses.

## The eight pipeline crates

Each of these crates depends only on crates above it in this list, with the exception of the `mesh` dev-dependencies noted in the table. The dependencies come from the `Cargo.toml` files.

| Crate | Depends on | Role |
|---|---|---|
| `thrum-gen-core` | serde, serde_json, sha2 (optional `tracy-client`) | Shared contracts: `SpeciesDefinition`, `EventEnvelope`, `DevelopmentState`, `AnatomyGraph`, `MeshData`, `RigData`, `MaterialDescriptor`, `BakedTextures`, `CreatureDocument`, `Fx`, the RNG streams, canonical hashing, the expression language. |
| `thrum-gen-genetics` | core | Sampling a genome, inheritance, species and genome validation. |
| `thrum-gen-development` | core | Events, development state, expression, replay, explanation. |
| `thrum-gen-design` | core, glam | The design IR, art profiles, revisions, resolution, critique, the face vocabulary. |
| `thrum-gen-anatomy` | core, design, glam | The body-plan grammar compiler and its construction library. |
| `thrum-gen-rig` | core, glam | Bones, skin weights, the articulation, the solver, collision proxies. |
| `thrum-gen-mesh` | core, design, glam (dev: anatomy, runtime) | Implicit field, marching tetrahedra, head and body cages, lofts, UVs, validation, analysis. |
| `thrum-gen-material` | core, design, glam | Palettes, markings, shading, baked textures, the fur map, surface findings. |

Within these eight, `thrum-gen-genetics` and `thrum-gen-development` do not depend on each other, and `thrum-gen-rig` does not depend on `thrum-gen-anatomy`. The rig works from `AnatomyGraph`, which is defined in core.

## The other vendored crates

| Crate | Role | Document |
|---|---|---|
| `thrum-gen` | Thrum-side facade: `GenSpec`, `Generator`, `Generated`, parameters. Depends on the eight pipeline crates. | [thrum-integration.md](thrum-integration.md) |
| `thrum-gen-bridge` | Thrum-side bridge: generated mesh and rig to Thrum's mesh and skeleton. | [thrum-integration.md](thrum-integration.md) |
| `thrum-gen-perform-bridge` | Thrum-side bridge: the vendored performer behind Thrum's motor contract. | [thrum-integration.md](thrum-integration.md), [performance.md](performance.md) |
| `thrum-gen-animation` | Morphology-aware procedural animation: channels, gait, inverse kinematics, springs, liveness. | [animation.md](animation.md) |
| `thrum-gen-locomotion` | Locomotion planning: footfalls, gaits, legged and undulating bodies. | [locomotion.md](locomotion.md) |
| `thrum-gen-motion` | The motion IR as data: motions, templates, the repertoire, validation, revision. | [motion.md](motion.md) |
| `thrum-gen-deform` | How the surface follows the skeleton: deformers, drivers, pose sets, fitting, findings. | [deformation.md](deformation.md) |
| `thrum-gen-perform`, `thrum-gen-behaviour`, `thrum-gen-intent`, `thrum-gen-graph`, `thrum-gen-relate`, `thrum-gen-observe`, `thrum-gen-mind-demo` | Performance evaluation, the performer and stage runtimes, the shared intent vocabulary, the performance graph, relationships, observation and critique. | [performance.md](performance.md) |
| `thrum-gen-runtime` | Orchestration of the creature pipeline: the session, the command registry, caches, hot reload, evaluation and critique. | [runtime.md](runtime.md) |
| `thrum-gen-export` | Standard asset export and import: GLB, the interchange package, metadata, PNG I/O. | [export.md](export.md) |
| `thrum-gen-render` | A wgpu renderer with headless capture. Separate from Thrum's own renderer `thrum-render`. | [render.md](render.md) |
| `thrum-gen-cli` | The command-line front end, which builds the binary `thrum-gen`. | [cli-and-studio.md](cli-and-studio.md) |
| `thrum-gen-studio` | An interactive desktop inspector for generated creatures. | [cli-and-studio.md](cli-and-studio.md) |

## Documents

| Document | Covers |
|---|---|
| [species-and-genetics.md](species-and-genetics.md) | The species definition format, the shipped species, trait sampling, inheritance, validation and the expression language. |
| [development.md](development.md) | Events, the event rules, the development state, ticks, injuries and anchors, the ledger, phenotype and personality, replay and explanation. |
| [design.md](design.md) | The design IR, art-direction profiles and values, derivation, revisions and the identity guard, resolution into overrides, critique. |
| [anatomy.md](anatomy.md) | The anatomy graph, structure kinds and their parameters, the body plans of the shipped species, the design solve, invariants, the face vocabulary, the construction library. |
| [geometry.md](geometry.md) | Mesh synthesis: the implicit field, extraction, cleanup, the head and body cages, lofts, morphs, UVs, quality levels, validation and analysis. |
| [rig.md](rig.md) | Bones, validation, skin weights, the articulation, the solve, inverse kinematics, poses and collision proxies. |
| [materials.md](materials.md) | Resolution of the material descriptor, marking programs, shading, texture baking and the channel layout, the fur map, surface findings. |
| [determinism.md](determinism.md) | Where the guarantees hold, fixed-point arithmetic, RNG streams, canonical hashing, versioning and the tests that check them. |
| [contracts.md](contracts.md) | The versioned contracts, the schema files, their tests, the creature document, stable identifiers, compatibility rules and errors. |
| [animation.md](animation.md) | `thrum-gen-animation`: procedural animation channels, gait, inverse kinematics, springs, liveness and emotion. |
| [locomotion.md](locomotion.md) | `thrum-gen-locomotion`: locomotion planning and its gait mechanisms. |
| [motion.md](motion.md) | `thrum-gen-motion`: the motion IR, templates, the repertoire and their validation. |
| [deformation.md](deformation.md) | `thrum-gen-deform`: deformers, drivers, pose sets, fitting and findings. |
| [performance.md](performance.md) | `thrum-gen-perform`, `-behaviour`, `-intent`, `-graph`, `-relate`, `-observe` and `-mind-demo`: performance, the performer and stage, the performance graph, relationships and observation. |
| [runtime.md](runtime.md) | `thrum-gen-runtime`: the session, the command registry and its commands, caches, hot reload, evaluation and critique. |
| [export.md](export.md) | `thrum-gen-export`: GLB writing and reading, the interchange package and its metadata. |
| [render.md](render.md) | `thrum-gen-render`: the vendored wgpu renderer, and how it differs from `thrum-render`. |
| [cli-and-studio.md](cli-and-studio.md) | `thrum-gen-cli` (the `thrum-gen` binary), `thrum-gen-studio` and `thrum-gen-mind-demo`. |
| [thrum-integration.md](thrum-integration.md) | The Thrum-side crates: the data flow from a creature's `generator` section to a rendered, moving creature, the `gen.*` parameters and the `gen` tools. |

## Source layout

```text
crates/thrum-gen/                facade: GenSpec, Generator, Generated, parameters
crates/thrum-gen-bridge/         generated creature to Thrum mesh and skeleton
crates/thrum-gen-perform-bridge/ vendored performer behind Thrum's motor contract
crates/thrum-gen-core/           shared contracts
crates/thrum-gen-genetics/       genome sampling and inheritance
crates/thrum-gen-development/    events and development state
crates/thrum-gen-design/         design IR, profiles, revisions, critique
crates/thrum-gen-anatomy/        anatomy compiler and construction library
crates/thrum-gen-rig/            rig, skin, articulation, solver
crates/thrum-gen-mesh/           mesh synthesis and validation
crates/thrum-gen-material/       materials, shading, baking
crates/thrum-gen-animation/      procedural animation
crates/thrum-gen-locomotion/     locomotion planning
crates/thrum-gen-motion/         motion IR, templates, repertoire
crates/thrum-gen-deform/         deformation
crates/thrum-gen-perform/        performance evaluation
crates/thrum-gen-behaviour/      performer and stage runtimes
crates/thrum-gen-intent/         intent vocabulary
crates/thrum-gen-graph/          performance graph
crates/thrum-gen-relate/         relationships
crates/thrum-gen-observe/        observation and critique
crates/thrum-gen-mind-demo/      demonstration creature mind
crates/thrum-gen-runtime/        command service and orchestration
crates/thrum-gen-export/         GLB and interchange package
crates/thrum-gen-render/         wgpu renderer with headless capture
crates/thrum-gen-cli/            the thrum-gen binary
crates/thrum-gen-studio/         interactive inspector
assets/gen/species/              species definitions
assets/gen/profiles/             art profile (storybook)
assets/gen/art/                  art-direction values (default)
assets/gen/graph/                motion graphs and motion templates
assets/gen/repertoire/           the creature repertoire and its templates
assets/gen/events/               event files
assets/gen/creatures/            creature documents
assets/gen/reference/            reference images and landmarks
assets/gen/schemas/              JSON Schemas for the contracts
```
