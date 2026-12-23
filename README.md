# Thrum

Thrum is a Rust engine for characters and creatures: characters with artist-made bodies and animation that can take any part in a scene, and creatures grown from code. The rest of this page is about the creatures. A creature is one JSON definition. From it Thrum derives a procedural body (an implicit-surface mesh, a skeleton, skin weights and paint), a deterministic mind (perception, internal state and a behaviour policy written as an expression graph) and a motor controller that composes continuous movement without animation clips. A fixed-timestep simulation runs the creature in a small world, a Vulkan renderer draws it, and one tool registry exposes every operation to the native studio, the headless `thrum` command and a JSON-RPC server. Creatures can be exported as glTF, round-tripped through Blender, and compared with reference images.

## Requirements

* Windows, x86_64, with the MSVC Rust toolchain. The pinned toolchain is in `rust-toolchain.toml` (`1.96.0-x86_64-pc-windows-msvc`).
* A GPU and driver with a Vulkan adapter. Thrum requests the Vulkan backend only and refuses to run on any other.
* Blender is optional. It is needed only for the Blender tools (`blender.*`) and the Blender steps of `thrum demo`.

## Build

```
cargo build -p thrum-cli -p thrum-studio
```

This produces `target\debug\thrum.exe` and `target\debug\thrum-studio.exe`. Build both: `thrum demo --studio` looks for `thrum-studio.exe` next to `thrum.exe`.

## Run

The studio opens a window with a creature loaded and starts the JSON-RPC server on `127.0.0.1:7878` (the event stream is on 7879):

```
target\debug\thrum-studio.exe --load creatures\tansy.json
```

The end-to-end demonstration runs headless, in twenty steps, and writes its output under `out\demo`:

```
target\debug\thrum.exe demo
```

The headless command has these subcommands. Global options (`--root` for the repository root, default `.`; `--out` for output, default `out`; `--url` to talk to a running server; `--load` for creature files, repeatable) go before the subcommand.

| Command | Purpose |
|---|---|
| `thrum call <tool-id> [params-json]` | Run one tool and print its result. Runs in a new session unless `--url` is given. |
| `thrum run <script.json>` | Run a JSON array of `{"method", "params"}` calls in one session. |
| `thrum serve [--port 7878] [--run] [--restore FILE]` | Run the JSON-RPC server headless. `--run` starts the simulation. |
| `thrum tools [--family NAME] [--write-docs DIR]` | List the tool catalogue, or write `api.json` and `api.md` into `DIR`. |
| `thrum eval [--scenario ID] [--baseline compare\|set\|none] [--capture]` | Run the evaluation scenarios and compare with the stored baseline. Exits with 2 on failure or regression. |
| `thrum bench [--ticks N] [--frames N]` | Measure simulation and render timings and write `bench.json`. |
| `thrum demo [--studio] [--blender PATH] [--port N]` | Run the end-to-end demonstration. |

`eval` and `bench` always run in-process. `thrum dev` watches the crate sources and, on a change, snapshots the running studio, rebuilds and relaunches it with the state restored (see `crates/thrum-cli/src/dev.rs`).

Studio options: `--root`, `--out`, `--load` (repeatable), `--port`, `--no-server`, `--restore`, `--script`, `--paused`, `--size WIDTHxHEIGHT`, `--screenshot FILE` (render the whole window after `--frames` frames, then exit).

Example, against a studio or `thrum serve` already running:

```
target\debug\thrum.exe --url http://127.0.0.1:7878/rpc call creature.inspect "{\"creature\":\"tansy\"}"
```

## In a browser

