# Generation integration: how Thrum uses the vendored generator

A creature definition can take its anatomy, surface, textures and rig from the generator instead of from morphology parts. The generator is vendored as the `thrum-gen-*` crates. Thrum reaches it through the facade crate `crates/thrum-gen`, and converts its output to Thrum's own types in `crates/thrum-gen-bridge`. This document follows one generated creature from its definition to the screen, lists the `gen.*` parameters and the `gen` tools, and records which vendored crates Thrum calls.

The generator's geometry is for the anatomy, mesh, rig and skin. Thrum's simulation, motor, mind and renderer are unchanged; they receive a skeleton and a skinned mesh in Thrum's types.

## Layers

| Crate | Role | Called by Thrum |
|---|---|---|
| `crates/thrum-gen` | Facade: `GenSpec`, `Generator`, `Generated`, `GenParam`, `set_param`. Re-exports `CreatureDocument`, `MeshData`, `RigData`, `AnatomyGraph`, `BakedTextures`, `Diagnostic`. | `thrum-sim`, `thrum-tools` |
| `crates/thrum-gen-bridge` | Converts an anatomy graph, mesh and rig into Thrum's `SkinnedMesh`, `Skeleton` and `FaceControls`. | `thrum-sim`, `thrum-tools` |
| `crates/thrum-gen-core` | Shared types: `TextureImage`, `BakedTextures`, `FurParams`, `MeshQuality`, `Diagnostic`. | `thrum-gen` facade, `thrum-sim`, `thrum-tools`, `thrum-gen-bridge` |
| `crates/thrum-gen-runtime` | The generator's command service (`execute`, `CommandRequest`, `Session`). | `thrum-tools` (the `gen` family) |
| `crates/thrum-gen-perform-bridge` | Runs the vendored performer behind Thrum's motor contract. | None (see below) |

## Data flow: from a `generator` section to a moving creature

Each step names the function that performs it.

1. **The definition.** A creature file may carry a `generator` object. `creatures/tansy.json` lines 559-563 has `"species": "assets/gen/species/quadruped.json"`, `"seed": 42` and `"document": "assets/gen/creatures/dog-42.creature.json"`.

2. **Parsing.** `CreatureDef` has `generator: Option<GeneratorDef>` (`crates/thrum-core/src/def.rs:28-31`). `GeneratorDef` is defined at `crates/thrum-core/src/def.rs:38-65`. A file is read with `serde_json::from_str::<CreatureDef>` in `Session::load_creature_file` (`crates/thrum-tools/src/session.rs:440`), and an inline definition in `creature.create` is parsed at `crates/thrum-tools/src/tools_creature.rs:334`.

3. **Building the creature.** `World::add_creature` (`crates/thrum-sim/src/world.rs:133`) calls `Creature::new_in(def, pos, yaw, &self.asset_root)` (`crates/thrum-sim/src/creature.rs:181`). The asset root defaults to the process working directory (`crates/thrum-sim/src/generated.rs:17-19`).

4. **Branch on generator.** `Creature::new_in` runs `validate_def`, then calls `generated::create` when `def.generator` is set (`creature.rs:184-190`). Otherwise it builds the part-based surface (`CreatureAssets::build`).

5. **Spec conversion.** `generated::create` (`crates/thrum-sim/src/generated.rs:85-93`) calls `to_spec` (`generated.rs:44-57`). `to_spec` serialises the `GeneratorDef`, drops `document` and null fields, deserialises the rest into `thrum_gen::GenSpec`, and reads the saved document from `root.join(path)` into `spec.document`.

6. **Generation.** `Generator::new(root)` (`crates/thrum-gen/src/generator.rs:113`) and `generator.generate(&spec)` (`generator.rs:147`) run `build` (`generator.rs:164`).

7. **The document.** `Generator::document` (`generator.rs:126-144`) starts from `spec.document` when present (lines 128-129). Otherwise it loads the species with `load_species` (`generator.rs:290-298`) and calls `creature::generate` (`crates/thrum-gen/src/creature.rs:194`). Then it applies events (`generator.rs:135-137`), the design profile (`generator.rs:138-141`) and the parameter overrides (`generator.rs:142`, `params::apply_overrides` at `crates/thrum-gen/src/params.rs:104-131`).

