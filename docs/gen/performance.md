# Performance: evaluation, behaviour, graph, relationships and observation

Six crates make a creature move after its body exists. `crates/thrum-gen-perform` compiles a performance (a timed set of motion sources from `thrum-gen-motion`) onto a body and evaluates it: the control state at a time, then the pose. `crates/thrum-gen-graph` holds the performance graph as data: the postures a body can be in, the performances that run on it, and the relationships that take it from one to another. `crates/thrum-gen-relate` reads that graph against a body: it measures a physical state, classifies it, realises postures and synthesises the bridges between them. `crates/thrum-gen-behaviour` runs the motion: a `Performer` that serves intentions, and a `Stage` that runs the graph. `crates/thrum-gen-intent` is the small vocabulary a creature mind uses to ask for motion without naming a clip, a channel or a bone. `crates/thrum-gen-observe` analyses what was evaluated: samples, validators, diagnoses, coverage, critique records and evidence packages.

## Pieces

Line counts are measured this session as `wc -l` over each crate's `src/`.

| Crate | Lines (measured) | Contents |
|---|---|---|
| `thrum-gen-intent` | 327 | `Intention`, `IntentionTarget`, `Preempt`, `Percept`, `PerformerEvent`, `SceneFact`, `Reason`. One file, `lib.rs`. |
| `thrum-gen-perform` | 9,404 | `compile`, `CompiledPerformance`, `sample_channels`, `solve`, `sample`, `explain`, `observe`, `bake`, dynamics, binding, collision, measures, the cycle and gesture library. |
| `thrum-gen-graph` | 5,902 | `PerformanceGraph`, nodes, postures, relationships, `Selector`, `GraphOp`, `validate`, `compatibility`, `lookup`, `diff`, revisions. |
| `thrum-gen-relate` | 5,519 | `RelateContext`, `measure_state`, `classify`, `realise`, `resolve`, `synthesize`, `inertialize`, `posture_performance`. |
| `thrum-gen-behaviour` | 7,227 | `Performer`, `stage::Stage`, the shared `core` (cache, followers, style, placement), repertoire selection, bind, transitions, bake, reactions. |
| `thrum-gen-observe` | 9,746 | Sample sets, validators, diagnosis, contacts, balance, continuity, coverage, critique, compare, attribution, deformation, derivatives, rhythm, trajectory, timeline, overlays, packages, manifests, retarget, thresholds. |

The six together are 38,125 lines (measured). None is a data crate: the data for the graph lives under `assets/gen/graph/`, described below.

## Dependencies between the six

Taken from each crate's `[dependencies]` in its `Cargo.toml`. Every crate also depends on `thrum-gen-core`; the table lists the other edges.

| Crate | Depends on, in this group | Depends on, outside this group |
|---|---|---|
| `thrum-gen-intent` | none | none beyond core |
| `thrum-gen-graph` | none | `thrum-gen-rig`, `thrum-gen-motion` |
| `thrum-gen-perform` | none | `thrum-gen-rig`, `thrum-gen-motion`, `thrum-gen-animation`, `thrum-gen-locomotion` |
| `thrum-gen-relate` | `thrum-gen-perform`, `thrum-gen-graph` | `thrum-gen-rig`, `thrum-gen-motion`, `thrum-gen-locomotion` |
| `thrum-gen-behaviour` | `thrum-gen-perform`, `thrum-gen-graph`, `thrum-gen-relate`, `thrum-gen-intent` | `thrum-gen-rig`, `thrum-gen-motion`, `thrum-gen-locomotion` |
| `thrum-gen-observe` | `thrum-gen-perform`, `thrum-gen-graph`, `thrum-gen-relate` | `thrum-gen-rig`, `thrum-gen-motion`, `thrum-gen-locomotion`, `thrum-gen-deform` |

`thrum-gen-intent` is a dev-dependency of `thrum-gen-observe`, not a normal one. `thrum-gen-observe` therefore does not depend on the behaviour crate, and `thrum-gen-perform` does not depend on the graph.

The data path, as the crate roots describe it: a `Performance` and a `Subject` (graph, rig and articulation) go into `compile`; the compiled performance is sampled into a control state and then solved into a `Frame`. A graph is read against a body through `RelateContext`. The behaviour crate calls `perform` to evaluate and `relate` to resolve postures and bridges, and `observe` reads the results.

## thrum-gen-perform

`lib.rs` says what the crate is: `compile` turns a performance and a creature into an immutable `CompiledPerformance`, and `sample` gives the creature's `Frame` at a time as a pure function of the two. `sample_channels` and `solve` are its two halves.

### Subject, options and compile

`Subject` (`src/types.rs:10`) holds three references: `graph: &AnatomyGraph`, `rig: &RigData`, `articulation: &Articulation`. `CompileOptions` (`src/types.rs:59`) holds `select: Select` (which layers, constraints, dynamics and style take part) and `start: Option<StartState>`, a moving start, where `None` means at rest at `Performance.start`. `LayerSelect` is one of `All`, `Only { ids }`, `Without { ids }` or `Levels { levels }`.

`compile(perf, subject, options) -> Result<CompiledPerformance>` (`src/compile/mod.rs:77`) runs a compile pass: time resolution, binding and interning, expansion of the kinematic sources, the world-event walk over travelling sources, ordering, and tabulation of the dynamics. Its helpers live in `compile/`: `expand.rs` (keyed sources to compiled tracks), `fold.rs` (the world-event walk, `WorldEvent`, `WorldState`), `time.rs` (style field and compiled tracks), `travel.rs` (travelling sources, planned through `thrum-gen-locomotion`) and `checks.rs` (loop closure, layers above plans, stale beats, compile key).

`CompiledPerformance` (`src/compiled.rs`) is immutable after compile. It exposes accessors for its tables: `channel_id`, `channel_name`, `effector_id`, `bone_id`, `landmark_name`, `control_name`, `origin`, `plan`, `plans`, `binding`, `warnings`, `timeline`, `articulation`, `rig`, `duration` and `looping`.

### Sampling and solving

