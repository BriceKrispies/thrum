# Animation: procedural pose, gaze and emotion

`crates/thrum-gen-animation` turns a semantic request into a skeletal pose for whatever body the anatomy graph describes. A caller states an intention (`walk`, `look` at a point, `express` a feeling, `sit`, `rest`) and the crate returns a `Pose`: one local transform per bone, plus morph weights. There are no authored clips and no per-species bone rotations. Stride, cadence, body height and foot paths come from the body itself (leg lengths, mass, limb proportions), and the legs are solved with inverse kinematics against planted foot targets.

On top of the base motion a request can layer three things, applied in this order:

1. An **emotion** (`request.emotion`): face controls and body language, usable with any animation.
2. The **life layer** (on by default): attention, an internal state, and a face that follows that state. With no emotion the face is whatever the situation produces, not a blank face.
3. **Gaze** (`look_at`) and bone **overrides**, applied last.

The crate also exposes `react`, a pure mapping from a stimulus to an emotion and an animation, and two measurement functions, `motion_report` and `liveness_report`.

Conventions follow the rest of the repository: +Y up, the creature faces +Z, +X is its left, lengths in metres, quaternions `[x, y, z, w]`.

Size, measured this session with `wc -l` over `src/*.rs` and `src/life/*.rs`: 5,614 lines in 17 files.

## Pieces

| Module | Contents |
|---|---|
| `lib` | The public entry points, the animation names, the gait-plan rule (`locomotion_of`) and the error codes. |
| `params` | `AnimParams` (a `BTreeMap<String, f32>`), `default_params`, and the clamped parse into the internal `P`. |
| `model` | The body model built from the rig and graph: legs, arms, ears, face controls, joint ranges and the body family. |
| `gait` | Walk, trot and run: stride, cycle, duty, the hip vault table, the leg fit and the foot paths. |
| `keys` | Key-pose tables for quadruped and biped gaits, sampled by a periodic Catmull-Rom spline. |
| `channels` | The additive motion channels of each animation: idle, stance, sit, rest, express and the gait channels. |
| `ik` | The analytic two-bone leg solve, with repeated aiming to land the foot on its target. |
| `pose` | Builds the bone transforms from the channels, applies joint limits and caps squash and stretch. |
| `spring` | A second-order chain integrator for secondary motion (tail, ears, neck), stepped at 1/120 s. |
| `emotion` | The emotion table, intensity and personality gain, face-control targets, blend shapes and eye aiming. |
| `life` | The life layer: `attention.rs` (fixations, saccades, blinks), `state.rs` (the internal state), `face.rs` (state to face). |
| `react` | `react`: a stimulus, personality and state to a `Reaction`. |
| `report` | `motion_report` and `emotion_report`: foot contact and joint measurements over a cycle. |
| `liveness` | `liveness_report`: measured gaze, saccade, blink and head-lead statistics over a window. |

## Public interface

| Item | Signature (abridged) | Purpose |
|---|---|---|
| `evaluate` | `(rig, graph, params, request) -> Result<Pose>` | The pose for one request at `request.time`. Accepts `bind` as well as the names below. |
| `clip_duration` | `(rig, graph, params, animation) -> Result<f32>` | Loop length of a looping animation, or blend-in time plus one breath for `sit` and `rest`. Does not accept `bind`. |
| `bake_clip` | `(rig, graph, params, animation, fps) -> Result<AnimationClip>` | Samples an animation at `fps` frames per second. |
| `gait_info` | `(rig, graph, params, animation) -> Result<GaitInfo>` | Stride, cycle, speed, duty and per-foot touch-down phases of `walk`, `trot`, `run` or `turn`. |
| `stance` | `(rig, graph, params) -> Result<Pose>` | The characteristic standing pose (the same pose `evaluate` returns for `stance`). |
| `supported_animations` | `(locomotion: &str) -> Vec<&'static str>` | The animation names valid for a gait plan. |
| `locomotion_of` | `(graph) -> &'static str` | The gait plan of a graph: `quadruped`, `biped`, `multiped` or `none`. |
| `default_params` | `(locomotion: &str) -> AnimParams` | Every parameter name with its default. The argument is ignored. |
| `react` | `(params, stimulus: &Stimulus) -> Reaction` | The response to a stimulus. |
| `motion_report` | `(rig, graph, params, animation) -> Result<MotionReport>` | Foot contact and joint measurements of one animation. |
| `emotion_report` | `(rig, graph, params, emotion, intensity) -> Result<EmotionReport>` | Measurements of one emotion at one intensity. |
| `liveness_report` | `(rig, graph, params, request, seconds, fps) -> Result<LivenessReport>` | Gaze, saccade, blink and head-lead statistics over a window of the motion. |
| `EMOTIONS` | `[&str; 8]` | `neutral`, `curiosity`, `happiness`, `fear`, `anger`, `fatigue`, `affection`, `alertness`. |