8. **Stage hashes.** `geometry_hash` and `material_hash` (`generator.rs:322-339`) produce `StageHashes` (`generator.rs:40-45`). A change that alters only the material re-runs only the texture stage.

9. **Geometry.** `build_geometry` (`generator.rs:367-398`) compiles the anatomy graph with `design::compile`, then calls `thrum_gen_mesh::synthesize_mesh_with_stats` (`generator.rs:380`), `thrum_gen_rig::build_rig` (`generator.rs:384`) and `thrum_gen_rig::skin_mesh` with four influences per vertex (`generator.rs:388`, `SKIN_INFLUENCES` at line 33).

10. **Textures.** `build_textures` (`generator.rs:400`) calls `thrum_gen_material::bake_textures_stats` (`generator.rs:410`). The fur map is baked in `crates/thrum-gen-material/src/bake.rs:1006-1007`.

11. **Result.** `Generated` (`generator.rs:49-62`) holds the document, anatomy graph, mesh, rig, `textures: BakedTextures`, diagnostics, timings and hashes.

12. **Bridging.** `assets_from` (`generated.rs:60-81`) calls `thrum_gen_bridge::bridge(&generated.graph, &generated.mesh, &generated.rig)` (`generated.rs:61`). The bridge is `crates/thrum-gen-bridge/src/lib.rs:91-111`. It builds the skeleton with `bridge_skeleton` (`crates/thrum-gen-bridge/src/skeleton.rs:22-84`) and the skinned mesh with `bridge_mesh` (`crates/thrum-gen-bridge/src/mesh.rs:12-52`). It moves leg contacts to the lowest mesh vertex (`lib.rs:96-102`).

13. **Checks.** `assets_from` refuses more than 128 bones (`generated.rs:63-65`), runs `thrum_rig::check_binding` (`generated.rs:66`) and builds a `thrum_motor::MotorRig` (`generated.rs:67`).

14. **Assets.** `assets_from` returns `CreatureAssets` (`generated.rs:70-80`) with the bridged mesh and skeleton, `textures: Some(...)` (line 77), `face: Some(bridged.face)` (line 78) and `gen_diagnostics` (line 79).

15. **Simulation.** `Creature` keeps `assets`, `textures`, `face` and `gen_diagnostics` (`crates/thrum-sim/src/creature.rs:21-37`). The motor is built from the bridged skeleton, `Motor::new(&assets.skeleton, ...)` (`creature.rs:192`), and the mind from the definition (`creature.rs:191`). The per-tick pose is Thrum's motor output, and skin matrices come from `Creature::skin_matrices` (`creature.rs:223-225`).

16. **Rendering.** The view sync uploads the mesh with `renderer.upload_creature` (`crates/thrum-tools/src/view.rs:82`, function starting at `view.rs:75`), then the textures with `renderer.set_textures` (`view.rs:89`), converted by `textures_of` (`view.rs:59-73`). Joint matrices come from `c.skin_matrices()` (`view.rs:118`). The renderer's `upload_creature` is at `crates/thrum-render/src/renderer.rs:711`, and `set_textures` at `renderer.rs:743`. The candidate preview path is `crates/thrum-tools/src/session.rs:387-388`.

## Editing a generated creature

A generator parameter is changed through the same transactional path as any other parameter.

1. `creature.set_param` (`crates/thrum-tools/src/tools_creature.rs:353-362`) calls `World::set_param` (`crates/thrum-sim/src/world.rs:210`).
2. `Creature::set_param` (`creature.rs:583`) sends a path starting with `gen.` to `gen_def_with_param` (`creature.rs:584-586`).
3. `gen_def_with_param` (`creature.rs:561-570`) strips the `gen.` prefix, reads the spec from the definition, and calls `thrum_gen::set_param` (`creature.rs:567`), which checks the path and bounds (`crates/thrum-gen/src/params.rs:181-189`). The override is stored in `GeneratorDef.overrides`.
4. `apply_def` then calls `apply_generated` (`creature.rs:232-233`, function at `creature.rs:299`).
5. `generated::stage` (`generated.rs:97-120`) regenerates from the cached `Generated`. It reports which stages changed through the content hashes.
6. `install_generated` (`creature.rs:341`) replaces the geometry only when the geometry hash changed. A texture-only change swaps only the textures (`creature.rs:354-356`).
7. `gen_generated` (`creature.rs:409-411`) keeps the new `Generated` as the base for the next regeneration.

