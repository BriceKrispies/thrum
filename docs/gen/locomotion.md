# Locomotion: plans for travel over a scene

`crates/thrum-gen-locomotion` turns a locomotion source into a **plan**: a root trajectory through the scene, a contact sequence with a place and a time for every footfall, and body and channel tracks. The plan is data. It is not a pose and it is not evaluated here. A plan is a `MotionPlan` (`types.rs`) that evaluation and observation consume.

The crate is organised around four mechanisms and two authored-motion planners:

* `legged` plans gaits for bodies with at least two supports. It covers `walk`, `trot`, `run`, `pace` and `bound`.
* `undulate` plans slithering for a body with no supports and an axial chain.
* `steps` (`plan_steps`, `plan_foot_steps`) plans authored footsteps, with a start trigger, a lift, an ease and an optional drag for each step.
* `leap` (`plan_leap`) plans a jump: a push-off, a ballistic arc and a landing. A leap is one footfall structure, with the same swing arc as a step.

The crate's doc comment states that every plan is a pure function of its request. Mechanisms are chosen from what the articulation contains, never from a family label.

Size, measured this session with `wc -l` over `src/*.rs`: 5,705 lines in 14 files.

## Pieces

| Module | Contents |
|---|---|
| `types` | The data of a plan: `StartState`, `SupportStartState`, `GaitState`, `MotionPlan`, `RootSample`, `Footfall`, `GaitSummary`, `PlanIssue`, `Slide`, and the constants `G`, `SAMPLE_DT`, `MIN_PHASE`, `PLAN_BEAT`. |
| `mechanism` | `PlanRequest`, the `Mechanism` trait, the registry `mechanisms()`, mode discovery `modes()`, and the entry point `plan()`. |
| `legged` | The `Legged` mechanism and `plan_legged`: the phase clocks, footfalls, body tracks and the settle at a stop. |
| `pattern` | Named gait patterns on girdles, the Froude interpolation for `auto`, the direction factor and the heft. |
| `clock` | The phase clocks of each support, the keeping-support rule (`min_planted`) and the stationary test (`STILL_SPEED`). |
| `root` | The root trajectory: the path, the speed profile, facing, pivots and turns on the spot, and the root height. |
| `drop` | The stance drop of the reference body and the stride fit. |
| `footfall` | Footfall placement on the ground, the reach check, and `rest_reach_report`. |
| `body` | The body tracks generated after the footfalls, and `actual_attachment`. |
| `swing` | Swing arcs (`swing_arc`, `swing_between`), the resumed swing of a moving start, and the foot's sole and toe angles. |
| `steps` | Authored steps: `FootStep`, `StepsRequest`, `FootStepsRequest`, `plan_steps`, `plan_foot_steps`, `foot_steps`. |
| `leap` | Leaps: `LeapRequest`, `LeapPlan`, `plan_leap`, `leap_start`. |
| `undulate` | The `Undulate` mechanism for limbless bodies: the trail, the curve and the joint tracks. |

## Public interface

| Item | Signature (abridged) | Purpose |
|---|---|---|
| `plan` | `(&PlanRequest) -> Result<MotionPlan>` | Plans a locomotion source with the first mechanism that applies. |
| `modes` | `(&Articulation) -> Vec<ModeInfo>` | The modes the body can use, with the mechanism and a reason for each. |
| `mechanisms` | `() -> Vec<Box<dyn Mechanism>>` | The registry, in fixed order: `Legged`, then `Undulate`. |
| `Mechanism` | `name`, `modes`, `plan` | The trait each mechanism implements. |
| `plan_steps` | `(&StepsRequest) -> Result<MotionPlan>` | Plans a `steps` source. |
| `plan_foot_steps` | `(&FootStepsRequest) -> Result<MotionPlan>` | Plans a list of `FootStep`s. |
| `foot_steps` | `(&StepsSource, &Timeline) -> Result<Vec<FootStep>>` | Resolves a `steps` source into `FootStep`s. |
| `plan_leap` | `(&LeapRequest) -> Result<LeapPlan>` | Plans a leap. |
| `leap_start` | `(&LeapSource, &Timeline) -> Result<f32>` | The start time of a leap. |
| `trace` | `(&PlanRequest) -> Result<Undulation>` | The undulation of a limbless body. |
| `swing_arc`, `swing_between` | `-> SwingArc` | The arc of one swing, from a footfall or from a swing end. |
| `actual_attachment` | `(art, rig, support, root, body) -> Option<[f32; 3]>` | Where a support's attachment is, given the root and the body tracks. |
| `rest_reach_report` | `(art, rig) -> Vec<(String, f32)>` | The rest ratio of each support at bind. |