The re-exports in `lib.rs` are `EMOTIONS`, `default_params`, `AnimParams`, `react`, `Reaction`, `Stimulus`, `emotion_report`, `motion_report`, `EmotionReport`, `FootReport`, `MotionReport`, `liveness_report`, `LivenessReport`, and the liveness statistics types `BlinkStats`, `EyeHeadLead`, `GazeDrift`, `SaccadeStats`, `Spread` and `StateRanges`.

### The request

`AnimationRequest` is defined in `thrum-gen-core` (`crates/thrum-gen-core/src/artifact.rs`). Its fields are:

| Field | Meaning |
|---|---|
| `animation` | `bind`, `idle`, `stance`, `walk`, `trot`, `run`, `turn`, `sit`, `rest`, `look` or `express`, as allowed by the body's gait plan. |
| `time` | Seconds into the animation. A non-finite value is read as 0. |
| `speed` | Metres per second for a gait. `None` is the creature's natural speed. |
| `turn` | `-1` (right) to `1` (left). For `turn`, a request of 0 is read as 1. |
| `look_at` | A model-space point the head should face. Layered on any animation. |
| `expression` | `alert`, `happy`, `shy` or `shake` for `express`; defaults to `happy`. |
| `overrides` | Bone id to extra rotation in degrees about local X, Y and Z, applied last as `local * Rx * Ry * Rz`. |
| `emotion` | `{ name, intensity }`, layered on any animation. |
| `points_of_interest` | Model-space points the creature may attend to, each with a salience. |

The result of `evaluate` has one local transform per bone with unit quaternions, finite values and scale `[1, 1, 1]`, and an identity root. Quaternion signs are chosen in the hemisphere of the bind rotation, so a looping animation returns identical components one period later.

### Errors

| Code | Raised by | Cause |
|---|---|---|
| `animation.unknown` | `lib.rs` | The animation name is not valid for the body's gait plan. The hint lists the valid names. |
| `animation.unknown_expression` | `lib.rs` | `expression` is not one of the four names. |
| `animation.unknown_emotion` | `emotion.rs` | `emotion.name` is not in `EMOTIONS`. Checked even at intensity 0. |
| `animation.unknown_bone` | `lib.rs` | An `overrides` key is not a bone of the rig. |
| `animation.rig_mismatch` | `model.rs` | A graph segment has no bone in the rig, or the rig is empty. |
| `animation.invalid_fps` | `lib.rs` | `bake_clip` was given an fps outside `1..=240`. |
| `animation.no_gait` | `lib.rs` | `gait_info` was asked for an animation that has no gait. |

## Body plan

`locomotion_of` reads the body's structure, not a family label. It counts the weight-bearing limb structures (through `thrum_gen_core::body_plan`, `crates/thrum-gen-core/src/body_plan.rs`), and the doc comment on `locomotion_of` in `lib.rs` gives the mapping: none gives `none`, one gives `biped`, two gives `quadruped`, three or more gives `multiped`. The animation crate never reads `graph.family`. `default_params` takes a `locomotion` argument but ignores it.