Listing: `creature.params` (`tools_creature.rs:204`) reads `Creature::param_infos` (`creature.rs:574-580`), which calls `generated::param_infos` (`generated.rs:159-181`). Each entry is prefixed `gen.` and carries `value`, `min`, `max`, `default` and `explicit`.

Replays of recorded edits reapply generator overrides at `crates/thrum-sim/src/world.rs:568-572`.

## The `gen.*` parameter paths

`thrum_gen::set_param` and `thrum_gen::Generator::params` accept two groups (`crates/thrum-gen/src/params.rs:1-5`). In Thrum a parameter is addressed as `gen.<path>`. Bounds are checked before anything changes (`params.rs:69-75`).

| Path | Type | Range | Default | Effect |
|---|---|---|---|---|
| `gen.genome.<trait>` | `f64` | The trait's `min` and `max` in the species file. For `quadruped.json` the 25 traits are `body_size`, `body_length`, `girth`, `muscularity`, `leg_length`, `foot_size`, `neck_length`, `head_size`, `muzzle_length`, `eye_size`, `ear_size`, `ear_droop`, `tail_length`, `tail_bush`, `horn_potential`, `horn_curve`, `mane_potential`, `coat_thickness`, `marking_intensity`, `boldness`, `energy`, `curiosity`, `cold_response`, `aquatic_response`, `athletic_response` (`assets/gen/species/quadruped.json:9-33`). Most are 0..1; the three `*_response` traits are 0.4..1.6. | The species-sampled value, without overrides (`generated.rs:159-170`). | Changes the genome. Development is replayed and the creature refreshed (`params.rs:114-124`). Affects geometry. |
| `gen.material.<scalar>` | `f64` | 0..1 | The material descriptor's value. | `countershade`, `roughness`, `metallic`, `coat`, `greying`, `sheen` (`params.rs:37`). Affects material only. |
| `gen.material.<colour>.<r\|g\|b>` | `f64` | 0..1 | The material descriptor's channel. | `<colour>` is `base`, `belly`, `accent`, `feature` or `eye` (`params.rs:38-39`). Affects material only. |

Any other path returns `UnknownParam` (`params.rs:57-67`). A value outside the range returns `OutOfBounds`. The genome bounds come from the species file, so the set of `genome.*` paths depends on the species.

## The `gen` tools

Registered in `crates/thrum-tools/src/tools_gen.rs:247-351` and included by `crates/thrum-tools/src/lib.rs:31`. The `gen.*` tools use a runtime session created on first use with species under `assets/gen/species` and art under `assets/gen/art` (`tools_gen.rs:22-29`). Relative paths in `creature`, `a`, `b`, `input`, `out` and `out_dir` are resolved by `resolve_paths` (`tools_gen.rs:61-83`); `mem:` and `live:` handles pass through.

| Tool | Runtime command | Parameters |
|---|---|---|
| `gen.schema` | `schema` | `command`: optional string |
| `gen.command` | the `name` given | `name`: string; `params`: JSON object, optional |
| `gen.generate` | `generate` | `species`: string; `seed`: optional u64; `out`: optional string |
| `gen.inspect` | `inspect` | `creature`: string; `section`: optional string |
| `gen.explain` | `explain` | `creature`: string; `param`: string |
| `gen.timeline` | `timeline` | `creature`: string |
| `gen.compare` | `compare` | `a`: string; `b`: string |
| `gen.replay` | `replay` | `creature`: string; `verify`, `geometry`: optional bool; `out`: optional string |
| `gen.rewind` | `rewind` | `creature`: string; `tick`: u64; `out`: optional string |
| `gen.branch` | `branch` | `creature`: string; `label`: string; `at_tick`: optional u64; `out`: optional string |
| `gen.advance` | `advance` | `creature`: string; `ticks`: optional u64; `out`: optional string; `allow_reorder`: optional bool |
| `gen.event_append` | `event.apply` | `creature`: string; `input`: optional string; `events`: optional JSON; `allow_reorder`: optional bool; `out`: optional string |
| `gen.species_list` | `species.list` | none |
| `gen.reset` | none (Thrum drops the runtime session) | none |

`gen.command` and every typed tool go through `dispatch` (`tools_gen.rs:40-57`), which calls the runtime's `execute`. Runtime errors are returned with their `code`, `message` and `data`.

## Textures and fur