The re-exports in `lib.rs` include the constants `DEFAULT_DROP_MAX` (0.12), `FIT_REACH` (0.95), `REST_RATIO_TARGET` (0.90) and `BODY_CHANNELS`.

### The request

`PlanRequest` (`mechanism.rs`) carries everything a plan is a function of:

| Field | Type or meaning |
|---|---|
| `articulation` | `&Articulation` (from `thrum-gen-rig`, `crates/thrum-gen-rig/src/articulate.rs:31`). |
| `rig` | `&RigData`. |
| `scene` | `&Scene` (from `thrum-gen-motion`): ground, surfaces and targets. |
| `timeline` | `&Timeline`: the resolved beats, against which the source's time references are read. |
| `source` | `&LocomotionSource` (from `thrum-gen-motion`). |
| `style` | `&Style` (from `thrum-gen-motion`). |
| `start` | `StartState`: where the creature is and how it is moving at `t0`. |
| `t0` | Seconds. |
| `t1` | `Option<f32>`: the explicit span end. `None` when the span is derived from the plan. |

`plan` returns `locomotion.path` when the span is not finite or ends before it starts, and when the start placement is not finite.

### Start state

`StartState` (`types.rs`) is the motion at `t0`, so a plan can begin mid-stride:

| Field | Meaning |
|---|---|
| `root` | `Placement` (from `thrum-gen-motion`): position and heading. |
| `velocity` | Ground-plane velocity `[x, z]`, m/s. |
| `yaw_rate` | rad/s. |
| `supports` | One `SupportStart` per support. A missing support is planted at its rest place. |
| `gait` | `Option<GaitState>`. `None` when the creature is not in a gait. |

`SupportStartState` is an internally tagged enum (`kind`, snake case):

| Variant | Fields | Meaning |
|---|---|---|
| `planted` | `position` | On the ground, stance continues until the clock lifts it. |
| `swinging` | `from`, `to`, `progress`, `lift`, `duration` | Mid-swing. `progress` is 0 to 1 along the swing. A zero `lift` or `duration` means the defaults. |
| `free` | `position` | In the air, not in a swing. |
| `resting` | `position` | On the ground, held without slip, not bearing weight. |

`GaitState` carries `mode` and `clocks`, the phase integrator of each support as `(support, theta)` in cycles. A plan continues the clocks only when its resolved mode equals `mode`.

## Plan output

`MotionPlan` (`types.rs`):

| Field | Meaning |
|---|---|
| `source`, `mechanism`, `mode` | The source id, the mechanism that planned it and the resolved mode. |
| `gait` | `GaitSummary`: `pattern`, `stride`, `cycle`, `duty`, `speed`, `phases`, `drop`, `drop_fraction`, `stride_fit`, `bounce`, `drop_end`. |
| `duration` | Seconds from `t0` to the end of the plan, including any settle. |
| `root` | `RootSample`s every 1/60 s: `t`, `position` (with `y` the root height), `heading`, `speed`, `yaw_rate`, `arc`. |
| `footfalls` | `Footfall`s: `support`, `index`, `touch_down`, `lift_off`, `position`, `normal`, `pinned`, `adjusted`, `bearing`. |
| `tracks` | Body, chain, joint and effector tracks, keyed in absolute seconds. |
| `issues` | `PlanIssue`s: `code`, `message`, `subjects`, `time`, `value`. |
| `distance` | Distance covered. |
| `end`, `end_state` | The last root sample, and the `StartState` a following source starts from. |
| `slides` | `Slide`s: a support dragged along the ground. These are not footfalls. |

`MotionPlan::footfalls_of` returns the footfalls of one support in index order. `MotionPlan::has_issue` tests for an issue code. `MotionPlan::root_at` returns the root sample nearest a time.

## Mechanisms

`mechanisms()` (`mechanism.rs:38`) returns `Legged` and then `Undulate`. `plan` tries them in that order and uses the first whose `modes` are non-empty for the body, or whose mode matches the request. `mode = "auto"` takes the first mechanism that applies. A request for a mode no mechanism provides returns `locomotion.no_mode`, and the hint lists the modes the body can use.