| Function | Signature (abridged) | Role |
|---|---|---|
| `sample_channels` | `(compiled, t) -> ControlFrame` | The control state at `t`: layers, style, drivers, attitude expansion, the root, the active goals and the follower states. |
| `sample_channels_into` | `(out, compiled, t, mask)` | The same, writing into `out` and evaluating only the channels of a `ChannelMask`. |
| `solve` | `(compiled, frame, extra_goals) -> Frame` | Solves a control frame to a pose. |
| `solve_into` | `(out, compiled, frame, extra_goals)` | `solve` into an existing `Frame`. |
| `sample` | `(compiled, t) -> Frame` | `solve(compiled, &sample_channels(compiled, t), &[])`. |
| `expand` | `(compiled, source) -> Option<Expansion>` | What a gesture expanded to: its pose keys and constraints. |
| `gaze` | `(compiled, frame) -> Option<(origin, direction)>` | World gaze ray from the eyes, else the head bone. |

`Frame` (`src/types.rs:238`) holds `time`, `root: Transform`, `pose: Pose` (one local transform per bone), `channels: Vec<f32>` (the solved control state by `ChannelId`), `contacts: Vec<ContactState>` and `notes: Vec<SolveNote>`.

Inside `eval/`, evaluation runs in the order its module docs give:

1. `eval/layers.rs`: sources combine within each layer as weighted deviations from neutral, cross-faded in overlapping blend windows; layers combine by mode, mask and weight; absolute root channels are taken by ownership; then the additive style attitudes, drivers and attitude expansion from `eval/style.rs`.
2. `eval/constraints.rs`: the active goals at a time, with their effective weights and world targets.
3. `eval/solve.rs`: the kinematic pose of the control state, then goals in fixed phases (body, limbs, aims), followers, limits and contacts.
4. `eval/contacts.rs`: planted contacts at an effective plant weight of at least `STANCE_WEIGHT_MIN`, with slip measured by central difference.

Timing constants are in `src/util.rs`: `SIM_RATE = 120.0`, `SIM_DT = 1/120`, `STANCE_WEIGHT_MIN = 0.5`.

### Library: cycles and gestures

`src/library/` has two modules, and only one of them is public. `cycles.rs` evaluates closed-form periodic functions of a phase, irregular schedules and smooth noise, and it is `pub(crate)`. Its cycle names are `breathe`, `blink`, `weight_shift`, `ear_twitch`, `tail_idle`, `tail_wag`, `eye_dart`, `pant`, `shiver`, `undulate` and `noise`. `gestures.rs` expands each gesture into the keys of a pose source, with anticipation, action and recovery phases, and into a `look_at` constraint for `look`. Its expansion function is `pub(crate)`. The public type is `library::gestures::Expansion` (fields `source`, `gesture`, `poses`, `phases`, `constraints`, `leap`, `compressed`), which the crate root's `expand` returns. The gesture names matched in `gestures.rs` are `look`, `glance`, `double_take`, `blink`, `head_tilt`, `nod`, `shake`, `sniff`, `flinch`, `crouch`, `ear_flick`, `ear_perk`, `ears_back`, `tail_tuck`, `tail_raise`, `shake_off`, `head_dip`, `hop` and `weight_settle`.

### Snapshots, explain and observation

- `snapshot.rs`: `snapshot_at`, `snapshot_of`, `snapshot_between` give a `ControlSnapshot` (the control state with its rates and the root). `start_state_doc_at` returns the document form of the state at a time, and `locomotion_start` and `support_start` read a start state back.
- `explain.rs`: `explain(cp, channel, t)` says what produced a channel's value at a time; `explain_landmark` does the same for a landmark.
- `observe.rs`: `observe(compiled, frame) -> Observed` gives world bone transforms, landmarks, the centre of mass and each support's contact, from one forward pass. `observe_pose` does the same from a rig and a pose.
- `measure.rs`: pure measures of an observed body: `support_polygon`, `com_margin`, `contact_loads`, `balance`, `supports`, `reach_ratio`, `clearance`, `contact_motion`.
- `query.rs`: read access for analysis and the behaviour crate: `sample_goals`, `rest_states`, `follower_targets`, `sample_channels_extrapolated`, `solve_with` (a solve with caller-supplied goals).

### Dynamics, binding, collision, bake

- `dynamics.rs`: second-order followers, advanced by the exact discrete step of their linear system (`step_matrix`), in a drag frame and tabulated once at compile. `FollowerBank` is the same follower run statefully, for a caller that steps it itself. `follower_lag` reports lag per bone over a window.
- `binding.rs`: `Binder` resolves a performance's names against an articulation (`channel`, `pattern`, `control`, `effectors`, `landmark`, `range`) and produces a `BindingReport` with `BindingIssue` values of an `IssueKind`.
- `collide.rs`: soft self-collision avoidance. The correction is a set of additive channel deltas on redundancy the solve already has, and `penetrations` reports the deepest overlap of each pair of proxies.
- `bake.rs`: `bake(cp, fps, corrective_weights) -> Result<BakedClip>` samples frames, roots, morph weights and contact spans at a frame rate, and reports the interpolation error against direct evaluation. `frame_time` maps a frame index to a time.
- `evaluator.rs`: `SubjectEvaluator` implements `thrum_gen_motion::Evaluator`. Each call compiles what it needs, for the verbs that need evaluated values.

## thrum-gen-graph

`lib.rs` describes the crate as the performance graph as data: the document and its types, typed selectors with their resolution against an articulation, structural validation, compatibility derived from claim ownership, relationship lookup by specificity, and revisions. It says that nothing here needs a body. Realising a posture, classifying a measurement and synthesising a bridge are in `thrum-gen-relate`.

### The document

`PerformanceGraph` (`src/model.rs:19`) has the fields `id`, `name`, `postures: Vec<Posture>`, `performances: Vec<Node>`, `relationships: Vec<Relationship>`, `compatibility: Vec<CompatRule>` (explicit exceptions to the derived compatibility), `styles: BTreeMap<String, StyleSheet>`, `defaults: Defaults` and `binding: Binding` (the articulation signature the graph was written against). `GRAPH_SCHEMA` is `"ontogen.graph/1"` (`src/model.rs:14`). The JSON schema file `assets/gen/schemas/graph.schema.json` declares its `$id` as `https://ontogen.dev/schemas/graph/1`.

A node (`src/node.rs`) has a `NodeKind`, one of:

| Kind | Meaning (from its doc comment) | `rank` |
|---|---|---|
| `Hold` | A persistent state of the whole body in one posture. | 0 |
| `Travel` | A hold that owns the supports and the root and moves the root through the world. | 0 |
| `Activity` | A continuous behaviour that runs alongside a hold on its own clock. | 1 |
| `Action` | A discrete performance that borrows part or all of the body. | 2 |
| `Reaction` | An action that may pre-empt anything below its priority. | 3 |

A node also carries `Contract` values (entries, exits, claims, interruption tables, effects, synchronisation, schedule), defined in `node.rs`.

A `Relationship` (`src/relationship.rs:24`) has a `Mechanism`, one of:

- `Compose {}`: the target runs alongside what is there.
- `Continuous { max_body_len, max_pose }`: a blend.
- `Choreography { phases: Vec<PhaseSpec> }`: a choreography of phases, lowered to a performance by `thrum-gen-relate`.
- `Authored { performance, gate, phases, fallback }`: an authored performance, gated, with an optional fallback mechanism.

`Selector` (`src/selector.rs:49`) is a typed value parsed once, printed in one canonical form and resolved against an articulation. Its variants include `Any`, `Id`, `Family`, `Group`, `Girdle`, `Side`, `Rest`, `Landmark`, `Bone`, `Goal`, `Bridge`, `Phase { relationship, phase }`, `PlanSet`, `Entry`, `Destination`, `Not`, `All` and `Union`. `resolve` against an articulation gives a `Resolved` with `Unmatched` entries reported separately.

`Posture` (`src/posture.rs:13`) is a configuration that is measured, not asserted. It carries a `PostureClass`, `SupportBand` and `SupportState` values, `Rest` patches, `ReachBand`, `BodyBand` and `MotionBand`.

### Edits, revisions and validation

`GraphOp` (`src/ops.rs:53`) is the closed set of typed edits: `AddPosture`, `SetPosture`, `AddNode`, `SetNodePerformance`, `AddClaim`, `AddRelationship`, `SetMechanism`, `AddPhase`, `MovePhase`, `AddVariant`, `AddPatch`, `SetAuthored`, `ClearAuthored`, and others. `apply_primitive` applies one primitive op. `ImportRepertoire` and `Rollback` are not primitive: `ImportRepertoire` is turned into `AddNode` ops by `expand`, which takes a `RepertoireSource` (the crate reads no files itself), and `Rollback` is handled by the revision layer.

`src/revise.rs` keeps a `GraphDocument` with a base graph and a revision log on `thrum_gen_core::revlog`, under the `graph.` prefix (`LOG_PREFIX`). Its functions are `resolve(doc, branch)`, `resolve_active`, `resolve_at(doc, revision)`, `preview`, `apply`, `rollback`, `branch`, `adopt`, `diff_revisions`, `document_hash`, `validate_document`, `parse_document`, `load_document`, `canonical_document` and `write_document`.

`validate(graph) -> Vec<Finding>` (`src/validate.rs:43`) checks the graph alone. `validate_with_templates` also reads the motion templates. `Finding` is `Diagnostic` from `thrum-gen-core`. Its finding codes include `graph.id`, `graph.node`, `graph.posture`, `graph.compat`, `graph.contract`, `graph.claim`, `graph.clock`, `graph.defaults`, `graph.selector`, `graph.style`, `graph.unreachable`, and the `graph.relationship.*` family (`ambiguous`, `authored`, `continuous`, `duration`, `exception`, `patch`, `phases`, `range`, `recover`, `selector`, `trigger`, `variant`, `variant_op`, `act_resource`).

### Compatibility, lookup and diff

Two performances can run together when their claims can be satisfied together at every instant they overlap. `timeline_of` turns a performance and its effective claims into a `ClaimTimeline`. `compatibility(graph, art, active, candidate)` returns a `Compatibility`:

- `Compatible {}`
- `Yielding { suspended: Vec<ClaimSpan> }`
- `Accommodation { need: Vec<Need> }`
- `Exclusive { conflicts: Vec<Conflict> }`

`is_asymmetric` reports whether the verdict depends on order. `compat.rs` also holds `CompatClass` (a coarser classification) and `merge_claims` (declared and derived claims).

`lookup.rs` answers relationship lookup as a pure query: `candidates(graph, from, to)` returns the relationships that take a state to a target, ordered by `specificity`, with a `CandidateClass` and a `StateOrigin` for each. `recovery(graph)` returns the recovery relationship, if one is declared.

`diff(a, b) -> GraphDiff` (`src/diff.rs:174`) compares two graphs, addressing every element by id or natural key and never by array position.

### Data

`assets/gen/graph/hexapod.graph.json` and `assets/gen/graph/quadruped.graph.json` are graphs. `assets/gen/graph/spec/` holds seven relationship files: `companion.graph.json`, `lie_down.relationship.json`, `recover_stable.relationship.json`, `relieve_support.relationship.json`, `sit_down.relationship.json`, `stand_up.relationship.json` and `stop_and_sit.relationship.json`. `assets/gen/graph/templates/` holds twelve `*.motion-template.json` files. The schema file `assets/gen/schemas/graph.schema.json` is the external form of the document.

## thrum-gen-relate

`lib.rs` describes the crate as the performance graph on a body. `RelateContext` is the body a graph is read against, with every selector resolved once. `measure_state` reads a physical state from an observed frame, `classify` says which postures it is inside, `realise` finds the control state and support places that make a posture true on a body, and `posture_performance` turns a realised posture into a performance that every `motion.*` command can show.

### The body: RelateContext

`RelateContext` (`src/context.rs:43`) holds the articulation, rig, scene and graph, with each posture's selectors resolved into `ResolvedPosture` values and each rest's geometry in `RestGeometry`. `support_indices` resolves a support selector to bone indices.

### Physical state: capture and measure

`PhysicalState` (`src/capture.rs:29`) is the base control snapshot with rates, the root, each support's contact state and the measurement of the pose it shows. `capture(ctx, start, origin)` builds one from a start-state document; `state_of_realised` builds one from a realised posture. `StateOrigin` is `Pose {}` or `Posture { posture }`.

