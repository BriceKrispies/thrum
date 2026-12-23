# Agent working instructions

These are working instructions for agents editing or using this repository. The human-facing overview is [README.md](README.md). The design is in [docs/architecture.md](docs/architecture.md), the definition format in [docs/creature-format.md](docs/creature-format.md), and a worked iteration in [docs/agent-loop.md](docs/agent-loop.md). The tool catalogue is [docs/api.md](docs/api.md), generated from the code.

## What the repository is

Thrum is a Rust system that synthesises creatures. One JSON definition per creature is the source of truth. Geometry, skeleton, paint, a deterministic mind and a kinematic motor controller are derived from it. A fixed-timestep simulation runs the creature. A Vulkan renderer draws it. Every operation is a tool in `crates/thrum-tools`, and the headless CLI, the JSON-RPC server and the native studio all call the same tools.

Build products are `target\debug\thrum.exe` (the headless command) and `target\debug\thrum-studio.exe` (the studio).

## Build

```
cargo build -p thrum-cli -p thrum-studio
```

The toolchain is pinned in `rust-toolchain.toml`. Thrum needs a Vulkan adapter at run time; there is no fallback backend.

## Launch the studio and the headless server

Studio, with the JSON-RPC server on the default port 7878 and the event stream on 7879:

```
target\debug\thrum-studio.exe --load creatures\tansy.json
```

Use `--no-server` to disable the server. `--paused` starts with the simulation stopped, and `--restore <file>` loads a snapshot first.

Headless server:

```
target\debug\thrum.exe --load creatures\tansy.json serve --port 7878 --run
```

`--run` starts the simulation running. Without it the simulation advances only when told to.

Talk to a running server with `--url`:

```
target\debug\thrum.exe --url http://127.0.0.1:7878/rpc call creature.inspect "{\"creature\":\"tansy\"}"
```

Important: a `thrum call` or `thrum run` without `--url` creates a new session each time, so nothing carries over between invocations. For a sequence of dependent steps, either put them in one script (`thrum run file.json`) or use a running server.

## The observe-modify-validate loop

Work in this order and keep each step's evidence.

| Stage | Tools | Purpose |
|---|---|---|
| Inspect | `creature.inspect`, `creature.params` (with `prefix`), `creature.state`, `creature.skeleton`, `creature.constraints`, `creature.history`, `creature.definition` | Read the anatomy, parameter bounds, live mind and motor state, and issues before changing anything. |
| Modify | `creature.set_param`, `creature.set_params`, `creature.modify_part`, `creature.set_material`, `creature.set_definition`, `revision.undo`, `revision.redo`, `revision.checkout` | Change one bounded parameter, several atomically, the structure, or colours only. Every change is a revision. |
| Simulate | `sim.step`, `sim.inject`, `sim.trace`, `sim.reset` | Advance time, inject stimuli, and read the causal trace. |
| Render | `render.frame`, `render.views`, `render.sequence`, `render.contact_sheet`, `render.turntable` | Produce PNG evidence. |
| Compare | `sim.store_run`, `sim.compare_runs`, `sim.record_start`, `sim.record_stop`, `sim.replay`, `reference.evaluate`, `reference.compare_revisions` | Compare behaviour across runs, or a rendered creature with reference images. |
| Diagnose | `diag.validation`, `revision.rejected`, `diag.dependencies`, `diag.hot_reload`, `diag.shader_errors`, `diag.logs`, `diag.perf`, `diag.tool_history`, `diag.bundle` | Find out why an edit was refused, what it rebuilt, and what failed. |
| Refine | (back to Modify) | Choose the next change from the evidence. |

Example, a single edit and render against a running server:

```
thrum --url http://127.0.0.1:7878/rpc call creature.set_param "{\"creature\":\"tansy\",\"path\":\"ear.length\",\"value\":0.12}"
thrum --url http://127.0.0.1:7878/rpc call render.views "{\"creature\":\"tansy\",\"dir\":\"iter1/views\"}"
```

A complete in-process iteration (inspect, modify, simulate, render, compare, diagnose) is in [docs/agent-loop.md](docs/agent-loop.md). Use `scripts/*.json` as further examples; `scripts/look.json` and `scripts/explain.json` are short ones.

Tool ids and parameter names must come from [docs/api.md](docs/api.md). `thrum tools --family <name>` prints the catalogue for one family, and `tools.list` returns the parameter schemas.

## Look at results

Rendered PNGs and contact sheets are evidence. Open them and look at them before deciding a change worked. A numeric score is not a substitute for a rendered view of the creature's pose, and the evaluation scores are proxies (see below).

`render.views` writes five named views and a labelled `contact.png`. `render.sequence` writes frames and a contact sheet of the motion. `render.contact_sheet` tiles existing PNGs.

The studio's `--screenshot <file.png>` renders the whole window after `--frames` frames (default 90), writes the PNG, prints `THRUM_SCREENSHOT <path>` and exits. Use it to check the studio's own layout, not the creature.

## Quality checks

For a single change, run the cheap checks only:

```
cargo check --workspace
cargo fmt --all
```

Run the test suites once on the combined change, with at most two build jobs and two test threads:

```
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 cargo test --workspace
```

In PowerShell, set `$env:CARGO_BUILD_JOBS = "2"` and `$env:RUST_TEST_THREADS = "2"` first.

Behaviour and motion regressions are checked by the evaluation scenarios:

```
target\debug\thrum.exe eval
target\debug\thrum.exe eval --scenario object_approach --baseline none
target\debug\thrum.exe eval --baseline set
```

`--baseline compare` (the default) compares with the stored baseline. `set` stores the current run as the new baseline and `none` skips the comparison. The command exits with status 2 when a scenario fails or a regression is reported. The built-in scenarios are `idle_empty`, `stimulus_side`, `object_approach`, `creature_enters_view`, `cautious_approach`, `uneven_terrain_walk`, `walk_to_attention`, `curiosity_to_avoidance`, `repeated_stimuli` and `personality_contrast`.

`thrum demo` runs the twenty-step end-to-end path, from loading a creature through a Blender round trip. Blender steps report `UNVERIFIED` when no Blender executable is available. `thrum demo --studio` launches the studio and drives it over JSON-RPC.

## Conventions

Coordinates and units (from `crates/thrum-core/src/lib.rs`): right-handed, +Y up, +Z forward, and +X is the creature's left. A creature at yaw 0 faces +Z. Lengths are metres, times are seconds and angles are radians, except parameter names that end in `_deg`. The fixed timestep is 1/60 s; `TICKS_PER_SECOND` is 60.

Determinism rules for simulation code (`thrum-core`, `thrum-mind`, `thrum-motor`, `thrum-morph`, `thrum-rig`, `thrum-sim`):

* No wall-clock time or OS randomness influences state. Timers exist only to report build and frame timings.
* Randomness comes from `thrum_core::rng::Rng` (PCG32), forked from the creature seed with a label, for example `Rng::fork(def.seed, "mind")`.
* Use `BTreeMap` or `BTreeSet` whenever iteration order can reach output or state.
* State hashes compare float bit patterns. Any change that alters a state field must keep recordings and replays consistent (`sim.replay` without overrides must reproduce the hashes).

Tools:

* Every user-visible operation is a tool in `crates/thrum-tools` (`tools_creature.rs`, `tools_sim.rs`, `tools_render.rs`, `tools_reference.rs`, `tools_asset.rs`, `tools_diag.rs`). It is declared with the `tool!` macro, with a parameter struct that derives `schemars::JsonSchema`, and registered in `registry()`.
* Callers reach a tool only through `Session::call`. Studio buttons, CLI subcommands and the server must not run their own code paths for the same operation.

Definition edits:

* Change a creature only through `World::apply_def`, `World::set_param`, `Creature::apply_def` or `Creature::set_param`. These validate the candidate, record a revision and invalidate the dependent artifacts. Do not assign `creature.def` directly.
* A morphology edit rebuilds the full surface, skeleton, weights, paint and motor rig. A material edit only repaints. A behaviour edit only replaces the policy. Use the narrowest change that does the job.

Shaders: the scene and post shaders are `assets/shaders/scene.wgsl` and `assets/shaders/post.wgsl`. They are compiled in with `include_str!`. To change them at run time, call `shader.reload` with `scene_path` or `post_path`, or watch the file with `watch.add` and kind `shader`. Nothing watches `assets/shaders` by default. An invalid shader leaves the previous pipelines running, and the error is available from `diag.shader_errors`.

Tool catalogue: after changing or adding a tool, regenerate the documentation from the repository root:

```
target\debug\thrum.exe tools --write-docs docs
```

This writes `docs/api.json` and `docs/api.md`. Do not edit those two files by hand.

## Pitfalls visible in the code

* Vulkan is required. `Gpu::with_instance` returns `WrongBackend` for any other adapter, and `diag.adapter` reports the backend in use.
* Mesh cell size limits how thin a part may be. `morphology.cell_size` must be in [0.002, 0.03]. An ankle, wrist or tail tip whose radius is below 1.3 cells, or an ear whose thickness is below 1.25 cells, is an error (`part.too_thin`) and the edit is refused.
* Reference comparisons use the rest pose. `reference.evaluate` places the creature at the origin in its rest pose, so the comparison does not include motion.
* An imported GLB overrides the procedural surface. It stays in place until `creature.rebuild` or `asset.clear_override` discards it. A morphology edit also discards it.
* A `creature.create` with `path` watches the file by default, so an external edit reloads the creature. Pass `"watch": false` for a one-off load.
* A skeleton with more than 128 bones is refused, because the renderer skins at most 128 joints. The renderer also draws at most four eyes and 24 decals per creature, and silently ignores the rest.
* Joint limits are measured (`limit_excess` in `creature.state`) and not enforced. Check the value rather than assuming the limits hold.
* Evaluation and reference-fit scores measure proxies: motion defects, and image agreement. They do not measure whether a creature looks alive.
* `thrum dev` (snapshot, rebuild, relaunch with restored state) is implemented but its relaunch loop has not been exercised; see `docs/STATUS.md`.
* `sim.reset` pauses the simulation. Call `sim.start` or `sim.step` to continue.