| Mechanism | Applies when | Modes | Source |
|---|---|---|---|
| `legged` | At least two supports. | `walk`, `trot`, `run`, `pace`, `bound` | `legged.rs:34`, `pattern.rs:12` |
| `undulate` | No supports, and the trunk, spine and tail chains plus one give at least four joints. | `slither` | `undulate.rs:104` |

`steps` and `leap` are not in the registry. `plan_steps`, `plan_foot_steps` and `plan_leap` are called directly, and they produce `Footfall`s with the same fields as a legged plan.

## Legged gaits

### Patterns on girdles

Supports are grouped into girdles, ordered from rear to front. A pattern gives every support a touch-down phase in `0..1`. `named_pattern` (`pattern.rs:58`) holds the numbers. `N` is the number of girdles, and the rows are the lag, the pair offset, stride per leg length, the cycle constant `c` in `c * sqrt(L / g)`, and the duty:

| Pattern | Lag | Pair | Stride / L | `c` | Duty, one girdle: base, per heft, range | Duty, several girdles: base, per heft, range |
|---|---|---|---|---|---|---|
| `walk` | `1 / (2N)` | 0.5 | 0.9 | 3.4 | 0.60, 0.04, 0.50 to 0.75 | 0.65, 0.04, 0.55 to 0.80 |
| `trot` | 0.5 | 0.5 | 1.25 | 2.8 | 0.45, 0.02, 0.40 to 0.55 | 0.52, 0.015, 0.50 to 0.58 |
| `run` | 0.5 | 0.5 | 1.6 | 2.2 | 0.38, 0.02, 0.25 to 0.48 | 0.40, 0.02, 0.28 to 0.50 |
| `pace` | 0 | 0.5 | 1.1 | 3.0 | 0.55, 0.02, 0.45 to 0.65 | 0.55, 0.02, 0.45 to 0.65 |
| `bound` | 0.5 | 0 | 1.5 | 2.4 | 0.40, 0.02, 0.28 to 0.50 | 0.40, 0.02, 0.28 to 0.50 |

A support's phase is `frac(lag * girdle_index + pair * side_index)`. `side_index` is 0 for a left or unpaired support and 1 for a right one. Phases are relative to the reference support, the rear-most left one.

The duty is `clamp(base + per_heft * heft, lo, hi)`. `heft` is `log2(mass / (250 * L^3))`, clamped to `-2..2`, and it is 0 when the body has no mass (`pattern.rs:76`).

### Auto and the Froude number

For `auto`, the pattern follows the Froude number `Fr = v^2 / (g L)`: walk below 0.4, trot from 0.6 to 2.2, run above 2.6, with every pattern number interpolated linearly across the gaps (`pattern.rs:14-19`). A named mode pins the pattern at every speed.

### Direction of travel

The stride is multiplied by a direction factor for travel that is not forward (`pattern.rs:86`). For an angle `t` between travel and heading, it is `1 - 0.5 * t / (pi / 2)` up to `pi / 2`, then `0.5 + 0.15 * (t - pi / 2) / (pi / 2)`. So forward travel is 1, sideways is 0.5, and backward is 0.65.

### Phase clocks

Each support has its own phase integrator `theta`, in cycles. The step frequency is the speed over the stride, with a floor `f_min = 0.35 / cycle_natural` while the root translates or turns (`pattern.rs:281`). A support touches down when its clock crosses an integer and lifts off when it crosses `n + duty`.

* A stance and a swing each last at least `MIN_PHASE` (0.08 s, `types.rs:16`). An event that would violate this is delayed.
* Speeds below `STILL_SPEED` (1e-3 m/s) count as not translating (`clock.rs:106`).

### Keeping support

`min_planted` (`clock.rs:111`) gives the fewest supports that must stay planted:

| Root state | Supports | Minimum planted |
|---|---|---|
| Not translating (turning, pivoting, settling) | up to four | all but one |
| Not translating | more than four | half of them, rounded up |
| Translating | one girdle | 1 |
| Translating | two or more girdles | half of them, rounded up, and at least 2 |

`legged.rs` closes any interval where too few supports are planted. Events closer than `EVENT_TOLERANCE` (1e-4 s) count as simultaneous. A gap shorter than `SHORT_GAP` (1/120 s) is closed by moving the touch-downs that end it, or by lengthening a stance. A gap that cannot be closed raises `plan.support_gap`, with its interval in the message.

### Start and settle