`measure_state(ctx, view, memory) -> Measured` (`src/measure.rs:171`) returns a `Measured` (`src/measure.rs:101`): body height, pitch and roll, `supports: Vec<SupportReading>`, `rests: Vec<RestReading>`, speed, yaw rate, settling, balance margin and the control state. The thresholds it uses are `SUPPORT_TOUCH_LEN = 0.03`, `PLANT_LOAD = 0.04` and `UNPLANT_LOAD = 0.02`.

### Classification

`classify(ctx, measured, memory) -> Vec<PostureMatch>` (`src/classify.rs:181`) says how far a measured state is from each posture's region, with hysteresis: `ClassifyMemory` carries the previous verdict and `slack_sign` widens the bands on the side already inside. `classify_plain` is the same without memory. `pose_distance` is the distance between a measured state and a posture.

### Realisation

`realise(ctx, posture, overrides, root) -> Result<RealisedPosture>` (`src/realise.rs:708`) runs a fixed-iteration damped least-squares solve: `ITERATIONS = 100` (`src/realise.rs:22`), a Cholesky solve of `(A + lambda I) x = b` with `lambda` adjusted by iteration. It moves the body and the touching supports so that rests touch, limbs stay in their reach bands, supports are in their states, and the body is balanced. `realise_attempt` returns the same with the attempt's residuals. `RealisedPosture` carries the body, the supports, the rests and the residuals.

### Resolution and bridges

`resolve(ctx, cache, state, target, req, opts) -> Result<Resolved>` (`src/resolve.rs:804`) finds the plan that gets the body from a physical state to a `Target` (`Posture { id }` or `Node { id }`). Its module doc gives the order, for each entry posture of the target: already there; explicit and authored relationships; the implicit continuous blend, which is the continuity test; rules by specificity; the generic reconfiguration; a path through at most two intermediate stable postures; otherwise unsupported, with reasons. Every candidate is charged in work units, passes analytic pre-checks before it is synthesised, and a candidate whose synthesis fails is remembered in a negative cache (`NEGATIVE_CACHE = 256`). The result is a function of the graph, the body, the state and the request; the caches change cost, not the answer.

`Resolution` (`src/resolve.rs:125`) is one of:

- `AlreadyThere { posture }`
- `Compose {}`
- `Bridge { plan: BridgePlan }`
- `Path { via, steps }`, through intermediate stable postures
- `Unsupported { reasons: Vec<Reason> }`

`Resolution::class()` gives the name the coverage matrix uses: `here`, `compose`, `explicit`, `authored`, `rule`, `generic`, `continuous`, `via` or `unsupported`. `PlanOrigin` is `Authored`, `Explicit`, `Continuous`, `Rule`, `Generic` or `Recovery`. `MechanismKind` is `Compose`, `Continuous`, `Choreography` or `Authored`. `RELATE_VERSION` is `1`.

`synthesize(...)` (`src/bridge.rs:673`) and `synthesize_styled` (`src/bridge.rs:690`) build a `Bridge` for the `supports` strategy: a choreography of phases lowered to an ordinary `Performance`, with phase times from the timing graph, each act as channel tracks, steps, plants and rests, starting from the captured state. A `Bridge` (`src/bridge.rs:79`) carries that performance, the `PhaseTiming` list, a `SynthesisReport` with `Check` values, the destination `RealisedPosture` and `duration_s`. `baseline` and `capture_realised` are helpers.

`inertialize` (`src/inertial.rs:121`) is the single pure function that turns the difference between what a body was doing and what a new source says into offsets that decay without crossing zero. The stage calls it at a switch, and the continuity analysis in `thrum-gen-observe` calls it over the opening window.

`posture_performance(ctx, realised) -> Result<Performance>` (`src/perform.rs:21`) makes a realised posture into one beat that holds the control state, a plant for every touching support and a `rest` for every required patch. `HOLD_SECONDS = 1.0` (`src/perform.rs:14`).

### Reasons and graph binding

`Reason` (`src/reason.rs:39`) says why a posture or a bridge cannot be had on a body. `ReasonKind` has variants such as `CapabilityMissing`, `RestNotTouching`, `RestPenetrating`, `ReachExceeded`, `ReachBelowMin`, `BandViolated`, `Unbalanced`, `BalanceMargin`, `MinPlanted`, `GateFailed`, `GuaranteeFailed`, `SkipUnsound`, `FoldLoaded` and `SlipExceeded`. `Remedy` says what would help.

`check_graph(ctx) -> GraphBinding` (`src/resolve.rs:1110`) checks the graph against the body, returning the `PostureBinding` and `RelationshipBinding` values.

## thrum-gen-behaviour

`lib.rs` describes two runtimes over a shared `core`: the graph runtime `stage` and the performer, which its doc calls the legacy performer of the behaviour design. A creature mind sends `Intention` values; the `Performer` decides how this body serves them. The `Performer` checks a repertoire against the body, selects capabilities in a total order, bridges missing preconditions, binds manner and targets to template parameters and slots, derives run-time style from personality and condition, instantiates and compiles through a byte-bounded cache, and evaluates slots tick by tick with transitions, injected world plants, live targets and its own follower bank before a single solve. It reports back only through events and the percept. Nothing in the crate reads a mind's motive: personality and condition enter only through `style_from_personality`.

### Core: shared by both runtimes

| Module | Contents |
|---|---|
| `core::cache` | `CompileCache<V>` (`src/core/cache.rs:26`): a byte capacity with least-recently-used eviction ordered by the performer's tick. Keys are canonical strings. `CacheStats` reports hits and misses. |
| `core::followers` | `Followers` and `FollowerInput`: per dynamic target bone, a position and a velocity in the drag frame, advanced each tick by the discrete step of `thrum-gen-perform`. |
| `core::style` | `RUNTIME_KEYS` (the run-time style keys with their ranges), `PLAN_KEYS` (`stride`, `step_lift`, `tempo`, `weight`, `hesitation`, `asymmetry`), `PLAN_LEVELS = 17`, `STYLE_MANNER_KEYS` (`urgency`, `caution`, `enthusiasm`), `style_from_personality`, `performer_style`, `combine_authored`, `quantise_style`. |
| `core::place` | `Place`: the rigid placement of an instance on the ground plane, shared by the performer and the stage. `yaw_of` gives the yaw of a rotation. |