The textures and the fur are produced by the vendored code and drawn by Thrum's renderer. The renderer has no `thrum-gen-*` dependency.

- **Production.** `thrum_gen_material::bake_textures_stats` (`crates/thrum-gen/src/generator.rs:410`) bakes `BakedTextures` (`crates/thrum-gen-core/src/artifact.rs`, struct near line 465): `base_color`, `metallic_roughness`, `normal`, `fur`, and `fur_params` (`FurParams`: `max_length`, `strand_spacing`, `uv_metres`, `tip_lighten`). The fur map is baked in `crates/thrum-gen-material/src/bake.rs:1006-1007`.
- **What the fur is built from.** `crates/thrum-gen-material/src/fur.rs:1-9`: the fur map holds per-texel fur length, strand density, droop and clumping over the mesh's UV layout. Lengths come from the semantic parts and from the surface's facing. Bare parts and hard tissues get zero. Each default can be overridden with art keys `fur.*`.
- **Conversion.** `textures_of` (`crates/thrum-tools/src/view.rs:59-73`) converts each `thrum_gen_core::TextureImage` into a `thrum_render::TextureData` and builds a `thrum_render::CreatureTextures`. This is the only place those two types meet.
- **Renderer types.** `CreatureTextures` (`crates/thrum-render/src/scene.rs:178-196`) is Thrum's own struct and has no generator type in it.
- **Drawing.** `set_textures` (`crates/thrum-render/src/renderer.rs:743`) builds the bind group. The fur uniform takes `[max_length, cells, tip, FUR_SHELLS]` (`renderer.rs:778`). `FUR_SHELLS` is 16 (`renderer.rs:20`). `draw_fur` (`renderer.rs:1030-1045`) draws the creature mesh instanced once per shell. The shader is Thrum's `assets/shaders/scene.wgsl`, with `vs_fur` at line 502 and `fs_fur` at line 555.
- **Not used.** The vendored renderer `crates/thrum-gen-render` has its own `mesh.wgsl` with `vs_fur` and `fs_fur`. No crate outside `crates/thrum-gen-*` depends on it.

A part-based creature has no textures (`crates/thrum-sim/src/creature.rs:106-107`), and the renderer uses white base colour and no fur (`renderer.rs:409`).

## Vendored crates Thrum calls

Search: `grep -rn "thrum_gen\|thrum-gen" crates --include=*.rs --include=*.toml`, excluding `crates/thrum-gen-*`.

Direct calls from Thrum crates:

| Crate | Called from |
|---|---|
| `thrum-gen` (facade) | `crates/thrum-sim` (`generated.rs`, `creature.rs`), `crates/thrum-tools` (`examples/gen_dog.rs`) |
| `thrum-gen-bridge` | `crates/thrum-sim` (`generated.rs:61`, `creature.rs:35`), `crates/thrum-tools` (`examples/gen_dog.rs`) |
| `thrum-gen-core` | `crates/thrum-sim/src/creature.rs:33,37`, `crates/thrum-tools/src/view.rs:62`, `crates/thrum-tools/examples/gen_dog.rs:10` |
| `thrum-gen-runtime` | `crates/thrum-tools/src/tools_gen.rs:11` |

The facade `crates/thrum-gen` depends on `thrum-gen-core`, `thrum-gen-genetics`, `thrum-gen-development`, `thrum-gen-design`, `thrum-gen-anatomy`, `thrum-gen-mesh`, `thrum-gen-rig` and `thrum-gen-material` (`crates/thrum-gen/Cargo.toml:9-16`). Those are reached from Thrum only through the facade.

Vendored but not called by any crate outside `crates/thrum-gen-*` and the facade: `thrum-gen-animation`, `thrum-gen-behaviour`, `thrum-gen-cli`, `thrum-gen-deform`, `thrum-gen-export`, `thrum-gen-graph`, `thrum-gen-intent`, `thrum-gen-locomotion`, `thrum-gen-mind-demo`, `thrum-gen-motion`, `thrum-gen-observe`, `thrum-gen-perform`, `thrum-gen-perform-bridge`, `thrum-gen-relate`, `thrum-gen-render`, `thrum-gen-studio`.

`thrum-gen-perform-bridge` is listed in the root `Cargo.toml` at line 51 as a workspace path dependency. No Rust file outside `crates/thrum-gen-*` references it.