| Plan | Animations |
|---|---|
| `quadruped` | `idle`, `stance`, `walk`, `trot`, `run`, `turn`, `sit`, `rest`, `look`, `express` |
| `biped` | As `quadruped`, without `trot` |
| `none`, `multiped` | `idle`, `rest`, `look`, `express`. No gait is implemented, so `walk`, `trot`, `run`, `turn` and `sit` are refused. |
| any other value | Nothing. |

`evaluate` accepts `bind` in addition. `clip_duration`, `bake_clip` and `gait_info` do not.

`react` takes no body, so the animation it returns (`idle`, `walk`, `run`, `sit`, `rest` or `look`) is not checked against the body's gait plan. A caller that plays a reaction on a `none` or `multiped` body must check the name against `supported_animations` first.

## Parameters

`default_params` returns every name below with its default. `P::parse` clamps each value to the range shown. Unknown names are ignored. A non-finite value is replaced by the default.

| Name | Default | Clamp | Effect |
|---|---|---|---|
| `stride_scale` | 1.0 | 0.1 to 3.0 | Multiplies stride length. |
| `body_drop_max` | 0.2 | 0 to 0.3 | Largest share of the hip height the body may be lowered by to let the legs reach. |
| `step_height` | 0.25 | 0 to 0.8 | Swing lift as a fraction of leg length. |
| `cadence_scale` | 1.0 | 0.2 to 4.0 | Divides the natural cycle time. |
| `bounce` | 0.5 | 0 to 2 | Vertical bob of the body. |
| `spine_sway` | 0.5 | 0 to 2 | Lateral sway along the spine. |
| `tail_sway` | 0.5 | 0 to 2 | Tail wave amplitude. |
| `head_bob` | 0.5 | 0 to 2 | How much the head counter-rotates the body's motion. |
| `ear_twitch` | 0.4 | 0 to 2 | Size of ear twitches. |
| `posture` | 0.0 | -1 to 1 | Tall (+1) or low (-1). The personality boldness shifts it further. |
| `personality.boldness`, `.sociability`, `.energy`, `.curiosity`, `.calm`, `.affection` | 0.5 | 0 to 1 | Personality axes. |
| `stance.seed` | 0 | rounded | Integer seed of the stance asymmetry and of the life layer's event schedule. |
| `limp.<node id>` | absent | 0 to 1 | That leg takes shorter steps. |
| `state.fatigue` | 0 | 0 to 1 | Condition. Read by the internal state and by `react`. |
| `state.growth`, `state.elder` | 1, 0 | 0 to 1 | Youth and old age, read by the internal state. |
| `social.bonding` | 0 | -1 to 1 | Read by `react` only. |
| `life` | 1 | 0 to 1 | The life layer is on when the value is at least 0.5. |

## Gait

Only `walk`, `trot`, `run` and `turn` have a gait. `turn` is a walk with a yaw command.

### Gait constants

`Kind` is `Walk`, `Trot` or `Run` (`gait.rs`). Each has a stride constant `k` in units of leg length and a cycle constant `c` in `cycle = c * sqrt(L / g)`, with `g = 9.81`.

| Gait | `k` | `c` |
|---|---|---|
| walk | 0.9 | 3.4 |
| trot | 1.25 | 2.8 |
| run | 1.6 | 2.2 |

Stride, cycle and speed, as `make_gait` computes them:

* `stride = stride_scale * k * L * (1 - 0.05 * heft) * (1 + 0.3 * (boldness - 0.5))`.
* Natural cycle is `c * sqrt(L / g) / (cadence_scale * (1 + 0.6 * (energy - 0.5)) * (1 + 0.25 * (0.5 - boldness)))`, clamped to `0.2..4.0` s.
* With a requested speed `v`, the cycle is `stride / v`, clamped to `0.2..4.0` s. The stride is kept.
* `speed = stride / cycle`.
* `width = 0.03 * L * heft` (the lateral offset of each foot from its bind position).
* `bounce_f = max(0.1, (1 - 0.18 * heft) * (1 + (energy - 0.5)))`.
* The yaw rate of `turn` is `omega = turn * speed / (2.5 * L)`.