With no `gait` in the start state, the clocks begin so that a support starting a stance has at least 0.1 cycle of stance left (`clock.rs:212`). With `gait` set, the clocks continue from `GaitState.clocks` only when the resolved mode equals `GaitState.mode` (`legged.rs:112`).

A stop ends with a settle interval, during which the supports take their final squaring steps (`clock.rs:252`). `MotionPlan.duration` includes it.

## Root trajectory

`root.rs` builds the root trajectory from the path, the speed profile and the facing.

* **Path.** Waypoints are targets resolved in the scene (`resolve_target`, `root.rs:35`). `PathGeom::new(points, smooth)` (`root.rs:110`) rounds the corners, and the path is parameterised by arc length.
* **Speed limit by curvature.** `omega_max(v, L) = 1.5 * sqrt(G / L) + max(v, 0) / (1.2 * L)` (`root.rs:24`). A forward and a backward pass apply the acceleration and deceleration limits.
* **Turn on the spot.** `TURN_ON_SPOT_DEG` (25, `root.rs:21`): if the start heading differs from the first tangent by more than this, the plan begins with a turn on the spot.
* **Sampling.** `SAMPLE_DT` (1/60 s, `types.rs:14`) is the spacing of root samples and of the keys of generated tracks. `FINE_DT` (1/240 s, `root.rs:13`) is the finer step used inside the integrator. `MAX_PLAN_SECONDS` (600, `root.rs:19`) bounds a plan.

Facing is separate from the direction of travel, and the source chooses it. A tangent facing follows the path. A fixed facing turns to a world heading. A target facing faces a scene target while travelling. A track facing is keyed and not rate-limited.

## Stance drop and stride fit

`drop.rs` holds the stance drop and the stride fit.

| Constant | Value | Role |
|---|---|---|
| `REST_RATIO_TARGET` | 0.90 | The rest ratio the drop aims for. |
| `DEFAULT_DROP_MAX` | 0.12 | The default `gait.drop_max`: the largest drop, as a share of the mean attachment height. |
| `FIT_REACH` | 0.95 | The share of `reach_max` a stance may use at touch-down and lift-off when the stride is fitted. |
| `MIN_STRIDE_FIT` | 0.3 | The stride is never fitted below this share of the pattern's stride. |

A leg that is nearly straight at rest cannot step, so the reference body is lowered by the smallest drop that brings every support's rest ratio to at most `REST_RATIO_TARGET`, capped by `gait.drop_max` (`drop.rs`). The stride is then fitted in one step, so that stances stay within `FIT_REACH` of reach. The fitted factor is `GaitSummary.stride_fit`.

## Footfalls on the ground

`footfall.rs` places each stance's foothold.

| Constant | Value | Role |
|---|---|---|
| `STEEP_DEG` | 40 | The steepest ground a foothold may stand on, in degrees. |
| `RING_LEN` | 0.15 | The radius of the ring searched around a steep place, in `L`. |
| `REACH_USE` | 0.97 | The share of `reach_max` a planted support may use. |
| `H_WINDOW_HALF` | 0.15 s | The half-width of the Hann window that smooths the root height `H`. |
| `CONTACT_RAMP` | 0.05 s | The contact weight ramps over this much of each end of a stance. |

The nominal place of a foothold is the support's rest position in the root frame, placed by the root at the stance's mid time. The foothold is then projected onto the ground. If it is on steep ground, the planner tries a ring of points. A stance that reaches beyond `REACH_USE` of `reach_max` is shortened from either end until it fits. If that is not enough, a local extra drop up to `extra_max` is tried (`footfall.rs:201`). `plan.unreachable_step` is raised when neither fits.

The root height `H(t)` is the mean of the ground heights under the planted supports, weighted by contact weight, low-passed with a Hann window `H_WINDOW_HALF` wide.

## Body tracks

`body.rs` generates the body tracks after the footfalls are frozen, so a body parameter cannot move a footfall. `BODY_CHANNELS` lists the six channels: `body:move.x`, `body:move.y`, `body:move.z`, `body:pitch`, `body:yaw` and `body:roll`.

Each track's amplitude is capped so that every planted support stays within reach of its actual attachment. The cap is found by bisection in `BISECTION_STEPS` (16) steps, and any reduction is reported as `plan.body_reach`.

`actual_attachment` (`body.rs:34`) returns a support's attachment, given the root sample and the six body values.

## Swing arcs

`swing.rs` gives the arc of a swing between two footholds. Its constants:

| Constant | Value | Role |
|---|---|---|
| `TOE_START` | 0.72 | The share of the stance at which the heel starts to roll up. |
| `TOE_AMP` | 0.32 rad | The heel roll at toe-off. |
| `SWING_PITCH` | 0.45 rad | The amplitude of the toe pitch in a swing. |
| `CLEARANCE_MARGIN` | 0.03 `L` | Margin added to the clearance of a swing. |
| `SOLE_BLEND` | 0.2 | The share of a swing over which the sole alignment blends out and in. |
| `FOOT_RATE_MAX` | 8.0 rad/s | The fastest the heel roll and the toe pitch may turn the foot. |
| `RESUME_MARGIN` | 0.01 `L` | The height kept over the ground under a resumed swing. |

`swing_arc` and `swing_between` build a `SwingArc`, with `progress`, `position`, and `toe_pitch` as functions of time. `ResumedSwing::new` continues a swing that was in progress at `t0` (`SwingEnd` values are the lift-off and the touch-down of a swing). The effector tracks (`effector_tracks`) are the `pos.*` and `pitch` tracks of a footfall.

## Steps

`steps.rs` plans authored steps. A `FootStep` (`steps.rs:79`) has:

| Field | Meaning |
|---|---|
| `id`, `support` | The step's id, and the support effector it moves. |
| `start` | `StepStart`: `at { seconds }`, `after_start { offset }`, `after_lift { step, offset }` or `after_touch_down { step, offset }`. |
| `duration` | Seconds from lift-off to touch-down, greater than 0. |
| `to` | `StepTarget`: where the step lands. |
| `lift` | Swing height in `L`. 0 means the default. Ignored by a drag. |
| `ease` | `Ease`. |
| `hold_until` | Optional. The landing contact is released at this time. |
| `drag` | The foot slides along the ground to its target with no lift. |
| `end` | `StepEnd`: `planted` (bearing weight, the default) or `resting`. |

`DEFAULT_SWING` (0.3 s, `steps.rs:22`) is the swing duration assumed for a `swinging` start that does not state one. A step with an invalid duration, an unresolved trigger or an overlap on one support returns `motion.step`.

## Leaps

`leap.rs` plans a leap as a push-off, a ballistic arc and a landing. `LeapPlan` carries the `MotionPlan` and the times `push_start`, `takeoff`, `landing` and `flight`, with `hang_exception` for a leap with a hang.

| Constant | Value | Role |
|---|---|---|
| `MIN_PUSH` | 0.15 s | The shortest push-off. |
| `TUCK_SHARE` | 0.3 | The share of each support's airborne span over which the tuck folds in and out. |
| `AIR_LIFT` | 0.05 `L` | The swing height of a staggered release or landing. |

A leap that is not well formed (an apex or a hang that is not positive, or a landing above its apex) returns `motion.leap`.

## Undulation

`undulate.rs` plans a limbless body. It has no footfalls. The root is the head end of the trunk and follows the path, and the plan records the root's ground trail. Bones are placed along a curve through that trail.

| Constant | Value | Role |
|---|---|---|
| `JOINT_DT` | 1/30 s | Spacing of the joint tracks. |
| `DEFAULT_WAVES` | 1.5 | The default number of waves along the body. |
| `AMPLITUDE_SHARE` | 0.12 | The wave amplitude as a share of the body length, times `gait.amplitude`. |
| `MARCH_STEPS`, `BISECT_STEPS` | 64, 40 | Steps of the arc-length march and of the bisection. |

`Curve` (`undulate.rs:128`) gives `point`, `trail_point` and `wave` for a ground arc length. `trace` returns the `Undulation` of a request, and `plan_undulate` builds the `MotionPlan` with mechanism `undulate` and mode `slither`.

## Plan issues

Issues do not stop a plan. Each one is a `PlanIssue` on a plan that still evaluates. The codes and the places that raise them:

| Code | Raised in |
|---|---|
| `plan.unreachable_step` | `footfall.rs` |
| `plan.pin_unreachable` | `footfall.rs`, `legged.rs` |
| `plan.support_gap` | `legged.rs` |
| `plan.speed_limited` | `legged.rs` |
| `plan.span_short` | `legged.rs`, `clock.rs` |
| `plan.rest_extended` | `legged.rs` |
| `plan.steep` | `legged.rs` |
| `plan.path_blocked` | `legged.rs`, `steps.rs`, `root.rs` |
| `plan.turn_tight` | `root.rs` |
| `plan.body_reach` | `body.rs` |
| `plan.upper_layer_conflict` | `thrum-gen-perform/src/compile/checks.rs:76`, when a layer above a locomotion source writes `body:*` |