## Gaps visible in the code

- `GeneratorDef.species` is a required field (`crates/thrum-core/src/def.rs:41`). When `document` is present, `Generator::document` ignores `spec.species` (`crates/thrum-gen/src/generator.rs:128-133`). `tansy.json` sets both.
- The `affects` value of each `GenParam` is not carried into the `ParamInfo` that Thrum lists (`crates/thrum-sim/src/generated.rs:166-178`).
- `Bridged.notes` is not copied into `CreatureAssets` (`generated.rs:70-80`). `Bridged.bone_ids` is read only inside `crates/thrum-gen-bridge`.
- `CreatureAssets.face` is set (`generated.rs:78`), but no crate outside `thrum-gen-*` reads it after that. The motor builds its own face list from the skeleton.
- `CreatureAssets.gen_diagnostics` is set (`generated.rs:79`, and at `creature.rs:356`). No tool in `crates/thrum-tools` reads it.
- Generated creatures have no decals (`generated.rs:74`) and default mesh stats (`generated.rs:75`).
- `creature.rebuild` and `creature.regenerate_rig` are refused for generated creatures (`creature.rs:651-653`, `creature.rs:673-675`). Morphology `parts` are neither used nor validated (`crates/thrum-core/src/def.rs:28-29`, `def.rs:622-623`).
- The bridge flattens joint limits to one swing cone and one twist range, using the larger side of each asymmetric range (`crates/thrum-gen-bridge/src/skeleton.rs:65-66`, `joint_limit` at `skeleton.rs:161-166`).
- The bridge sets vertex colours to white with roughness 0.8, and does not carry per-vertex tissue, material zones, flow, morph targets or named vertex groups (`crates/thrum-gen-bridge/src/lib.rs:105-109`).
- The vendored performer is not called. `crates/thrum-gen-perform-bridge` defines `Performer::new`, `step` and `state` (`crates/thrum-gen-perform-bridge/src/performer.rs:143`, `175`, `286`). Its mapping ignores `speed`, `face_focus`, `focus_id`, `crouch`, `lean`, `head_height`, `ears`, `tail`, `tail_wag` and `attention` (`crates/thrum-gen-perform-bridge/src/mapping.rs:17-18`).

## Source files

Thrum side:

- `crates/thrum-gen/src/lib.rs`, `creature.rs`, `design.rs`, `generator.rs`, `params.rs`, `spec.rs`
- `crates/thrum-gen/tests/params.rs`, `regenerate.rs`, `fixture.rs`, `generate.rs`, `species.rs`, `common/mod.rs` (the intended use of `set_param`, `GenSpec` and `Generator`)
- `crates/thrum-gen-bridge/src/lib.rs`, `mesh.rs`, `skeleton.rs`
- `crates/thrum-gen-perform-bridge/src/lib.rs`, `mapping.rs`, `performer.rs`
- `crates/thrum-core/src/def.rs`
- `crates/thrum-sim/src/generated.rs`, `creature.rs`, `world.rs`
- `crates/thrum-tools/src/tools_gen.rs`, `tools_creature.rs`, `session.rs`, `view.rs`, `lib.rs`, `examples/gen_dog.rs`
- `crates/thrum-render/src/renderer.rs`, `scene.rs`
- `assets/shaders/scene.wgsl`
- `creatures/tansy.json`, `assets/gen/species/quadruped.json`

Vendored generator:

- `crates/thrum-gen-core/src/artifact.rs` (`BakedTextures`, `FurParams`, `MeshQuality`)
- `crates/thrum-gen-material/src/fur.rs`, `bake.rs`

## Wired into Thrum

Thrum calls these vendored crates directly: `thrum-gen` (facade), `thrum-gen-bridge`, `thrum-gen-core` and `thrum-gen-runtime`. The facade reaches `thrum-gen-core`, `-genetics`, `-development`, `-design`, `-anatomy`, `-mesh`, `-rig` and `-material`.

`thrum-gen-perform-bridge` is a workspace member (root `Cargo.toml` line 51) that no Thrum crate calls. The crates in the "not called" list above are reached neither directly by a Thrum crate nor through the facade.

Generated creatures enter Thrum through `World::add_creature` and `creature.set_param` with the `gen.` prefix. They reach the renderer through `upload_creature` and `set_textures`, with textures converted in `crates/thrum-tools/src/view.rs`.