**[Play it: bricekrispies.github.io/thrum](https://bricekrispies.github.io/thrum/)** (needs WebGPU: Chrome on Android 12 or newer, Safari on iOS 26 or newer, or Chrome or Edge on a computer).

![The same moment in Moebius, woodcut and microvoxels](examples/looks.webp)

* **The yard**: walk, run, jump, roll and chain sword blows among people with errands of their own. Anyone can be given another body, another job, or be steered. The whole scene can be drawn in sixteen looks, from ink wash to microvoxels.
* **Animals**: fifteen by an artist, from a fox to a T. rex, each made one of a kind by code: other proportions with the same animation refitted to them (`crates/thrum-beast`), coats and markings, a nature. Throw it a ball, tell it what to do, and take it along to the yard.
* **Wardrobe**: dress a human and try every move.

What happens in the yard is decided in `crates/thrum-stage`, which knows nothing of drawing; `crates/thrum-web` shows it, with the looks in `assets/shaders`. `python scripts/web.py` builds the pages and serves them over HTTPS to devices on the local network. It needs the `wasm32-unknown-unknown` target, a `wasm-bindgen` matching `Cargo.lock`, and `openssl`. The bodies, clothes, props, animals and animations are by [Quaternius](https://quaternius.com) (CC0); `scripts/characters/prepare.py` and `animals.py` list the downloads and convert them. `scripts/characters/kit.py` makes a Blender file to start a character of your own from, and `own.py` puts it in the yard.

## Repository layout

Crates under `crates/`:

| Crate | Contents |
|---|---|
| `thrum-core` | Shared data model: creature definition, expression graphs, blueprint, skeleton, intents, world types, trace, camera, RNG, hashing. |
| `thrum-morph` | Anatomy resolution into a blueprint, implicit-surface meshing, procedural paint. |
| `thrum-rig` | Skeleton, skin weights, collision proxies, two-bone IK and joint limits derived from the blueprint. |
| `thrum-mind` | Deterministic perception, memory, appraisal, internal state, behaviour policy and motor intent. |
| `thrum-motor` | Kinematic motor controller: locomotion, feet, body, breathing, gaze, life signs. |
| `thrum-sim` | The live creature, the fixed-timestep world, the causal trace, recording and replay, snapshots. |
| `thrum-render` | wgpu renderer: shadow pass, multisampled HDR scene, tonemapping, diagnostic modes, headless capture. |
| `thrum-live` | Transactional revision store, artifact dependency graph, file watcher, reload log. |
| `thrum-reference` | Reference-image sets, silhouette and region metrics, camera registration, bounded fitting. |
| `thrum-gltf` | GLB export and import with a JSON sidecar. |
| `thrum-eval` | Scripted evaluation scenarios, motion metrics, scores, baselines. |
| `thrum-tools` | The tool registry, the session, the JSON-RPC server. |
| `thrum-cli` | The `thrum` command (binary). |
| `thrum-studio` | The `thrum-studio` native studio (binary). |

Top-level directories:

| Directory | Contents |
|---|---|
| `assets/shaders/` | `scene.wgsl` and `post.wgsl`, the WGSL shaders compiled into the renderer. |
| `blender/` | The Blender add-on, the shared Python library and the headless scripts. |
| `creatures/` | Demonstration creature definitions. |
| `scripts/` | Example run scripts for `thrum run`. |
| `docs/` | Documentation. `api.md` and `api.json` are generated by `thrum tools --write-docs docs`. |

## Demonstration creatures

* Tansy (`creatures/tansy.json`): a compact, round quadruped with leaf ears, large eyes and a curled tail. Its definition describes it as curious, moderately cautious and observant.
* Quill (`creatures/quill.json`): an upright, round biped with stout bird-like legs, small arms, a crest and a stubby tail. Its definition describes it as confident, excitable and sociable.

## Documentation

* [CLAUDE.md](CLAUDE.md): working instructions for agents: the loop, the quality checks, conventions and pitfalls.
* [docs/architecture.md](docs/architecture.md): how the system is built, the causal pipeline, the simulation, rendering, the tool layer, and known limitations.
* [docs/creature-format.md](docs/creature-format.md): the definition file, with every morphology and motor parameter, the behaviour vocabulary and the constraint issue codes.
* [docs/agent-loop.md](docs/agent-loop.md): one complete iteration as a script, with the JSON-RPC form, result and error shapes, rejected edits and determinism checks.
* [docs/api.md](docs/api.md) and [docs/api.json](docs/api.json): the generated tool catalogue.
* [docs/blender.md](docs/blender.md): the Blender integration.

## Licence

MIT, except the gait data in `crates/thrum-motor/data` (CC BY-NC 4.0). See [LICENSE](LICENSE).
