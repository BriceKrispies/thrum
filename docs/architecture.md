# Architecture

This document describes the system as it is implemented. Where a behaviour is an approximation or has a known limit, the text says so, and the [known limitations](#known-limitations) section collects them.

## Crate dependency graph

The workspace has fourteen crates under `crates/`. The edges below come from each crate's `[dependencies]` section (dev-dependencies are omitted).

```
thrum-core        no workspace dependencies: shared data model and small helpers
thrum-rig         -> core
thrum-morph       -> core
thrum-mind        -> core
thrum-motor       -> core, rig
thrum-live        -> core
thrum-gltf        -> core
thrum-reference   -> core
thrum-render      -> core
thrum-sim         -> core, morph, rig, mind, motor, live
thrum-eval        -> core, sim, motor
thrum-tools       -> core, morph, rig, mind, motor, sim, render, reference, gltf, live, eval
thrum-cli         -> core, sim, render, tools, live          (binary: thrum)
thrum-studio      -> core, sim, render, tools, reference, mind, motor   (binary: thrum-studio)
```

`thrum-core` holds plain data and deterministic helpers only. Algorithms live in the crates that use the data. The two binaries contain no simulation logic: each calls the tool layer.

## The creature representation

One creature is held in one place: `thrum_sim::Creature` (`crates/thrum-sim/src/creature.rs`). It links:

* `def: CreatureDef`: the live definition (`thrum-core/src/def.rs`), the only editable source.
* `assets: CreatureAssets`: derived data built from the definition: the `Blueprint`, the skinned `SkinnedMesh`, the `Skeleton`, decals, mesh statistics and eyelid colour.
* `mind: Mind`: the compiled behaviour policy plus `MindState` (`thrum-mind`).
* `motor: Motor`: the functional rig, the compiled motor program and `MotorState` (`thrum-motor`).
* `intent`, `feedback`, `frame`: the latest motor intent, body feedback to the mind, and the latest pose and diagnostics.
* `deps: DepGraph`: the artifact dependency graph and its invalidation log (`thrum-live`).
* `revisions: RevisionStore<CreatureDef>`: the linear history of definitions with undo and redo.
* `mesh_version`, `look_version`: counters the renderer compares to know when to re-upload geometry or colours.
* `override_source`: set when imported geometry replaces the procedural surface.

The derivation chain is:

```
CreatureDef.morphology --resolve--> Blueprint --build_surface--> SkinnedMesh (unpainted, unweighted)
                                         |                             |
                                         +--build_skeleton--> Skeleton +--bind--> skin weights
                                         |                             |
                                         +---------------------------- paint(def.materials) --> vertex colours
```

The `Blueprint` (`thrum-core/src/blueprint.rs`) is the shared intermediate: placed part instances, implicit primitives (`Prim` with a `Shape` and a `Layer`), the bone plan, chains, eyes, gloss (nose) plans, attachments and the constraint issues. The mesher, rig builder and exporter all read it, so part semantics survive each stage.

## Build stages and what an edit rebuilds

### Full build

`CreatureAssets::build` (`thrum-sim/src/creature.rs`) runs these stages, recording a time for each:

1. `thrum_morph::resolve`: definition to blueprint. Constraint issues are collected; any issue of severity `error` aborts the build with an `ApplyError`.
2. `thrum_morph::build_surface`: the body mesh (`mesh_body`) followed by the explicit eye and nose meshes (`mesh_features`).
3. `thrum_rig::build_skeleton`: the skeleton from the bone plan.
4. `thrum_rig::bind`: skin weights.
5. `thrum_rig::check_binding`: weights sum to one and every joint index exists. A skeleton with more than 128 bones is also refused, because the renderer skins at most 128 joints.
6. `CreatureAssets::repaint`: paint.

### Artifact graph

`thrum_live::creature_graph()` (`crates/thrum-live/src/deps.rs`) is the fixed graph of named artifacts. Sources are the six definition sections. Each derived artifact names what it is built from, and the insertion order is a valid build order:

| Node | Built from |
|---|---|
| `def.morphology`, `def.materials`, `def.personality`, `def.perception`, `def.behavior`, `def.motor` | sources |
| `blueprint` | `def.morphology` |
| `surface` | `blueprint` |
| `skeleton` | `blueprint` |
| `skin_weights` | `surface`, `blueprint` |
| `paint` | `surface`, `def.materials` |
| `look` | `blueprint`, `def.materials` |
| `gpu_mesh` | `skin_weights`, `paint` |
| `motor_rig` | `skeleton`, `def.motor` |
| `policy` | `def.behavior` |
| `mind_config` | `def.personality`, `def.perception` |

`Creature::apply_def` compares the candidate with the current definition section by section, invalidates the dependent nodes, and then acts on the dirty ones (`install` in `creature.rs`):

| Edit | Dirty artifacts | Work done |
|---|---|---|
| `morphology` (any structural or parameter change) | blueprint, surface, skeleton, skin_weights, paint, look, gpu_mesh, motor_rig | Full `CreatureAssets` rebuild. The imported geometry override is discarded. Motor rig is rebound to the new skeleton. |
| `materials` only | paint, look, gpu_mesh | Repaint. No geometry or rig work. |
| `motor` | motor_rig | Motor program replaced. |
| `behavior` | policy | Policy replaced. |
| `personality` or `perception` | mind_config | Personality and perception replaced in the mind. |

Colour edits therefore never touch the mesh or the rig, which is why `creature.set_material` is cheap. Renderers re-upload when `mesh_version` or `look_version` changes.

## Surface generation

The body is one implicit surface (`crates/thrum-morph/src/surface.rs`):

* Each `Prim` has a signed distance function. Body primitives are combined with a polynomial smooth minimum (`smin`) using the primitive's blend radius. Carve primitives are subtracted the same way.
* The field is sampled on a regular grid at `morphology.cell_size`. The grid is padded by a multiple of the cell size and by a quarter of the largest blend radius, because smooth blending bulges the surface outward.
* The grid is meshed with naive surface nets: one vertex per cell that straddles the surface, with quads across sign changes. The mesh is coarse wherever the grid is coarse, and the nets are not adaptive.
* Each vertex is projected onto the exact isosurface by three gradient steps on the field, then given the field gradient as its normal. Shading is therefore continuous across anatomical joins.
* Each vertex records the part instance that owns it (`vertex_part`) and the part-axis parameter (`vertex_u`). Paint and the rig use these labels; they are not recomputed from positions.
* Triangle winding is checked against the outward gradient and flipped if needed.
* Eyes and the nose pad are analytic ellipsoid meshes (`mesh_features`), tagged `KIND_EYE` and `KIND_GLOSS`, and rigid to their bones.

Procedural eye shading and decals are not geometry. The fragment shader (`assets/shaders/scene.wgsl`, `eye_surface` and the decal loop in `fs_main`) draws iris, pupil and eyelids from the eye's aux data, and draws decal strokes as distances in rest space.

`thrum_morph::paint` (`paint.rs`) fills vertex colours from the material definition. It reads only the mesh labels and the material, so it never changes geometry. Layers are applied in list order; a layer with a `parts` list applies only to those definition ids.

## Rig synthesis

`thrum_rig` (`crates/thrum-rig/src/lib.rs`) derives everything from the blueprint. Nothing is assigned by hand.

* Skeleton: the bone plan from the blueprint becomes `Bone`s with parent, rest transform, length, `BoneRole`, side, `JointLimit` (swing and twist, in radians) and owning part. Chains (`ChainKind`: spine, neck, leg, arm, tail, ear) group bones by function. Eye sockets and attachments (named points such as `nose_tip`, `crown` and `head_center`, used by reference projection) are carried over.
* Collision proxies: each body primitive with layer `Body` becomes a capsule (`Proxy`) on its bone.
* Skin weights (`bind`): each implicit primitive is rigid to one bone. A body vertex is influenced by the primitives near it that belong to its own part, its parent part or its child parts. Influence falls off as a Gaussian of distance with a spread tied to the blend radius and cell size. The four strongest bones are kept and normalised. A vertex with no influence follows its owner part's bone. Unrelated structures, such as two paws side by side, do not share weights.
* Limb solve: `solve_limb` is an analytic two-bone IK. It places the end joint at a target, bends the limb towards a pole vector, and reports whether the target was reachable and the extension ratio.
* Joint limits: `limit_excess` measures how far a local rotation exceeds a bone's swing or twist limit. The motor records that excess in `MotorDiag::limit_excess` and then clamps each forward-kinematic bone with `clamp_local` before its children are placed. Leg bones are positioned by IK so their feet stay planted; their excess is recorded but not clamped.

## The causal pipeline

Every creature runs the same chain each tick:

```
Stimulus -> Perception -> Internal State -> Intent -> Motor intent -> Motor control -> Movement -> Feedback
```

| Stage | Where | Types that carry it |
|---|---|---|
| Stimulus | `World::step`, step 1 (`thrum-sim/src/world.rs`) | `thrum_core::world::{Stimulus, StimulusKind}`; delivered as `thrum_core::intent::SenseEvent` (`Sound`, `Touch`, `Startle`). Object motion (step 2) is scripted. |
| Perception | `thrum-mind/src/sense.rs` | `Percept`, `PerceptClass` (`Object`, `Creature`, `Sound`), `MemoryEntry`. Sight uses the field of view, a view range scaled by light, line of sight against solid objects, and the near-sense radius. |
| Memory and appraisal | `sense.rs` (`update_memory`, `appraise`, `choose_focus`) | Familiarity grows while observed and decays otherwise; threat, interest, novelty and salience are derived from the percept and the personality. Focus changes only when another percept beats the current one by 0.15. |
| Internal state | `thrum-mind/src/dynamics.rs` | `MindState` fields: `arousal`, `fear`, `fatigue`, `mood`, `curiosity`, `attention`. Crossings of 0.5 (and recoveries below 0.47) are recorded as `state.*_high` and `state.*_low`. |
| Intent | `thrum-mind/src/policy.rs`, `thrum-mind/src/lib.rs` | The behaviour graph is evaluated over `INPUTS` (29 values). Each intent's utility is read; the active intent gets the hysteresis bonus; a switch needs `min_commit` seconds elapsed or a utility lead of `urgent_margin`. Emits `intent.change`. |
| Motor intent | `thrum-mind/src/motor.rs` (`build`) | `thrum_core::intent::MotorIntent`: move target, speed, standoff, posture targets, gaze focus, startle. Intent parameters from the graph override defaults per intent kind. |
| Motor control | `thrum-motor/src/motor.rs` (`Motor::tick`) | Consumes `MotorIntent`, returns `MotorOutput { root, pose, eyes, feedback, diag }`. |
| Movement | the pose and root transform | Skinned pose used for rendering and for the body position. |
| Feedback | `BodyFeedback` (`thrum-core/src/intent.rs`) | Position, heading, speed, eye position, head direction, `arrived`, `blocked`, `exertion`. The next mind tick reads it. Edges emit `feedback.arrived` and `feedback.blocked`. |

`World::step` runs the creatures in this order each tick: scheduled stimuli, scripted object motion, then for each creature the mind tick followed by the motor tick, then trace events are queued, a history sample is recorded and the tick counter advances. Creatures see each other's previous-tick positions.

### Trace

Each meaningful change is a `TraceEvent` (`thrum-core/src/trace.rs`): tick, creature, `Stage` (`stimulus`, `perception`, `state`, `intent`, `motor`, `movement`, `feedback`, `system`), a stable `kind` such as `intent.change`, a one-line summary, an optional `cause` and structured `data`. The world keeps the most recent 60,000 events. The studio and server stream events; the stream omits `motor.step` and `motor.plant`, which are numerous. `sim.trace` can include them with `include_steps`.

### Directives

A directive is a plain-language goal ("sneak up on the ball") that becomes a persistent `Drive`
(`thrum-core/src/directive.rs`). The stimulus `Direct` carries the resolved drive, so recordings
replay it exactly. In the mind (`thrum-mind/src/drive.rs`) a drive is preempted by a stronger reflex,
biases the policy's intent utilities, and sets the motor intent's kind, target, pace and manner
(`urgency`, `energy`, `stealth`) while in force. The drives are part of `MindState`, so they are in
the state hash and in snapshots. `docs/directives.md` documents the format, the lexicon and the tools.

## Motor controller

`crates/thrum-motor/src/motor.rs` has a module comment that is the authority on what the controller is:

> Everything is kinematic. Springs give follow-through and settling, but there are no forces, masses or contacts being solved: this is a physically informed approximation, not a physics simulation. Balance and momentum figures in `MotorDiag` are estimates.

The controller has no animation clips and no pose state machine. Each tick it advances these systems and composes one pose:

* Locomotion. Velocity and heading follow the intent under acceleration and turn-rate limits. A speed-dependent slow-down applies near the standoff. The turn is completed before full speed is used. Obstacles push the body out of their radius, and a move is reported `blocked` when progress stalls.
* Feet. Each leg has a rest foot position (home) under the current body heading. A foot that trails its home by more than a step length, or drifts sideways, is scheduled to step. At most one leg swings for creatures with two or fewer legs. With more legs, two may swing when a foot is far behind or the creature is fast. A leg does not lift while a partner leg (one sharing its end or its side) is swinging. A swinging foot follows a smoothstep path with an arc of height `step_height`, and its landing point leads the body slightly. While moving, a foot must bear weight for part of its step time before it can lift again.
* Settling. A still creature takes a small settling step after its settle delay, driven by seeded randomness.
* Body. Vertical position is limited by leg reach: the trunk cannot be higher than the planted legs can reach. Weight shifts towards the supporting feet. The trunk pitches with acceleration and yaws with turning, and rolls with lateral weight shift. Pelvis and shoulder yaw follow the stride of the legs they carry.
* Breathing. A cycle with inhale and exhale shapes, rate and depth driven by arousal, exertion and fear, with seeded variation.
* Head and gaze. Gaze direction is split between eyes and head by `head_share`. The head turns and tilts within limits; the body turns towards the focus only when the neck would have to strain. Eyes track the focus within a cone of about 0.34 rad (about 19.5 degrees) from the head's forward direction, with saccade jitter.
* Eyes. Lid and pupil values follow fatigue, arousal, fear and light. Blinks are seeded, with occasional double blinks.
* Ears and tail. Ears flick on seeded timing and swivel towards attended things. The tail sways, wags with `tail_wag`, and follows the body with a lag.
* Arms. Counter-swing against the opposite leg; lift with arousal and mood; tuck with fear.
* Pose assembly. Non-leg bones are set by forward kinematics from the composed deltas. Legs are solved by `solve_limb` towards their world foot targets. Contacts (slide and penetration) are measured for each leg.

Diagnostics (`MotorDiag`) report foot slide, penetration, `limit_excess`, joint speed and acceleration, estimated centre of mass and stability margin, body acceleration, gaze error and discrete events (`step:<leg>`, `plant:<leg>`, `blink`, `ear_flick`, `turn_to_focus`, `settle_step:<leg>`).

### Motor parameters

Motor parameters (`thrum-motor/src/params.rs`, `SPECS`) are bounded and named. The definition's `motor.params` overrides their defaults, and a motor graph can recompute them every tick from the seven graph inputs. The full table is in [creature-format.md](creature-format.md#motor).

## Expression graphs

`thrum-core/src/graph.rs` is a small typed interpreter used in two places: the behaviour policy and the motor program. A document is a set of named nodes. `Compiled::compile` checks a document against an input vocabulary before it can run. The checks are: no node may shadow an input, no cycles, every reference must resolve, and numeric and boolean operands must have the right type. Evaluation is one pass over a topologically ordered list of operations, with no loops, user functions or side effects. Division by a near-zero divisor gives 0, and non-finite results are stored as 0.

The policy vocabulary is `thrum_mind::INPUTS`; the motor vocabulary is `thrum_motor::GRAPH_INPUTS`. The operator set is listed in [creature-format.md](creature-format.md#expression-graph).

`thrum_mind::default_behavior()` is a Rust function that builds a complete policy using every intent kind. The live demonstration definitions carry their own behaviour graphs, and only the tests and one example call the function.

## Simulation

`thrum-sim` (`world.rs`, `behavior.rs`) provides the fixed-timestep world.

* Timestep: `DT = 1/60` s, `TICKS_PER_SECOND = 60`. Rendering runs at its own rate; the simulation is advanced only by `World::step`.
* Objects, creatures and environment. `Environment` holds the terrain (flat, or hills generated from a seed), ambient light and background noise, and the lighting preset name.
* History. Each creature has a per-tick `Sample` (intent, fear, arousal, position, speed, focus distance). `summarize` and `compare` in `behavior.rs` turn samples into intent timelines, time per intent and differences between runs.
* State hash. `World::state_hash` hashes the complete state with floats hashed by bit pattern. Recordings add a checkpoint every 30 ticks.
* Snapshots. `snapshot` and `from_snapshot` save and restore complete state. Restoring reports anything that cannot be carried over.
* Recording and replay. `start_recording` captures the starting state, every stimulus and every definition edit. `replay` re-runs a recording headlessly and reports the first checkpoint whose hash differs. With parameter overrides the replay is a controlled experiment and divergence is expected.

### Transactional edits

Every definition change goes through `Creature::apply_def` (or `set_param`, which builds a candidate and calls it). The candidate is checked in this order:

1. The creature id must not change.
2. `validate_def`: structural validation, the policy compile (`thrum_mind::validate_policy`), the motor program compile, and perception ranges.
3. If the morphology changed, `CreatureAssets::build` and a motor-rig check.
4. `RevisionStore::propose`: an unchanged candidate is reported and nothing happens; a failed candidate is kept in a ring of the 32 most recent rejected candidates with its errors; a valid candidate becomes the new head.

Only after a commit does the live creature install the artifacts the edit made dirty. The previous revision keeps running if any check fails. A committed edit made after an undo discards the redo branch. Revisions are content-addressed (equal values have equal ids), and sequence numbers are never reused, including for rejected candidates.

## Live reload

`thrum-live` (`crates/thrum-live/src`) contains the machinery and no rendering or simulation:

* `revision.rs`: `RevisionStore<T>`, a linear history with a movable head, `undo`, `redo`, `checkout` by id prefix or sequence number, rejected candidates, and save and load to one JSON file.
* `deps.rs`: `DepGraph`, described above.
* `watch.rs`: a debounced file watcher on `notify`. Events are coalesced per path and reported once the path has been quiet for the debounce interval, 60 ms in the session.
* `log.rs`: a reload event log.

`Session` (`crates/thrum-tools/src/session.rs`) decides what a changed file means. Creature definition files are re-read and applied as definition edits. Shader files are compiled and swapped in. Lighting files are applied. Reference sets are reloaded. A rejected file keeps the previous state. Every rejection appears in `diag.hot_reload`; rejected creature definitions and shaders are also recorded in `diag.validation`.

## Rendering

`thrum-render` (`crates/thrum-render/src`, `assets/shaders/`) uses wgpu with the Vulkan backend only. `Gpu::instance` creates a Vulkan-only instance, and `Gpu::with_instance` returns `WrongBackend` for any adapter that is not Vulkan. `Gpu::headless` acquires a device without a window. There is no fallback.

Each frame, `Renderer::render` encodes these passes into one command buffer:

1. Shadow pass: depth into a 2048 by 2048 map from the key light. The scene samples it with a 3 by 3 comparison kernel, scaled by `shadow_strength`.
2. Scene pass: into a 4-sample multisampled HDR target (`Rgba16Float`) with a `Depth32Float` buffer, then resolved. The pass draws the background (a full-screen triangle), the ground, the creatures and the props, then the line overlays.
3. Post pass: tonemapping with an ACES curve, then output to the requested format.

Creature skinning happens in the vertex shader (`vs_main`), which multiplies each vertex by its weighted joint matrices from a 128-entry uniform array. The fragment shader performs the lighting and the eye and decal work described above.

Render modes: `lit`, `albedo`, `normals`, `parts`, `weights`, `silhouette`, `clay`. Overlays (`thrum-tools/src/view.rs`, `Overlays`) draw skeleton, joint axes, collision proxies, gaze rays, foot contacts, velocity, percepts and field of view, intent target and standoff, and the balance estimate. Headless capture reads the post output back to an sRGB image.

The renderer draws at most four eyes (`MAX_EYES`) and 24 decals (`MAX_DECALS`) per creature.

Shaders are compiled with `Renderer::set_shaders`. An invalid shader leaves the previous pipelines live and stores the compiler error for `diag.shader_errors`.

## The tool layer

`thrum-tools` is the only place where operations are defined.

* Registry. `thrum_tools::registry()` returns a static list of `ToolSpec { id, family, summary, schema, run }`. Each tool is declared with the `tool!` macro, which binds a `schemars`-derived parameter struct to a function. Families are `inspect`, `modify`, `simulation`, `render`, `reference`, `asset`, `diagnostics`. `catalogue` produces the machine-readable list used by `thrum tools` and `tools.list`.
* Session. `Session` owns the `World`, the `Renderer`, the GPU adapter, the session camera, overlays, reference sets, recordings, stored runs, the tool-call log (500 entries), the validation-failure log (200 entries) and the event channel.
* `Session::call` is the single dispatch point. It runs the tool, records a `ToolCall` (sequence number, tick, tool id, parameters, outcome, duration, summary), emits a `tool` event and returns the result. The studio, the CLI and the server all use it.
* Errors are `ToolError { code, message, data }` with the JSON-RPC codes `-32601` (unknown tool), `-32602` (invalid parameters), and `-32000` (tool failure). A failed edit carries `data.errors` and `data.issues`.

### Server

`thrum-tools/src/server.rs` provides JSON-RPC 2.0 over HTTP and a WebSocket event stream.

* Listeners bind to `127.0.0.1` only: HTTP on the chosen port (default 7878), WebSocket on the next port (7879).
* Requests whose `Origin` header is present and not loopback (`http://127.0.0.1*`, `http://localhost*`, or `null`) are refused with HTTP 403, so a web page cannot drive the tools.
* `POST /rpc` accepts one call or a batch array. Calls without an `id` are executed but not answered. `GET /api` returns the catalogue and `GET /health` returns a status object.
* HTTP threads never touch the session. Each call is sent over a channel to the owner of the session, which executes it between simulation ticks through `pump`, and the reply goes back the same way. A call that waits more than 600 seconds returns a timeout error.
* The WebSocket sends a `hello` message and then the events the session emits: `trace` (causal events), `tool` (completed calls) and `reload` (hot-reload events).

### CLI and studio

`thrum-cli` (`main.rs`) runs the same registry in one of two ways: an in-process `Session` created for each command, or a remote Thrum reached through `--url`. `call` and `run` use the caller. `eval` and `bench` always run in-process. `demo` (`demo.rs`) is a twenty-step script that drives the same tools and reports `PASS`, `FAIL` or `UNVERIFIED` per step, the last when an external dependency such as Blender is not available. `dev` (`dev.rs`) is a stub that returns an error.

`thrum-studio` (`main.rs`, `app.rs`) is a native window using winit, wgpu and egui. Its layout is a top toolbar (`top.rs`), a left panel for creatures and editing (`left.rs`), a central viewport (`viewport.rs`), a right panel of live state and diagnostics (`right.rs`), and a bottom timeline and log (`bottom.rs`). A reference-image panel (`reference.rs`) and stimulus controls (`stim.rs`) are part of the studio. Every mutating control calls `Session::call`, so the tool history shows the same operations a remote agent would run. The studio runs the JSON-RPC server unless `--no-server` is given. In screenshot mode (`--screenshot`) it renders the whole window after `--frames` frames and writes the PNG.

## Reference analysis

`thrum-reference` compares the rest-pose creature with reference images. It never renders; the caller supplies images and masks (`lib.rs`).

* Sets (`set.rs`). A `ReferenceSet` holds views. Each view has an image, opacity, a registered camera and a mask source: `alpha` (threshold), `background` (colour and tolerance), `contour` (a closed annotation) or `file` (a separate mask image). Annotations are vector data kept in the file: `landmark` (a point with an optional 3D `target` such as an attachment or bone), `contour`, `guide`, `boundary` (intended outline of a part) and `region` (an area needing change, with a note).
* Metrics (`metrics.rs`). Silhouette IoU, IoU after removing a similarity transform, symmetric boundary distance (mean and Hausdorff), bounding-box ratios, normalised width and height profiles per band, coverage of a region grid, per-region coverage for annotated regions, landmark pixel errors against projected 3D targets, and mean colour difference in CIELAB (CIE76 delta E) over the overlapping pixels.
* Diagnosis. A silhouette is `Aligned` when IoU is at least 0.9. It is `CameraMisalignment` when a similarity transform brings the aligned IoU to at least 0.9, `GeometryMismatch` when alignment changes IoU by less than 0.05, and `Both` otherwise. The source notes this is a heuristic: one view cannot distinguish a camera dolly from a uniform scale of the model.
* Registration. `reference.register_camera` refines a view camera's position and scale against the reference silhouette bounds. It does not solve rotation or lens parameters.
* Fitting (`fit.rs`). `reference.fit` runs a bounded coordinate pattern search over morphology parameters. For each parameter it tries a step up and down (a fraction of the parameter's range), accepts a candidate that beats the best score by more than a threshold, and shrinks the step after a sweep with no acceptance. The search stops at convergence or at the evaluation budget. The silhouette score is `alignment_score`: IoU minus boundary and landmark penalties, each normalised by the image diagonal. Every evaluated candidate is recorded. The result is stored as a pending candidate. The live creature is untouched until `reference.retain` applies it as a new revision, and `reference.reject` discards it.
* Revision comparison. `reference.compare_revisions` scores two revisions against a set without changing the live creature.

The reference tools compare images and silhouettes. Agreement with an image is not a judgement of artistic quality.

## glTF export, import and Blender

`thrum-gltf` (`crates/thrum-gltf/src`) writes and reads GLB 2.0 with a JSON sidecar.

* Conventions are the same as glTF (right-handed, +Y up, +Z forward, metres, quaternions stored `xyzw`, a bone's local +Y points along the bone, bone 0 is the root). No axis conversion is applied. Blender performs its own Y-up and Z-up conversion in its importer and exporter.
* Export (`export.rs`) writes one mesh with one triangle primitive, one skin with a node per bone, baked clips, morph targets, vertex colours (linear RGB, roughness in the material) and the application attributes `_THRUM_KIND` and `_THRUM_PART`. `asset.export_glb` bakes two clips by default, `idle` (4 s) and `walk` (3 s), and can bake the procedural eye shading into vertex colours.
* Sidecar (`sidecar.rs`). `<name>.thrum.json` carries what GLB cannot: the conventions block, the complete procedural definition, the full skeleton (bone roles, joint limits, chains, eye sockets, attachments, proxies), part names, clip information, and a list `not_in_glb`. That list names procedural eye shading, painted decal strokes, the behaviour policy, personality, the motor program, perception limits, joint limits and collision proxies as things the GLB does not contain. The sidecar carries the definition and the skeleton, including those joint limits and proxies.
* Import (`import.rs`) is lenient. It reads the GLB and reports what it could not use as `ImportIssue`s instead of failing. `asset.validate_glb` reports without changing anything. `asset.import_glb` compares the imported mesh with the live creature (`compare.rs`, `RoundTripReport`) and, by default, applies its geometry as an override of the procedural surface. The import does not convert geometry into definition parameters. When no target creature exists, `asset.import_glb` can create one from the sidecar's definition.
* The override stays until `creature.rebuild` or `asset.clear_override` discards it. A morphology edit also discards it.
* Blender (`blender/`, `docs/blender.md`) uses a shared Python library, an add-on that exports and notifies Thrum (`blender.asset_updated`), and headless scripts (`import_validate`, `roundtrip`, `render_views`, `export_actions`) run through `blender.run_script`. `blender.roundtrip` exports, edits in Blender (`scale_ears`, `fatten_tail`, `raise_head`, `recolor` or none) and imports the result back, reporting each stage.

## Evaluation

`thrum-eval` runs scripted scenarios headlessly and judges the result with measurable proxies.

* Scenarios (`scenario.rs`). A scenario places actors, schedules stimuli, runs for a duration, and checks expectations. Expectations are `TimeIn` (time in listed intents at least a minimum), `Never` (an intent never entered), `EndsWithin` and `EndsBeyond` (final distance to a point), `Differs` (two actors behave differently by `compare`), and `MetricAtMost` (a motion metric stays under a bound for every actor). The library has ten scenarios: `idle_empty`, `stimulus_side`, `object_approach`, `creature_enters_view`, `cautious_approach`, `uneven_terrain_walk`, `walk_to_attention`, `curiosity_to_avoidance`, `repeated_stimuli` and `personality_contrast`.
* Motion metrics (`metrics.rs`). `MetricsAccumulator` collects the per-tick motor diagnostics into metrics such as foot slide, penetration, balance margin, unreached fraction, peak body acceleration, discontinuity rate, joint acceleration and speed percentiles, limit excess, idle repetition, and blink and idle motion statistics.
* Scores (`score.rs`). Each of five scores is 0 to 100, computed from piecewise-linear ramps: contact quality, locomotion stability, animation continuity, behavioural consistency (expectations passed, wasted motion, halved when a run was not deterministic) and idle liveliness. The overall score is their mean. The source states that the thresholds are working values chosen for a creature about 0.35 m tall, that the scores are proxies for measurable defects, and that they do not establish that motion looks alive.
* Determinism. `run_checked` runs a scenario twice and compares final hashes and metrics.
* Baselines (`baseline.rs`). A run is compared with a stored baseline. A metric change is reported only when it exceeds both a relative tolerance and an absolute floor, and only for metrics that have a direction. Results and reports are written to the store (`store.rs`, `report.rs`); `eval.run` writes to `eval` by default.

`thrum eval` exits with status 2 when a scenario fails or a regression is reported.

## Known limitations

These limitations are visible in the code.

* Motion is kinematic. There are no forces, masses or contact solves. Balance and momentum values are estimates (`motor.rs` module comment).
* Joint limits are enforced for forward-kinematic bones only. Leg bones solved by IK are measured (`MotorDiag::limit_excess`) but not clamped, because clamping them would move planted feet.
* Surface meshing is naive surface nets on the chosen grid. Thin or sharp features depend on the cell size, and parts below 1.3 cells are refused rather than resolved.
* Fitting from one view is ambiguous. The metrics say so: one silhouette cannot separate camera distance from a uniform scale of the model. Registration does not solve rotation or lens parameters.
* Reference and fit scores measure image agreement. They do not measure how the creature looks.
* Imported geometry is an override of the procedural surface. It is not converted back into definition parameters, so morphology edits after an import discard it.
* Behaviour is rule-based and personality-driven. The policy is a graph of hand-written terms. Nothing in the code learns.
* Determinism covers the simulation: state hashes, recordings and replays. Rendered pixels are not part of the state hash. GPU output is not guaranteed to be bit-identical across adapters or drivers.
* The renderer silently draws at most four eyes and 24 decals per creature. Skeletons over 128 bones are refused.
* Shader hot reload works only for files that are watched (`watch.add` with kind `shader`) or loaded with `shader.reload`. Nothing watches `assets/shaders` by default.
* `thrum dev` (the build-and-relaunch loop) is implemented in `crates/thrum-cli/src/dev.rs` but has not been exercised; snapshot save and restore, which it relies on, are tested.
* A new definition edit made after an undo discards the redo history.
* Each `thrum call` or `thrum run` without `--url` starts a new session, and `thrum eval` and `thrum bench` always do. State does not persist between separate invocations; use `thrum serve` or the studio with `--url` for that.
* The world's trace keeps the most recent 60,000 events. `sim.step` advances at most 200,000 ticks per call.