### Performer

`Performer` (`src/performer.rs:107`) is built by `Performer::new(subject, personality, repertoire, templates, scene, initial, config) -> Result<Performer>`. Construction checks the repertoire against the body (`check_repertoire`) and refuses on errors.

| Method | Role |
|---|---|
| `intend(i: Intention) -> Result<Intended>` | Selects, bridges, binds, amends or queues an intention. |
| `percept(facts: Vec<SceneFact>) -> Percept` | Takes scene facts and returns the percept for the mind. |
| `set_condition`, `set_detail`, `detail` | Condition and level of detail. |
| `state`, `clock`, `plan`, `slot_view`, `frame`, `cache_stats`, `findings`, `repertoire` | Read-only accessors. |
| `explain_selection(i)` | The candidates for an intention and why each was chosen or not. |

`Intended` (`src/types.rs:175`) is `Planned(Plan)`, `Amended(Plan)`, `Duplicate` or `Unserved(Unserved)`. `Detail` (`src/types.rs:185`) is `Full` (the default) or `Reduced`. `PerformerConfig` (`src/types.rs:219`) has `default_intention`, `seed`, `adopt_lead_ticks`, `detail`, `cache_bytes`, `aim_tolerance` and `replan_distance`. `Personality` (`src/types.rs:17`) has `boldness`, `sociability`, `energy`, `curiosity`, `calm`, `affection`, `fatigue` and an `emotion` map. `Condition` (`src/types.rs:46`) has `fatigue` and `emotion`.

`run.rs` is the tick loop. Its public constants are `PLANT_HOLD_LEN = 0.05`, `LOOP_BLEND_S = 0.2`, and `FOLD_MARGIN = 1.1`. `frame_digest` gives a 64-bit digest of a frame, `root_speed` the root speed between two frames, and `fold_drop` the fold drop of an articulation. `slots.rs` composes the body slot before the single solve, and `INJECTED_TOLERANCE = 0.004` is its tolerance for injected values.

### Repertoire: selection and bridging

`repertoire.rs` is pure and ordered: nothing is drawn at random. `check_repertoire(rep, templates, art)` returns diagnostics. `select` and `select_with` choose a capability for an intention; `rank` gives the order; `specificity` ranks a capability by how many conditions it names. `bridge_search(rep, from, goal, usable)` searches for a chain of capabilities up to `BRIDGE_DEPTH = 3`. `choose_variant(cap, seed, intention_id)` picks among variants by a seeded hash, not at random. `explain` and `explain_selection` return `Candidate` values with a `CandidateOutcome`.

### Bind

`bind(cap, template, intention, ctx) -> Result<Bound, Reason>` (`src/bind.rs:110`) binds an intention to a capability's template. Manner, the derived distance and bearing, constants and the target map through `clamp(scale * x + offset)`, clamp to the declared range, and quantise to a grid of `(max - min) / 64` from `min`. `resolve_target` and `target_position` resolve an `IntentionTarget` to a world position, and `distance_to` and `bearing_to` derive the values a template reads.

### Transitions

`transition.rs`: `quintic(s)` is the quintic weight, `transition_ticks(blend_in, tempo, hard)` the duration in ticks, and `blend_heading` the blended heading.

### Stage

`stage::Stage` (`src/stage/mod.rs:74`) is the runtime of a performance graph on one creature. `Stage::new(subject, graph, templates, scene, init, config) -> Result<Stage>` (`src/stage/mod.rs:112`) returns an error unless `config.synthesis` is `SynthesisMode::Allow` (code `stage.unsupported_mode`). The stage keeps the body in a hold, layers activities, actions and reactions on it by their claims, and builds the bridges that connect them.

| Method | Role |
|---|---|
| `request(r: StageRequest) -> Result<usize>` | Enqueues a request. |
| `advance(dt) -> Result<StageFrame>` | Runs `round(dt / SIM_DT)` steps, capped by `max_catchup_steps`. |
| `step() -> Result<StageFrame>` | One step, in the order below. |
| `snapshot()`, `restore(&snapshot)` | Serialise and restore state. `SNAPSHOT_SCHEMA` is `"ontogen.stage_snapshot/1"` (`src/stage/types.rs:14`). |
| `state`, `config`, `events`, `unbound`, `channel_names`, `channel_neutral`, `relate`, `output` | Read-only accessors. |

`step` (`src/stage/step.rs:38`) runs in this order: clear events; `accept_and_decide`; `update_suspensions`; `compose_solve_measure`; `advance_clocks`; `schedule` when `config.scheduler` is set; sort the events by `StageEvent::order`; record them with the tick; build the frame; advance the tick by one.

Request and event vocabulary, from `src/stage/types.rs`:

- `RequestMode`: `Start`, `Stop`, `Replace`.
- `Start`: `Posture { id }` or `Node { id }`.
- `PerformRef`: `Node`, `Family` or `Intention`.
- `StageEvent`: `Unsupported`, `Degraded`, `Interrupted`, `Scheduled`, `Suspended`, `Started`, `Phase`, `Resumed`, `Arrived`, `Ended`.
- `SynthesisMode`: `Allow`, `Cached`, `Deny` (`src/stage/types.rs:41`). The graph crate has its own `SynthesisMode` in `src/model.rs:70`, with the same three names.

`schedule.rs` is the idle scheduler: a seeded stream of proposals for nodes with a `Schedule`, one draw per stage seed, node and occurrence. `body.rs` samples node instances, the still performance of a realised posture, and synthesized bridges. `decide.rs` accepts and decides requests: the due list in priority order, supersession, the pending queue, compatibility against the active set, and the outcome of each request.

### Reactions, bake, templates

- `reaction.rs`: `intention_from_reaction(view, target, id)` turns a stimulus reaction into an `Intention`. The crate does not depend on `thrum-gen-animation`; the caller passes the reaction's fields as plain values in `ReactionView`.
- `bake.rs`: `bake_repertoire` samples every non-travel capability to clips at a grid of parameter values and writes a `BlendTable`. `bake_locomotion` returns the error `perform.not_provided`; travel is not baked this way.
- `templates.rs`: `TemplateStore` and `template_hash` are re-exported from `thrum-gen-motion`. The motion templates are pinned by the content hash of their canonical JSON.