`L` is the mean hip-to-foot-anchor distance over the supporting legs. `heft` is `log2(mass / (250 * L^3))`, clamped to `-2..2`, and is 0 when the graph has no mass (`model.rs`).

Duty, the share of a cycle a foot spends on the ground, is `clamp(base + per_heft * heft, lo, hi)`:

| Body, gait | `base` | `per_heft` | `lo` to `hi` |
|---|---|---|---|
| quadruped walk | 0.65 | 0.04 | 0.55 to 0.80 |
| quadruped trot | 0.52 | 0.015 | 0.50 to 0.58 |
| quadruped run | 0.40 | 0.02 | 0.28 to 0.50 |
| biped walk | 0.60 | 0.04 | 0.50 to 0.75 |
| biped run | 0.38 | 0.02 | 0.25 to 0.48 |

Fixed constants that shape the fit and the foot paths:

| Constant | Value | Role |
|---|---|---|
| `GAIT_REACH_USE` | 0.97 | Share of a leg's reach that the gait may use at the key heights. |
| `MIN_LEG_F` | 0.85 | Smallest share of the stride a leg is shortened to when it cannot reach the full stride. |
| `MIN_STRIDE_F` | 0.3 | Smallest share of the nominal stride the stride fit may shorten to. |
| `VAULT_N` | 32 | Samples of the hip vault table over one cycle. |
| `BELLY_DROP_SHARE` | 0.4 | Largest share of the belly's clearance the body is lowered by. |
| `MIN_SEPARATION` | 0.2 | Smallest gap between same-side fore and hind ankles, as a share of trunk length. |
| `TOE_START`, `TOE_AMP` | 0.72, 0.32 rad | Where the heel starts to roll up, and the roll at toe-off. |
| `LAND_TOLERANCE` | 0.003 | Largest miss, as a share of leg length, for a leg to count as reaching its target. |

### Touch-down phases

Each supporting leg has a touch-down phase `frac(t / cycle - phase)`. The leg is on the ground while that value is below `duty`. `gait_info` reports the phases as `foot_phases`, a list of `(leg node id, phase)`. The phase of each leg is set by `leg_phase` (`gait.rs`).

| Gait | Phases |
|---|---|
| quadruped walk | Four-beat lateral sequence. Hind left 0, front left 0.25, hind right 0.5, front right 0.75. |
| quadruped trot, run | Diagonal pairs. Front left and hind right at 0, front right and hind left at 0.5. |
| biped walk, run | Left 0, right 0.5. |

### Key poses

Walk, trot, run and turn are defined by key poses rather than sinusoids on bones. `keys.rs` holds one `KeySet` per family and gait (quadruped walk, trot and run; biped walk and run). Each channel has four keys per half stride, and a periodic Catmull-Rom spline through the eight keys of the full cycle gives the value at any phase. The antisymmetric channels repeat negated in the second half.

| Channel | Meaning |
|---|---|
| `vert` | Pelvis height offset, in leg lengths. |
| `flex` | Spine flexion, positive with the chest down. |
| `comp` | Trunk length change, in leg lengths. |
| `nod` | Head and neck pitch, positive with the head down. |
| `roll` | Pelvis roll toward the loaded side (antisymmetric). |
| `shift` | Lateral body shift over the support legs (antisymmetric). |
| `yaw` | Pelvis yaw (antisymmetric). |
| `chest_yaw` | Chest counter-yaw against the pelvis (antisymmetric). |
| `chest_roll` | Shoulder drop on the loaded side (antisymmetric). |
| `tail` | Tail base swing that drives the tail's spring chain (antisymmetric). |

### Hip vault and leg fit