## Errors

Errors are returned, not carried on a plan:

| Code | Raised in | Cause |
|---|---|---|
| `locomotion.no_mode` | `mechanism.rs:54`, `legged.rs:296`, `undulate.rs:222` | No registered mechanism provides the requested mode for this body. The hint lists the modes the body can use. |
| `locomotion.path` | `mechanism.rs:63,69`, `root.rs` | The span or the start placement is not finite, a waypoint is not finite, or a waypoint names a landmark or scene target that does not exist. |
| `motion.step` | `steps.rs:181` | An authored step is invalid. |
| `motion.leap` | `leap.rs:52` | A leap is not well formed. |

## Source files

* `crates/thrum-gen-locomotion/Cargo.toml`
* `crates/thrum-gen-locomotion/src/lib.rs`: the module list and the re-exports.
* `crates/thrum-gen-locomotion/src/types.rs`: the plan data and the constants `G`, `SAMPLE_DT`, `MIN_PHASE`.
* `crates/thrum-gen-locomotion/src/mechanism.rs`: `PlanRequest`, the registry, `modes` and `plan`.
* `crates/thrum-gen-locomotion/src/legged.rs`: the legged mechanism and its gap closure.
* `crates/thrum-gen-locomotion/src/pattern.rs`: the patterns, the Froude bands, the heft and the direction factor.
* `crates/thrum-gen-locomotion/src/clock.rs`: the phase clocks and `min_planted`.
* `crates/thrum-gen-locomotion/src/root.rs`: the root trajectory.
* `crates/thrum-gen-locomotion/src/drop.rs`: the stance drop and the stride fit.
* `crates/thrum-gen-locomotion/src/footfall.rs`: footholds, reach and the root height.
* `crates/thrum-gen-locomotion/src/body.rs`: the body tracks.
* `crates/thrum-gen-locomotion/src/swing.rs`: the swing arcs and the foot angles.
* `crates/thrum-gen-locomotion/src/steps.rs`: authored steps.
* `crates/thrum-gen-locomotion/src/leap.rs`: leaps.
* `crates/thrum-gen-locomotion/src/undulate.rs`: undulation.
* `crates/thrum-gen-motion`: `Scene`, `Style`, `Timeline`, `LocomotionSource`, `StepsSource`, `LeapSource` and `Placement` (`ir.rs`, `scene.rs`, `style.rs`, `time.rs`).
* `crates/thrum-gen-rig/src/articulate.rs`: `Articulation`.
* `crates/thrum-gen-core/src/body_plan.rs`: the shared rule that counts weight-bearing structures.

For the rig that supplies the articulation, see [rig.md](rig.md). For the animation crate, which is a dev-dependency here, see [animation.md](animation.md).

## Wired into Thrum

Search, run from the repository root: `grep -rn "thrum_gen_locomotion\|thrum-gen-locomotion" crates --include=*.rs --include=*.toml`. After dropping the results under `crates/thrum-gen-`, nothing remains. No file outside `crates/thrum-gen-*` names the crate.

(a) Direct calls from Thrum code outside `crates/thrum-gen-*`: none.

(b) The crate is not unused. It is reached through `thrum-gen-runtime`, which `thrum-tools` depends on (`crates/thrum-tools/Cargo.toml:22`). `thrum-gen-runtime` calls this crate directly at `crates/thrum-gen-runtime/src/commands/motion_contact_cmds.rs:195` (`thrum_gen_locomotion::modes`). The crate is also used, inside the family, by `thrum-gen-behaviour` (`performer.rs:279`, `transition.rs:7`, `types.rs:7`), `thrum-gen-observe` (`contact.rs:12`, `context.rs:385`, `timeline.rs:325`) and `thrum-gen-perform` (`compile/travel.rs:7` for `plan`, `plan_leap` and `plan_steps`; `lib.rs:43` for the re-exports). `thrum-gen-relate` lists the crate in its `Cargo.toml` and has no source reference to it.

`thrum-gen-animation` is a dev-dependency of this crate (`Cargo.toml:18`), and no source file in `crates/thrum-gen-locomotion` imports it.

The facade `thrum-gen` does not reach this crate: its `Cargo.toml` lists no `thrum-gen-locomotion` dependency.