## thrum-gen-intent

`lib.rs` is the only vocabulary shared by a creature mind and the performer. A mind sends `Intention` values and reads `Percept` values. Nothing here names a capability, a channel, a clip, a beat, a bone or a duration, so a mind written against this crate cannot ask for any of them.

- `Intention` (`src/lib.rs:23`): `id` (stable and unique per mind), `kind` (an open string, validated against the repertoire), `target: Option<IntentionTarget>`, `manner: BTreeMap<String, f32>` (each value in `0..1`), `preempt: Preempt` and `then: Option<Box<Intention>>`. Constructors are `new`, `with_target`, `with_manner`, `with_preempt` and `with_then`. `chain` lists the intention and its `then` links; `validate` checks the whole chain.
- `DEFINED_KINDS`: `idle`, `investigate`, `approach`, `greet`, `retreat`, `express`, `startle`, `rest`, `play`, `navigate`, `look`. Other kinds are allowed; a repertoire decides whether it serves them. A kind must match `[a-z][a-z0-9_.-]*`.
- `IntentionTarget`: `Scene { name }` or `Point { position }`.
- `Preempt`: `None`, `Soft` (the default) or `Hard`.
- `Posture`: `Standing`, `Sitting` or `Lying`.
- `ExitMode`: `Play {}`, `Shorten { factor }` or `Skip {}`.
- `PerformerEvent` (what the performer reports): `Started`, `Reached`, `Finished`, `Interrupted { by, exit }`, `Unserved { reasons }` and `Degraded { issues }`, each keyed by intention id.
- `Reason`: `new(capability, code, detail)`. `SceneFact` and `Percept` carry the scene and the performer's state back to the mind.

Serialisation, from the crate doc: data-carrying enums are internally tagged with `kind` in snake_case; structs deny unknown fields; enums without data are plain strings; optional fields at their default are omitted. The JSON schema for this vocabulary is `assets/gen/schemas/intention.schema.json`, with `$id` `https://ontogen.dev/schemas/intention/1`.

## thrum-gen-observe

`lib.rs` describes analysis of evaluated motion and the mechanical diagnostics, critique records and revision tools built on it. Its modules are grouped below. Everything is a pure function of a `SampleSet`, the sample set of one performance, so every analysis reads the same frames.

### Sampling

`sample_set(perf, compiled, req) -> Result<SampleSet>` (`src/sample.rs:214`) takes a uniform grid plus every declared instant, with frames and landmark positions computed once. `sample_set_shared` takes `Arc`s. `Which` (`src/sample.rs:102`) is `Grid` or `All`: the analyses read the grid, or every sample. `TrailFrame` picks the frame a trail is measured in. `timeline(perf, compiled, opts)` (`src/timeline.rs:162`) gives the machine-readable timeline, and `frame_grid` and `frame_of` map seconds to frames.

`context.rs` resolves a performance's declarations (beats, layers, sources, pose keys, constraints, exceptions, dynamics, limit policies) to seconds on the compiled timeline, and answers the articulation questions the analyses ask: `owning_control`, `landmark_bone`, `driving_channels`, `limb_of`, `group_control`, `resolve_landmarks`, `resolve_channels`.

### Validators and diagnosis

`run_validators(set, th) -> Result<(Vec<Episode>, usize)>` (`src/validators.rs:1146`) runs the validator families and returns their episodes. An `Episode` is one violation of one validator on one subject over one interval, with the worst sample as evidence and the primary responsible element. The validator ids that appear as episodes in the source are:

- contact: `contact.slide`, `contact.float`, `contact.penetration`, `contact.lost`, and `contact.self_penetration` (from `src/selfpen.rs`);
- limits and constraints: `limit.exceeded`, `limit.clamp`, `reach.unreachable`, `solve.limit_vs_plant`, `constraint.conflict`, `constraint.error`;
- balance and root: `balance.unsupported`, `flight.ballistic`, `root.disagrees`;
- continuity: `relation.ik_unstable` (from `src/continuity.rs`);
- numeric and binding: `numeric.non_finite`, `binding.<kind>`, `offset.clamped`;
- timing and overlap: `timing.twinned`, `pose.twinned`, `overlap.none`.

`diagnose(set, th) -> Result<DiagnosisReport>` (`src/diagnose.rs:312`) merges episodes into `MotionFinding` values (`src/finding.rs:16`), applies exception coverage (`exception_covers`, with `ExceptionKind` values such as `Penetrate`, `HangTime` and `Imbalance`) and orders the report. `diagnose_with_deform` adds deformation. `delta(before, after)` compares two reports. `DIAGNOSIS_SCHEMA` is `"ontogen.motion-diagnosis/1"` (`src/diagnose.rs:19`). A finding id is content-derived: `finding_id(validator, subjects, beats)` (`src/finding.rs:87`).

### Contacts and balance

- `contacts(set, effectors, th) -> Result<ContactReport>` (`src/contact.rs:191`): per support, the contact series measured from landmark positions and the scene height, planted spans with their violations, unlabelled resting contact, and disagreement with the solver's own slip. `plan_footfalls` lists planned footfalls from the compiled performance.
- `balance(set, th) -> Result<BalanceReport>` (`src/balance.rs:73`): the centre of mass against the weighted support region, flight intervals and the ballistic check in flight. `support_weights` gives the weights each support contributes.

### Continuity and coverage

- `continuity.rs`: `boundary`, `judge` and `judge_ik` test whether the body moved on from what it was doing at each switch. `SwitchKind` has four variants: `BridgeStart { relationship }`, `BridgeArrival { relationship, posture }`, `PhaseJoin { relationship, from, to }` and `Interruption { relationship, by }`. Its limits are the `MAX_*` constants at the top of the file, for example `MAX_POSITION_STEP_LEN = 0.05`, `MAX_JOINT_STEP_DEG = 15.0` and `WINDOW_S = 0.25`.
- `coverage.rs`: `coverage(ctx, cache, opts, diagnoser)` (`src/coverage.rs:253`) gives, for each ordered pair of holds and for actions and reactions from each hold, the means that gets the body there, classed by `ResolutionClass`. `PairKind` is `HoldHold`, `HoldAction` or `HoldReaction`. `reachability(ctx, cache, from_posture, analytic_only)` reports where a hold can reach. `compat_matrix` and `concurrency` give the claim tables behind `graph.compat` and `graph.concurrency`. `matrix_text` and `compat_text` render them.