`make_gait` fits the legs to the key heights (`fit_legs`, `gait.rs`). The result is stored in the gait as `base_drop`, a 32-sample lowering table `vault` (`VAULT_N`), a per-leg stride fraction `leg_f` (never below `MIN_LEG_F`, 0.85), and an upward scale `up_scale` on the key excursion. Those fields drive the hip height and the stance length of each leg. A leg that cannot reach the full stride shortens its stance rather than sliding its foot.

### Foot paths

A stance moves the foot straight back at the body speed, through its bind position at mid-stance. A swing lifts the foot by `step_height` of leg length, with the knee folding. The toe roll uses `TOE_START` and `TOE_AMP`, and the swing's toe pitch uses `SWING_PITCH` (`gait.rs`, `swing.rs`). A turn yaws the body at the `omega` of the gait.

### Inverse kinematics

Each leg is solved analytically against its foot target (`ik.rs`). The distance to the target is clamped to `0.98` of the leg's maximum reach, and the ankle is clamped to `0.98` of its joint range. When the solved foot misses its target, the solve is re-aimed up to 10 times (`AIM_PASSES`), with a tolerance of 1e-5 m (`AIM_TOLERANCE`), and the solution closest to the target is kept.

## Life layer

When the layer is on, every animation except `bind` and `stance` looks at things (`life::runs_on`). Gaze is a sequence of fixations separated by saccades. The events come from a seeded generator (splitmix64, `life/mod.rs`), whose seed is the individual's `stance.seed` mixed with the request.

### Fixation kinds

`attention.rs` defines the kinds of fixation target: `Path` (the look-ahead point on the path), `Ground` (the ground ahead), `Side` (off to one side), `Wander` (nothing in particular), `Poi(index)` (a request point of interest) and `Forced` (a `look_at` target, or the `look` scan).

### Saccades and the head

| Quantity | Value | Source |
|---|---|---|
| Saccade duration | `0.021 + 0.0022 * amplitude_deg` s | `saccade_duration` |
| Head movement duration | `0.2 + 0.005 * degrees` s | `head_duration` |
| Head share of a gaze shift | 0.8 | `HEAD_SHARE` |
| Head caps | 45 degrees of yaw, 25 of pitch | `HEAD_YAW_CAP`, `HEAD_PITCH_CAP` |
| Ear cap | 25 degrees | `EAR_CAP` |
| Schedule block | 20 s | `BLOCK` |

Live evaluation lays the events out in independent 20 s blocks, so a pose at time `t` needs two blocks of work and never a replay from zero. `Clock::Loop` lays the schedule out so that a baked loop closes exactly. A baked loop shorter than 3 s (`BLINK_MIN_LOOP`) carries no blinks (`blinks`, `life/attention.rs`).

### Blinks

Blink intervals are log-normal, with the minimum spacing `BLINK_GAP` (0.6 s) and a clearance `BLINK_EDGE` (0.4 s) from block edges. Saccades of large amplitude can bring a blink with them.

### Internal state

The state has four continuous variables: arousal, comfort, fatigue and curiosity (`life/state.rs`). Each relaxes toward a set-point with its own time constant: arousal 2.5 s, comfort 3 s, curiosity 4 s, and fatigue slowly, over 120 s (`TAU_TIRING`). The reference state, where the creature shows its bind face, is arousal 0.35, comfort 0.2, fatigue 0 and curiosity 0.5 (`REFERENCE`). Each variable is clamped to its range.

### State to face

The state drives face controls as offsets from the reference face: upper and lower lids, brows, inner brow ends, ears and jaw (`life/face.rs`). A creature without one of these controls skips that mapping. With an emotion, the state-driven face is weighted by `1 - intensity` and added to the emotion's own targets.

## Emotions

`request.emotion` names one of `EMOTIONS`. `emotion::activate` (`emotion.rs`) resolves it:

* An unknown name is `animation.unknown_emotion`, even at intensity 0.
* Intensity is clamped to `0..1`. Zero returns no emotion, so the base pose is returned unchanged.
* The effective intensity is `intensity * gain`, clamped to 1.25. The gain comes from the personality: fear `1 + 0.6 * (0.5 - boldness)`, anger `1 + 0.5 * (boldness - 0.5)`, alertness `1 + 0.3 * (boldness - 0.5)`, curiosity `1 + 0.6 * (curiosity - 0.5)`, happiness `1 + 0.4 * (energy - 0.5)`, fatigue `1 + 0.4 * (0.5 - energy)`, affection `1 + 0.6 * (affection - 0.5)`.

An emotion always applies both parts: face controls and body language. Face controls the rig lacks are skipped. An emotion sets the blend-shape weights in `Pose.morphs` by name, each scaled by intensity. Cycles of an emotion (blinks, wag, panting) are whole cycles of the animation's loop, so the body stays exactly periodic.

## Squash and stretch

`Transform.scale` carries squash and stretch along a bone's local Y. The stretch is clamped to `MAX_STRETCH` = 0.06 either way, and the cross scale is `1 / sqrt(1 + stretch)`, so the product of the three scale factors is 1 (`pose.rs`). The gait drives it on the neck and tail: the neck stretches by the trunk length change, clamped to plus or minus 0.04, and the tail by half of that (`channels.rs`). Emotions add their own squash (`emotion.rs`).

## Secondary motion

`spring::chain` integrates a chain of second-order stages (each with a natural frequency `omega` and a damping ratio `zeta`) driven by a periodic signal. It steps at `STEP` = 1/120 s, with between 8 and 4000 steps per period, and returns the state of each stage at a time. The tail, the ears and the neck use this for follow-through.

## Animations

| Name | Loop or duration | Behaviour |
|---|---|---|
| `idle` | 4 s (`IDLE_LOOP`) | Standing pose, breathing, weight shifts, glances, tail and ear motion. The feet stay planted. |
| `stance` | static | The characteristic standing pose: an S-shaped line of action, with asymmetry from `stance.seed`. |
| `walk`, `trot`, `run` | one gait cycle | The gaits above. |
| `turn` | one gait cycle | A walk in a tight arc. `turn` is 1 unless `request.turn` is non-zero. |
| `sit` | blend 1 s (`SIT_BLEND`), then breathing every 2 s | Blends from standing to seated, then holds. |
| `rest` | blend 1.5 s (`REST_BLEND`), then breathing every 3 s | Lies down. Each foot slides forward just far enough for its leg to fold. |
| `look` | 8 s (`LOOK_LOOP`) | Turns the head toward `look_at`, or scans left and right and up and down without a target. |
| `express` | 4 s (`EXPRESS_LOOP`) | One of `alert`, `happy`, `shy`, `shake`. |

`bind` is the bind pose, plus `look_at`, `overrides` and any emotion.

## Reactions

`react` (`react.rs`) maps a `Stimulus` (`kind`, `intensity`) to a `Reaction`. The stimulus kinds it reads are `stranger`, `owner`, `food`, `loud_noise`, `threat`, `play`, `touch` and `rest`. Any other kind returns a neutral idle with no movement and no recovery. A `Reaction` gives an `Emotion`, an animation name, an `approach` value from `-1` (retreat) to `1` (approach), and `recovery_seconds`. The mapping reads personality from `personality.*`, `state.fatigue` and `social.bonding`.

## Measurement

`motion_report` samples an animation at 120 points (`SAMPLES`) over one cycle and reports, for each supporting foot (`FootReport`), whether it has a stance, its largest slide speed while planted, its lowest anchor height, its deepest penetration, and its highest lift. The `MotionReport` gives the animation name, duration, sample count, the feet, joint-limit clamps, the largest hip-to-ankle stretch, the largest target miss, the root-mean-square slide speed, the slide per cycle, and the pelvis's vertical and lateral ranges. `emotion_report` measures one emotion at one intensity.

`liveness_report` runs a request over a window and reports gaze drift (`GazeDrift`), saccade counts, amplitudes and durations (`SaccadeStats`), the eye-head lead (`EyeHeadLead`), blink statistics (`BlinkStats`) and the ranges of the internal state (`StateRanges`), each spread as min, median and max (`Spread`).

## Source files

* `crates/thrum-gen-animation/Cargo.toml`
* `crates/thrum-gen-animation/src/lib.rs`: the entry points, the animation names, the errors and the gait-plan rule.
* `crates/thrum-gen-animation/src/params.rs`: `AnimParams`, `default_params` and the clamped parse.
* `crates/thrum-gen-animation/src/model.rs`: the body model.
* `crates/thrum-gen-animation/src/gait.rs`: the gait constants, duty and the leg fit.
* `crates/thrum-gen-animation/src/keys.rs`: the key-pose tables and the spline.
* `crates/thrum-gen-animation/src/channels.rs`: the motion channels of each animation.
* `crates/thrum-gen-animation/src/ik.rs`: the leg solve.
* `crates/thrum-gen-animation/src/pose.rs`: the bone transforms and the stretch cap.
* `crates/thrum-gen-animation/src/spring.rs`: the chain integrator.
* `crates/thrum-gen-animation/src/emotion.rs`: the emotion table and the face and eye targets.
* `crates/thrum-gen-animation/src/life/mod.rs`, `life/attention.rs`, `life/state.rs`, `life/face.rs`: the life layer.
* `crates/thrum-gen-animation/src/react.rs`: the reactions.
* `crates/thrum-gen-animation/src/report.rs`: the motion and emotion reports.
* `crates/thrum-gen-animation/src/liveness.rs`: the liveness report.
* `crates/thrum-gen-animation/tests/animation.rs`, `crates/thrum-gen-animation/tests/life.rs`
* `crates/thrum-gen-core/src/artifact.rs`: `AnimationRequest`, `Pose`, `AnimationClip`, `Emotion`, `RigData`.
* `crates/thrum-gen-core/src/body_plan.rs`: the gait-plan rule.

For the rig that the animation crate reads, see [rig.md](rig.md).

## Wired into Thrum

Search, run from the repository root: `grep -rn "thrum_gen_animation\|thrum-gen-animation" crates --include=*.rs --include=*.toml`. After dropping the results under `crates/thrum-gen-`, nothing remains. No file outside `crates/thrum-gen-*` names the crate.

(a) Direct calls from Thrum code outside `crates/thrum-gen-*`: none.

(b) The crate is not unused. It is reached through `thrum-gen-runtime`, which `thrum-tools` depends on (`crates/thrum-tools/Cargo.toml:22`). `crates/thrum-tools/src/tools_gen.rs:11` imports `thrum_gen_runtime::{execute, ...}`, and the runtime's command handlers call this crate directly:

* `crates/thrum-gen-runtime/src/commands/handlers.rs:527` and `:529` (`clip_duration`, `gait_info`).
* `crates/thrum-gen-runtime/src/eval.rs:32` (`EMOTIONS`), `:391` (`clip_duration`), `:406` (`motion_report`), `:544` (`gait_info`).
* `crates/thrum-gen-runtime/src/synth.rs:382` (`evaluate`), `:397` (`bake_clip`).
* `crates/thrum-gen-runtime/src/commands/behaviour_cmds.rs:45` (`react`), `:123` (`evaluate`), `:177` (`motion_report`), `:183` (`liveness_report`).
* `crates/thrum-gen-runtime/src/qc.rs:552` (`locomotion_of`).

Being a Cargo dependency is not a call. Inside the family, `thrum-gen-perform` calls it in `compile/mod.rs:637` (`default_params`) and `eval/layers.rs:81` (`evaluate`). `thrum-gen-behaviour/src/reaction.rs` names `thrum_gen_animation::Reaction` only in a doc comment.

The facade `thrum-gen` does not reach this crate: its `Cargo.toml` lists no `thrum-gen-animation` or `thrum-gen-locomotion` dependency.