### Critique records

`critique.rs` holds artistic critique records in an append-only file. `CRITIQUE_SCHEMA` is `"ontogen.motion-critique/1"` (`src/critique.rs:14`); its JSON schema is `assets/gen/schemas/motion-critique.schema.json`, with `$id` `https://ontogen.dev/schemas/motion-critique/1`. `Aspect` has fourteen values, from `PoseAppeal` and `Silhouette` through `Timing`, `Spacing`, `Rhythm`, `Anticipation`, `FollowThrough` and `EmotionalProgression` to `Coherence` and `Overall`. `Verdict` is `Works`, `Weak` or `Fails`. `ObservationStatus` is `Open`, `Addressed`, `Resolved` or `Persists`, derived per branch from the revision chain. `validate_observation`, `parse_critique`, `load_critique` and `write_critique` handle the file.

### Compare, attribution and deformation

- `compare.rs`: `diff_motion(a, b, opts) -> Result<MotionDiff>` (`src/compare.rs:159`) compares two sample sets evaluated against the same creature, landmark by landmark, by matched events, contacts, rhythm signals and diagnostics. `element_id` maps an address to an element id.
- `attribution.rs`: `moved_channels` lists the body channels that moved most in an interval. `candidates` and `deep_attribution` remove candidates one at a time and in pairs, through `Removal` values (`MuteLayer`, `RemoveSource`, `RemovePoseChannel`, `DisableConstraint`, `BypassDynamic`, `NeutralStyle`), and re-measure through a recompile supplied by the caller.
- `deformation.rs`: `deformation(set, deformer, opts)` (`src/deformation.rs:154`) turns sampled frames into named poses, measures them and judges them with `thrum-gen-deform`. The module adds only time. `pose_name(performance, t)` names a pose.

### Derivatives, rhythm, trajectory

- `derivative.rs`: `derivatives(set, watch, frame)` gives displacement, velocity, acceleration and jerk on the pure grid. `detect_events` returns `MotionEvent` values for the discontinuities the continuity and loop checks test. `dominant_cycle` finds the period of a subject's motion over an interval.
- `rhythm.rs`: `rhythm(set, opts, th) -> Result<RhythmReport>` (`src/rhythm.rs:384`): holds and moves per part, onset order between parts in their parent frames, follower lag, move shape and the fast-to-slow contrast, and a pose-space twinning score. `walk_quality` summarises a gait. The output is signals, not verdicts.
- `trajectory.rs`: `trajectory(set, landmark, frame, th)` (`src/trajectory.rs:89`) is a landmark's path with speed, tangent, curvature, moves with their spacing, and cusps.

### Overlays, scene, evidence

- `overlay.rs`: overlay plans, world-space geometry the runtime projects and draws. `trail_overlay`, `event_markers`, `gaze_overlay`, `line_of_action`, `contact_discs`, `footfall_map`, `ghost_times` and `plot_panel`. It holds colour constants such as `COLOR_PLANTED` and `COLOR_VIOLATED`, and it does no rendering: its module doc says "No pixels here."
- `scene.rs`: `scene_mesh(scene, footprint, cell)` gives the terrain from the scene's height and normal functions, plus its walkable boxes and discs as closed solids.
- `capture.rs`: `evidence_plan(set, finding, options)` gives the focused evidence for one finding: its padded interval, the times to show, the overlay and the box the camera fits. `find_finding` looks one up in a report.
- `package.rs`: `EvidencePackage` and `VariationSet` as data. `expand_variations` gives the candidate performances of a variation set, and `variation_branch` names the branch. `EVIDENCE_SCHEMA` is `"ontogen.motion-evidence/1"` (`src/package.rs:16`). `rhythm_signals` turns a rhythm report into package signals.
- `manifest.rs`: `EvidenceManifest` lists one `ManifestImage` per image a command produces, with `image_id` derived from the command, its arguments, the compile key and the pass.
- `retarget.rs`: `propose(perf, report, art)` (`src/retarget.rs:37`) turns a binding report into the ops that repair each issue where the repair is mechanical. Nothing is applied.
- `posediff.rs`: `pose_diff(set, a, b, top)` gives how the pose at one time differs from the pose at another, by channel, by landmark and as an RMS bone rotation.

### Thresholds

`constants.rs` names every threshold. `Thresholds` (`src/constants.rs:92`) holds a value per name and records which were overridden; every report echoes the set that was used. The constants are declared in one `constants!` table of `ConstantDef` values (`name`, `value`, `unit`, `meaning`).

## Source files

| Path | Role |
|---|---|
| `crates/thrum-gen-perform/src/lib.rs` | Crate root: `compile`, `sample`, `sample_channels`, `solve`, `expand`, `gaze`. |
| `crates/thrum-gen-perform/src/compile/mod.rs` | `compile` and the compile pass. |
| `crates/thrum-gen-perform/src/compiled.rs` | `CompiledPerformance` and its accessors. |
| `crates/thrum-gen-perform/src/eval/` | Layers, constraints, solve, contacts, style. |
| `crates/thrum-gen-perform/src/library/` | Cycle and gesture libraries. |
| `crates/thrum-gen-perform/src/types.rs` | `Subject`, `Select`, `CompileOptions`, `Frame`, `ControlFrame`, goals. |
| `crates/thrum-gen-behaviour/src/lib.rs` | Crate root and the list of re-exports. |
| `crates/thrum-gen-behaviour/src/performer.rs` | `Performer` construction and `intend`. |
| `crates/thrum-gen-behaviour/src/run.rs` | The performer's tick loop. |
| `crates/thrum-gen-behaviour/src/stage/` | The stage: `mod.rs`, `step.rs`, `decide.rs`, `types.rs`, `body.rs`, `schedule.rs`. |
| `crates/thrum-gen-behaviour/src/core/` | Cache, followers, style, placement. |
| `crates/thrum-gen-behaviour/src/repertoire.rs` | Ranking, selection, bridge search. |
| `crates/thrum-gen-behaviour/src/bind.rs` | Binding an intention to a template. |
| `crates/thrum-gen-intent/src/lib.rs` | The whole intent vocabulary. |
| `crates/thrum-gen-graph/src/model.rs` | `PerformanceGraph`, `GRAPH_SCHEMA`, `SynthesisMode`. |
| `crates/thrum-gen-graph/src/node.rs` | `Node`, `NodeKind`, `Contract`. |
| `crates/thrum-gen-graph/src/relationship.rs` | `Relationship`, `Mechanism`, phases. |
| `crates/thrum-gen-graph/src/selector.rs` | `Selector` and resolution. |
| `crates/thrum-gen-graph/src/ops.rs` | `GraphOp`, `apply_primitive`, `expand`. |
| `crates/thrum-gen-graph/src/revise.rs` | `GraphDocument` and its revisions. |
| `crates/thrum-gen-graph/src/validate.rs` | `validate`, `validate_with_templates`. |
| `crates/thrum-gen-graph/src/compat.rs` | `compatibility`, `Compatibility`, claim timelines. |
| `crates/thrum-gen-graph/src/lookup.rs` | Relationship lookup by specificity. |
| `crates/thrum-gen-relate/src/lib.rs` | Crate root and the list of re-exports. |
| `crates/thrum-gen-relate/src/context.rs` | `RelateContext`. |
| `crates/thrum-gen-relate/src/measure.rs`, `classify.rs` | Physical state and classification. |
| `crates/thrum-gen-relate/src/realise.rs` | Posture realisation. |
| `crates/thrum-gen-relate/src/resolve.rs` | `resolve`, `Resolution`, `check_graph`. |
| `crates/thrum-gen-relate/src/bridge.rs` | `synthesize`, `Bridge`. |
| `crates/thrum-gen-observe/src/lib.rs` | Crate root and the list of modules. |
| `crates/thrum-gen-observe/src/sample.rs` | `sample_set`, `SampleSet`, `Which`. |
| `crates/thrum-gen-observe/src/validators.rs` | `run_validators` and the validator families. |
| `crates/thrum-gen-observe/src/diagnose.rs` | `diagnose`, `DiagnosisReport`. |
| `crates/thrum-gen-observe/src/coverage.rs`, `continuity.rs` | Coverage and boundary continuity. |
| `crates/thrum-gen-observe/src/critique.rs` | Critique records. |
| `crates/thrum-gen-observe/src/constants.rs` | `Thresholds` and `ConstantDef`. |
| `assets/gen/graph/` | Graphs, relationship specs and motion templates. |
| `assets/gen/schemas/graph.schema.json`, `intention.schema.json`, `observation.schema.json`, `finding.schema.json`, `motion-critique.schema.json` | JSON schemas for the graph, the intention, observations, findings and critiques. |

## Wired into Thrum

Searches run with `grep -rn "thrum_gen_<x>\|thrum-gen-<x>" crates --include=*.rs --include=*.toml`, results under `crates/thrum-gen-` dropped.

**(a) Direct calls from Thrum code outside `crates/thrum-gen-*`.** None of the six is named by any crate outside `crates/thrum-gen-*`. The search returned no results for `thrum_gen_perform`, `thrum_gen_behaviour`, `thrum_gen_intent`, `thrum_gen_graph`, `thrum_gen_relate` or `thrum_gen_observe` in any file outside the vendored crates.

The only Thrum crate that reaches these crates is `crates/thrum-tools`, through `thrum-gen-runtime`:

- `crates/thrum-tools/Cargo.toml:22` depends on `thrum-gen-runtime`.
- `crates/thrum-tools/src/tools_gen.rs:11` imports `thrum_gen_runtime::{execute, CommandRequest, Session as GenSession}`, and `tools_gen.rs:48` calls `execute(state.runtime(root), request)`. Every `gen.*` tool, including `gen.command`, goes through `dispatch`, which passes the runtime's command name.
- `crates/thrum-tools/src/lib.rs:31` registers `tools_gen::specs()` in the tool registry.

**(b) Vendored but unused by any crate outside `crates/thrum-gen-*`.** No crate outside the vendored set names any of the six, so each is vendored and reached only through the runtime's commands or through a vendored crate that is itself unused. Grouped:

- Reached only through `thrum-gen-runtime`, which depends on all six (`crates/thrum-gen-runtime/Cargo.toml:18-21` for perform, graph, relate and observe; `:27` for intent; `:28` for behaviour). Its source uses each of them: `perform` in 22 files and 45 lines (for example `crates/thrum-gen-runtime/src/commands/graph_cmds.rs:18` imports `observe`, `sample`, `start_state_doc_at` and `SIM_DT` from `thrum_gen_perform`); `observe` in 17 files and 60 lines (for example `crates/thrum-gen-runtime/src/commands/motion_bake_cmds.rs:16` imports `contacts` and `Thresholds` from `thrum_gen_observe`); `graph` in 8 files and 29 lines (`graph_doc_cmds.rs:15`); `relate` in 8 files and 26 lines (`graph_doc_cmds.rs:20` imports `check_graph` and `ResolveCache`); `behaviour` in 6 files and 13 lines (`crates/thrum-gen-runtime/src/commands/perform_run.rs:10` imports `Performer`, and `stage_cmds.rs:21` imports the `stage` types); `intent` in 4 files and 12 lines (`perform_draw.rs:18` imports `PerformerEvent`).
- Dependencies of a used crate but not themselves used: `thrum-gen-intent` and `thrum-gen-behaviour` also appear as dependencies of `thrum-gen-runtime`, so they are reached through it and not called by Thrum directly.
- Dependencies of unused crates: `thrum-gen-mind-demo` (`crates/thrum-gen-mind-demo/Cargo.toml:10`, uses `thrum_gen_intent` at `src/lib.rs:12`) and `thrum-gen-perform-bridge` (`crates/thrum-gen-perform-bridge/Cargo.toml:17`, uses `thrum_gen_behaviour` at `src/performer.rs:13`) have no dependents outside `crates/thrum-gen-*`, so nothing outside the vendored set reaches them.

**Reachability from Thrum.** The functions of these six crates are reachable from Thrum only through the runtime's commands, and those commands are reachable only through the `gen.*` tool family. No Thrum crate imports a function from these six directly.
