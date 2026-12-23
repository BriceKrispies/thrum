# Motion: templates, the motion IR and the repertoire

`crates/thrum-gen-motion` (Rust path `thrum_gen_motion`) is the motion IR as data. It defines performances and their elements (layers, sources, beats, constraints, dynamics, policies), the time model, tracks, scenes with their pure height queries, styles, start states, pose libraries, motion templates, and repertoires. It also provides canonical JSON and content hashes, structural validation, revision logs with branches and rollback, and a structural diff.

The crate does no evaluation and knows no creature. It depends only on `thrum-gen-core`, `serde` and `serde_json`. Verbs that need evaluated values (`key_from_eval`, `bake_dynamic`, `realise_gesture`, `realise_attitude`) take an `Evaluator` trait object supplied by the crate that evaluates performances. Without one they fail with `motion.needs_evaluator`.

The crate's doc comments cite `docs/motion-ir.md` and related files. Those are not in this tree; this document is the description of the vendored code.

## Pieces

Measured in this session: 19 source files, 6,506 lines in total. There are no tests in this crate.

| Module | Lines | Contents |
|---|---|---|
| `ir` | 863 | `Performance`, `Layer`, `Source` and its eight variants, `PoseKey`, `KeySource`, `CycleSource`, `GestureSource`, `LocomotionSource`, `StepsSource`, `LeapSource`, `Constraint`, `Dynamic`, `Policies`, `Binding`. |
| `ops` | 1985 | `MotionOp` (81 variants), `Evaluator`, `apply_primitive`, `expand`, `expand_with_diagnostics`, `mirror_channel`, `time_refs`. |
| `validate` | 745 | `validate(&Performance)`, the cycle, gesture and legacy-animation libraries, `MAX_SEED`. |
| `repertoire` | 458 | `Repertoire`, `Capability`, `PerformanceRef`, `Bind`, `Precondition`, `Effects`, `Interrupt`, `Phases`, `ReachedWhen`, `validate_repertoire`, `validate_repertoire_with`. |
| `time` | 426 | `Timing`, `Beat`, `Duration`, `TimeRef`, `Span`, `Ease`, `Timeline`. |
| `scene` | 365 | `Scene`, `Ground`, `Surface`, `Shape`, `Target`, `TargetKey`, `validate_scene`. |
| `revise` | 259 | `PerformanceDocument`, `RevisionDraft`, `resolve`, `preview`, `apply`, `rollback`, `branch`, `adopt`, `parse_document`, `write_document`. |
| `track` | 214 | `Track`, `Key`, `Interp`, `Tangent`, `Extrapolate`, sampling. |
| `style` | 204 | `Style`, `StyleKey`, `StyleKeyInfo`, `validate_style`, `style_keys`. |
| `template` | 160 | `MotionTemplate`, `ParamDecl`, `TargetSlot`, `instantiate`, `check_template`, `template_beats`. |
| `diff` | 190 | `diff`, `elements`, `MotionDiff`, `key_address`. |
| `elements` | 183 | `ElementKind`, `element_ids`, `nearest_ids`. |
| `template_store` | 86 | `TemplateStore`, `template_hash`. |
| `select` | 72 | Channel pattern syntax: `check_pattern`, `matches`, `best_match`. |
| `start` | 110 | `StartStateDoc`, `SupportStartDoc`, `SupportStateDoc`, `GaitClocks`. |
| `canonical` | 48 | `canonical_bytes`, `canonical_string`, `canonical_value`, `content_hash`, `resolved_hash`, `from_json`, `from_value`. |
| `poselib` | 52 | `PoseLibrary`, `NamedPose`, `validate_pose_library`. |
| `util` | 40 | Serde defaults, `is_slug`, `op_error`. |
| `lib` | 46 | Module list and re-exports. |

`lib.rs` re-exports most public items at the crate root, so `thrum_gen_motion::Performance`, `thrum_gen_motion::instantiate` and similar paths are valid.

## Documents and schema ids

Each JSON document carries a `schema` string. The constants are defined in the modules named.

| Schema string | Rust type | Module | Published schema id |
|---|---|---|---|
| `ontogen.motion/1` (`MOTION_SCHEMA`) | `PerformanceDocument` | `revise` | `https://ontogen.dev/schemas/motion/1` |
| `ontogen.motion-template/1` (`TEMPLATE_SCHEMA`) | `MotionTemplate` | `template` | `https://ontogen.dev/schemas/motion-template/1` |
| `ontogen.repertoire/1` (`REPERTOIRE_SCHEMA`) | `Repertoire` | `repertoire` | `https://ontogen.dev/schemas/repertoire/1` |
| `ontogen.scene/1` (`SCENE_SCHEMA`) | `Scene` | `scene` | `https://ontogen.dev/schemas/scene/1` |
| `ontogen.style/1` (`STYLE_SCHEMA`) | `Style` | `style` | `https://ontogen.dev/schemas/style/1` |
| `ontogen.pose/1` (`POSE_SCHEMA`) | `PoseLibrary` | `poselib` | `https://ontogen.dev/schemas/pose/1` |

The JSON Schema files are in `assets/gen/schemas/`: `motion.schema.json`, `motion-template.schema.json`, `repertoire.schema.json`, `scene.schema.json`, `style.schema.json` and `pose.schema.json`. `motion-critique.schema.json` is also there; its types are not in this crate.

`Performance`, `Scene`, `Style` and the other structs carry `#[serde(deny_unknown_fields)]`. Enums that hold data are internally tagged by `kind` in `snake_case`. `MotionOp` is tagged by `op`. Fields with a default may be omitted and are left out of canonical output at their default.

## Performance (`ir.rs`)

A `Performance` holds:

| Field | Type | Meaning |
|---|---|---|
| `id` | slug | Stable for the life of the document. |
| `name` | string | Display name. |
| `intent` | `Intent` | The brief, qualities in `0..1`, `must_read` targets, optional shot camera, and `arcs`. |
| `timing` | `Timing` | The beats, `looping`, optional `fps`, and `snap`. |
| `layers` | `Vec<Layer>` | Bottom first. The first unmuted layer must be `base`. |
| `constraints` | `Vec<Constraint>` | Constraints over spans. |
| `dynamics` | `Vec<Dynamic>` | Second-order followers on a chain, orient or joint control. |
| `style` | `Style` | The style values. |
| `policies` | `Policies` | Limit policies and declared exceptions. |
| `scene` | `Scene` | Ground, surfaces and targets. |
| `start` | `Placement` | World position and heading at t = 0. |
| `binding` | `Binding` | Signature, proportion key, reference length, and requirements. |
| `seed` | u64 | At most 2^53. Seeds every deterministic irregularity. |
| `start_state` | `Option<StartStateDoc>` | Continues a captured state; `None` starts at rest. |

### Layers and sources

A `Layer` has an `id`, `label`, `mode` (`base`, `add`, `override`), `level` (`primary`, `secondary`, `tertiary`), a `mask` of channel patterns (empty means every channel), an optional `weight` track (empty means constant 1), `mute`, `style_exempt`, and `sources`.

A layer's sources are one of eight `Source` variants, tagged by `kind`:

| `kind` | Type | Content |
|---|---|---|
| `poses` | `PoseSource` | Pose-to-pose blocking. Keys have a `role` (`key`, `breakdown`, `anticipation`, `overshoot`, `settle`, `hold`), a partial channel map, `interp` toward the next key, `channel_interp`, `offsets`, a `base` key, `goals` (`PoseGoal`: a weight on an effector control or landmark, aimed at a target), and a required `note`. |
| `keys` | `KeySource` | Explicit `Track`s per channel. |
| `cycle` | `CycleSource` | A named procedural cycle with `params` (each a value or a track) and optional `channels`, `suppress` spans and `seed`. |
| `gesture` | `GestureSource` | A named gesture at a time, with a duration, optional target and parameters. |
| `locomotion` | `LocomotionSource` | Travel: a `path`, a `speed` profile, `facing`, `gait`, footfall `pins` and an `end` state. Its span is either given or derived from `from`. |
| `steps` | `StepsSource` | Individual footsteps: support, lift-off, duration, target, lift, ease and end contact. |
| `leap` | `LeapSource` | A ballistic jump with a takeoff time, landing, apex, hang, push and land timings, and tuck. |
| `legacy` | `LegacySource` | A legacy animation sampled over a span. |

Gesture names must be in `GESTURES`, cycle names in `CYCLES`, and legacy animations in `LEGACY_ANIMATIONS` (see Validation).

### Constraints, dynamics, policies

A `Constraint` has an `id`, a `spec`, a `span`, `blend_in`, `blend_out`, `weight` (`0..1`), `priority`, and a `tolerance` above which a finding is raised. `ConstraintSpec` variants are `Plant`, `Rest`, `Reach`, `LookAt`, `Keep`, `Balance`, `Aim` and `Level`.

A `Dynamic` is a second-order follower with `frequency_hz` (`0.1..30`), `damping` (`0.05..4`), `gain` (`0..2`), and `falloff`, `drag` and `gravity` (each `0..1`).

`Policies` holds `limits` (`LimitPolicy` with `clamp`, `allow { excess }` or `free` mode over channel patterns) and `exceptions` (`Exception` with a kind from `hang_time`, `over_compress`, `break_limit`, `slide`, `penetrate`, `imbalance`, `snap`, `stretch`, and a non-empty `reason`).

### Targets and spaces

`TargetRef` names what a constraint or path aims at: `scene { id }` (a scene target or template slot), `point { point }`, `landmark { id }`, or `relative { anchor, offset_len }`. `Space` is `world`, `root`, `body` or `landmark { id }`.

### Binding

`Binding` carries an optional `signature`, `proportion_key`, `reference_length`, and `requires`. A `Requirement` is `control { id }` or `role { role, min }`.

## Time (`time.rs`)

`Timing` is a list of `Beat`s. A beat has an `id`, `label`, a `duration`, a `purpose`, an optional `emotion` (`name` and `intensity` in `0..1`), a `warp` ease, and per-beat `style` overrides.

A `Duration` is either `fixed { seconds }` or `derived { source, pad }`. A derived beat lasts until `pad` seconds after the planned end of `source`.

`Timeline::resolve` places beats left to right. A fixed duration is `seconds / (tempo * tempo.<beat id>)` from the style. A derived duration asks a caller-supplied closure for the source's end. `Timeline::fixed` resolves a timing whose beats are all fixed, and fails with `motion.derived_duration` otherwise. Derived sources are a locomotion source without a span (its `from`), a leap (its `takeoff`), or a steps source (its step times).

A `TimeRef` is `{ beat, at, offset_s, anchor }`. `at` is `0..=1` across the beat. With `anchor: start` the time is `warp(at) * duration + offset_s`. With `anchor: end` (which requires `at` = 1) it is `duration - offset_s` from the beat's start. `Timeline::seconds` rejects times outside `[0, total]` with `motion.time_ref`. A `Span` is a `from` and `to` pair, and `Timeline::span` rejects a span that ends before it starts.

Warps must be monotone (`Ease::is_monotone_warp`): `linear`, `smooth`, `in`, `out` and `in_out` with a positive power, and a bezier with all four coordinates in `0..1`. `back`, `anticipate` and `hold` are rejected for warps with `motion.warp`.

### Eases

`Ease::apply(u)` maps `0` to `0` and `1` to `1`. Variants:

| Variant | Parameters | Shape |
|---|---|---|
| `linear` | none | `u` |
| `smooth` | none | `u^2 (3 - 2u)` |
| `in` | `power` | `u^p` |
| `out` | `power` | `1 - (1 - u)^p` |
| `in_out` | `power` | `in` on the first half, its point mirror on the second |
| `back` | `overshoot` | passes the target by `overshoot` of the move, then returns |
| `anticipate` | `depth` | moves away by `depth` first |
| `bezier` | `x1`, `y1`, `x2`, `y2` | CSS cubic-bezier timing |
| `hold` | `until` | stays at 0 until `until`, then `smooth` |

`back` and `anticipate` solve their coefficient by bisection (`BACK_STEPS` = 24). Bezier inversion uses `BEZIER_STEPS` = 8. `Ease::invert` inverts a monotone warp by bisection with `WARP_INVERSE_STEPS` = 24, and is exact for `linear`.

## Tracks (`track.rs`)

A `Track` is a list of `Key { at, value, interp }` and an `extrapolate` mode (`hold`, `cycle` or `linear`). The key interpolation `Interp` is:

| Variant | Meaning |
|---|---|
| `step` | Holds the key's value until the next key. |
| `linear` | Straight line. |
| `ease { ease }` | Shaped progress between the two values. |
| `spline { tension }` | Catmull-Rom through the neighbours, `tension` in `0..1`. |
| `hermite { out, in }` | Explicit tangents, each `auto` (Catmull-Rom slope), `flat`, or `slope { value }` in channel units per second. |

`Track::key_times` resolves key times against a `Timeline` and rejects keys that decrease (`motion.track`). `Track::sample(times, t)` is a pure function of the keys, their resolved times and `t`. An empty track samples as 0. Sampling is exact at each key.

## Scene (`scene.rs`)

A `Scene` holds an `id`, a `ground`, `surfaces` and `targets`.

`Ground` variants:

| `kind` | Shape |
|---|---|
| `flat` | A constant `height`. |
| `heightfield` | Row-major `heights` on a grid of `columns` by `rows`, `cell` metres apart, first sample at `origin`. Bilinear, clamped at the edges. |
| `ramp` | An inclined plane through `origin` at height `base`, rising `slope` per metre along `direction_deg`. |
| `steps` | A flight of `count` risers, `rise` high and `run` deep, first riser at `origin`. |
| `bumps` | Smooth hills: lattice values in `-1..1` every `wavelength` metres, drawn from a stream seeded by `seed`, joined by the quintic `6u^5 - 15u^4 + 10u^3`. |

`Ground::sample(x, z)` returns `(height, dh/dx, dh/dz)`. Directions in degrees use the root-heading convention: the unit vector of `deg` is `(sin deg, 0, cos deg)`.

A `Surface` has an `id`, a `shape` (`box { center, size, yaw_deg }`, whose top is at `center.y + size.y / 2`, or `disc { center, radius, height }`), and a `walkable` flag.

`Scene::height(x, z)` is the greater of the ground height and the top of the highest walkable surface over `(x, z)`. `Scene::normal` returns the unit upward normal of what `height` stands on. `Scene::walkable_surface_at` and `is_on_walkable_surface` are also pure.

A `Target` has an `id`, `position`, `radius`, a free-text `kind` (for example `object`, `creature`, `threat`), and an optional `track` of `TargetKey { at, position }`. `Target::position_at(timeline, t)` interpolates the keys linearly, holding the first before them and the last after.

`validate_scene` checks structure (`motion.scene`, `motion.id`). Target key order is checked by the performance validator, since it needs the beats.

## Style (`style.rs`)

A `Style` is `{ id, values, notes }`, where `values` maps style keys to numbers. A key that is absent takes its neutral value. `tempo.<beat id>` is valid for any existing beat and multiplies the global tempo for that beat.

The vocabulary (`style_keys()`), in order. `moves_footfalls` marks keys that change where locomotion places footfalls.

| Key | Neutral | Range | Moves footfalls |
|---|---|---|---|
| `amplitude` | 1 | `>= 0` | no |
| `amplitude.secondary` | 1 | `>= 0` | no |
| `tempo` | 1 | `> 0` | yes |
| `snap` | 0 | `-1..1` | no |
| `anticipation` | 1 | `>= 0` | no |
| `overshoot` | 1 | `>= 0` | no |
| `settle` | 1 | `>= 0` | no |
| `overlap` | 1 | `>= 0` | no |
| `weight` | 0 | `-1..1` | yes |
| `energy` | 0 | `-1..1` | no |
| `posture` | 0 | `-1..1` | no |
| `head_carriage` | 0 | `-1..1` | no |
| `tail_carriage` | 0 | `-1..1` | no |
| `ear_set` | 0 | `-1..1` | no |
| `hesitation` | 0 | `0..1` | no |
| `asymmetry` | 0.3 | `0..1` | no |
| `gaze.steady` | 0.5 | `0..1` | no |
| `blink.rate` | 1 | `>= 0` | no |
| `stride` | 1 | `>= 0` | yes |
| `step_lift` | 1 | `>= 0` | no |

`validate_style` reports unknown keys as `motion.unknown_style_key` and out-of-range values as `motion.style`. A beat's own `style` map is checked by the performance validator for unknown keys (`motion.unknown_style_key`) and finite values (`motion.style`), and it rejects `tempo` and `tempo.*` there with `motion.beat_style`, since tempo is a global value.

## Start state (`start.rs`)

`StartStateDoc` describes the state a performance continues from: `channels` (value per channel), `rates` (units per second), `root` (`Placement`), `root_velocity`, `yaw_rate_deg`, `supports` (each a `SupportStartDoc` with a `SupportStateDoc`), an optional `gait` (`GaitClocks` with a `mode` and per-support phase clocks), and named `clocks`.

`SupportStateDoc` is `planted { position }`, `resting { position }`, `swinging { from, to, progress, lift, duration }` or `free { position }`. `StartStateDoc::problems()` lists non-finite values, progress outside `0..=1`, negative lift or duration, and a support listed twice. The performance validator reports them as `motion.start_state`.

## Templates (`template.rs`, `template_store.rs`)

A `MotionTemplate` is a performance with parameters:

| Field | Type | Meaning |
|---|---|---|
| `schema` | string | Must equal `ontogen.motion-template/1`. |
| `id` | string | Template id. |
| `params` | `BTreeMap<String, ParamDecl>` | Each `ParamDecl` has `default`, `min`, `max` and `doc`. |
| `slots` | `Vec<TargetSlot>` | Named scene targets supplied by the caller. Each has `name` and `doc`. |
| `performance` | JSON value | A `Performance` as JSON, containing parameter references. |

Inside `performance`, an object whose only keys are `$`, `scale` and `offset` is a parameter reference. `{"$": "name"}` is replaced by the parameter's value; `scale` (default 1) and `offset` (default 0) apply as `value * scale + offset`, written as an `f32`. Substitution walks the whole JSON tree, so a reference may appear wherever a value is expected. Any reference left in a non-number field fails when the result deserialises as a `Performance`, with `motion.schema`.

Slots are not rewritten inside the performance. The bound target is appended to `scene.targets` under the slot's name, and any `scene` target reference in the performance names it by id.

`instantiate(template, values, targets)` is the only function from a template to a performance. It runs these checks, in order, each with `motion.param` unless noted:

1. The schema string must equal `TEMPLATE_SCHEMA` (`motion.schema`).
2. Each parameter's range must be finite with `min <= max`, and its default must lie in the range. A supplied value (or the default) must lie in the range.
3. A value given for an undeclared parameter is an error.
4. Slot names must be unique, every slot must have a target in `targets`, and a target for an undeclared slot is an error.
5. The substituted performance must deserialise and pass `validate`. Errors are reported as a rejection.

For each slot, `instantiate` pushes a `Target` with `id` set to the slot name onto `performance.scene.targets`. A template scene that already has a target with a slot's name is an error.

`check_template(template)` instantiates the template with its defaults and stand-in targets at the origin (radius 0, kind `object`). `template_beats` lists the beat ids of the template's performance in order.

`TemplateStore` holds templates by repertoire path, each with its content hash. `TemplateStore::load(repertoire, base_dir)` reads every `file` template the repertoire references, in its capabilities and their variants, relative to `base_dir`. A file that cannot be read or parsed is `repertoire.performance`. `resolve(path, hash)` returns the template only when its hash equals the pinned one, and `template_of` accepts a `PerformanceRef`, inline or file.

### Template files in the repository

Motion templates in `assets/gen/`:

| Directory | Count | Used by |
|---|---|---|
| `assets/gen/repertoire/templates/` | 7 | `assets/gen/repertoire/creature.repertoire.json`, through `file` references. |
| `assets/gen/graph/templates/` | 12 | `assets/gen/graph/quadruped.graph.json`, which references them by `file` path. |

The seven repertoire templates and their declared parameters and slots:

| Template file | Params | Slots |
|---|---|---|
| `idle_stand.motion-template.json` | `liveliness` | none |
| `investigate_walk.motion-template.json` | `look_amount`, `subject_stand_off`, `style_energy`, `style_posture` | `subject` |
| `look_at_thing.motion-template.json` | `steadiness`, `pull_back` | `subject` |
| `rest_lie_down.motion-template.json` | `depth`, `fold_drop` | none |
| `retreat_backing.motion-template.json` | `retreat_distance` | `subject` |
| `stand_up.motion-template.json` | `fold_drop` | none |
| `startle_flinch.motion-template.json` | `intensity` | `subject` |

The twelve graph templates are `breathe`, `ear_twitch`, `lie_rest`, `look_around`, `scratch_ear`, `shake`, `sit_idle`, `stand_alert`, `stand_idle`, `startle`, `tail_sway` and `weight_shift`. Each is named by its own file (`<name>.motion-template.json`).

### Template hashes

`template_hash(t)` is the content hash of the template's canonical JSON. A repertoire's `file` reference pins it in its `hash` field; the repository's repertoire file writes these as `sha256:<hex>` strings. The hash is checked by `TemplateStore::resolve` and `template_of`. A mismatch is reported by the repertoire validator as `repertoire.performance`.

## Repertoire (`repertoire.rs`)

A `Repertoire` is `{ schema, id, capabilities, defaults }`. `defaults` holds `blend_in` and `max_latency` (default 0.25 s), in seconds. Capability ids are slugs and must be unique. Their order carries no meaning.

A `Capability` describes one thing the body can do:

| Field | Meaning |
|---|---|
| `id` | Slug, unique in the repertoire. |
| `serves` | Intention kinds the capability answers (for example `idle`, `look`). |
| `slot` | `body` (default), `attention`, `expression` or `reflex`. Non-body slots need a `mask` and reject `pre`, `effects` and `bridge`. |
| `mask` | Channel patterns for a non-body slot. |
| `bridge` | Body slot only. A capability whose effects change its precondition, used to move between postures. |
| `performance` | A `PerformanceRef`: `inline { template }` or `file { path, hash }`. |
| `variants` | Alternative templates with a `weight`, same parameters, slots and beats. |
| `binds` | `Bind`s from a `BindSource` into a template parameter or slot. |
| `requires` | `Requirement`s on the body: a control id, or `role { role, min }`. |
| `pre` | `Precondition`: `posture` (a list of `standing`, `sitting`, `lying`) and `motion` (`still` or `moving`). |
| `effects` | `Effects`: `posture` and `motion` set when the capability runs. |
| `interrupt` | `at` (`always`, `never`, or `from_beat { beat }`) and `exit` (`play`, `shorten { factor }` with factor in `0.1..1`, or `skip`). |
| `phases` | `entry`, `hold` and `exit` lists of beat ids, and `until` (`released`, `reached`, or `duration_s { seconds }`). |
| `reached` | `at_target { within_len }`, `phase_done { beat }`, or `immediately`. |
| `protect` | Required when effects change posture. |
| `priority`, `max_latency`, `blend_in`, `notes` | Ordering and timing overrides. |

A `Bind` has `from`, `to`, and optional `scale` (default 1), `offset` (default 0) and `clamp`. `BindSource` is `manner { key, default }`, `distance_to_target`, `bearing_to_target`, `target`, or `constant { value }`. `BindTarget` is `param { name }` or `slot { name }`.

`validate_repertoire(rep)` checks the repertoire's structure, with inline templates checked fully. `validate_repertoire_with(rep, resolve)` also resolves file templates through a resolver, usually `TemplateStore::resolve`. It then checks that binds name declared parameters and slots, that every template slot is bound, that phase beats exist in the template and appear in exactly one phase place, that every template beat is in a phase, that variants have the same parameters, slots and beats, and that variant weights are non-negative and not all zero. Diagnostics use these codes:

| Code | Check |
|---|---|
| `repertoire.schema` | Schema string. |
| `repertoire.latency` | `max_latency` must be positive. |
| `repertoire.id` | Capability id is malformed or used twice. |
| `repertoire.kind` | A `serves` entry is not a slug. |
| `repertoire.performance` | Template invalid, unresolved, or hash differs. |
| `repertoire.param` | Bind to an undeclared parameter, or a non-finite scale or offset. |
| `repertoire.target` | Bind to an unknown slot, or a slot left unbound. |
| `repertoire.beat` | Phase beat not in the template, repeated, or a template beat in no phase. |
| `repertoire.variant` | Variant differs in parameters, slots or beats, or has invalid weights. |
| `repertoire.slot` | `pre`, `effects` or `bridge` on a non-body capability. |
| `repertoire.bridge` | A bridge that does not change its precondition. |
| `repertoire.mask` | Non-body capability without a valid mask. |
| `repertoire.protect_effect` | Effects change posture without `protect`. |
| `repertoire.reached` | `within_len` not positive. |
| `repertoire.hold` | `duration_s` without hold beats or with non-positive seconds. |
| `repertoire.exit` | `shorten` factor outside `0.1..1`. |

### The creature repertoire

`assets/gen/repertoire/creature.repertoire.json` (`id` `creature-basic`, 486 lines) has seven capabilities:

| Capability | Serves | Slot | Notes |
|---|---|---|---|
| `idle_stand` | `idle` | body | Requires two supports. Precondition `standing`. Interrupt always, exit skip. Entry `settle`, hold `breathe`. |
| `investigate_walk` | `investigate` | body | Requires two supports. Binds the target to `subject`. Interrupt from beat `sniff`. Reached at target with `within_len` 0.25. Priority 10. |
| `look_at_thing` | `look` | attention | Mask `head:*`, `neck:*`, `@ears:*`. Hold `fixate` until 1.5 s. Reached when `turn_head` is done. |
| `startle_flinch` | `startle` | reflex | Mask includes `tail:*`. Interrupt never. Reached when `flinch` is done. Priority 20. |
| `retreat_backing` | `retreat` | body | Requires two supports. Precondition `standing`. Reached when `back` is done. Priority 10. |
| `rest_lie_down` | `rest` | body | Precondition: still. Effects: posture `lying`, still. Protected. |
| `stand_up` | none | body | `bridge`. Precondition: `lying` or `sitting`, still. Effects: `standing`, still. Protected. Requires two supports. |

The `stand_up` capability is the only bridge. Its precondition lists two postures, so the bridge check accepts it.

## Patterns (`select.rs`)

A channel pattern is a channel id with `*` wildcards, for example `tail:*` or `leg.*.left/foot:pos.*`, with an optional leading `@group` selector such as `@ears:lift`. `check_pattern` allows lowercase letters, digits and `_.-/*:`, at most one `:`, no `@` except at the start, and no empty control or component. `matches` treats `*` as any run of characters other than `:`. Group patterns never match here, because this crate has no articulation to expand them. `best_match` picks the pattern with the most non-wildcard characters, ties going to the lexicographically smaller pattern.

## Canonical JSON and hashes (`canonical.rs`)

Motion documents are written in the document form of `thrum_gen_core::revlog`: sorted keys, no whitespace, each `f32` in its shortest round-trip decimal form, and negative zero written as an integer. The module's comment explains why this differs from the generic canonical form, which widens `f32` to `f64` and prints `0.1` as `0.10000000149011612`.

`canonical_bytes`, `canonical_string` and `canonical_value` produce that form. `content_hash` hashes it. `resolved_hash(performance)` is the content hash of a resolved performance, and it is what caches and findings refer to. `from_json` and `from_value` parse motion types, and any shape error is `motion.schema`.

## Validation (`validate.rs`)

`validate(&Performance)` checks everything that does not need a creature or a planned timeline. It collects `Diagnostic`s from `thrum-gen-core` and returns them as a `Vec`. Errors are codes such as:

| Code | Covers |
|---|---|
| `motion.schema` | Schema string, seed above 2^53, shape errors. |
| `motion.id` | Malformed or duplicate ids (beats, layers, sources, pose keys, constraints, dynamics, exceptions, surfaces, targets, read targets, arcs). |
| `motion.policy` | Duplicate limit-policy ids, an `allow` excess that is not positive, or a limit channel pattern that is malformed. |
| `motion.beat`, `motion.timing` | Missing beats, non-positive durations, `fps` or `snap` problems. |
| `motion.derived_duration` | A derived beat whose source depends on the beat's own duration, or whose source is not a locomotion, steps or leap source. |
| `motion.time_ref` | Unknown beat, `at` outside `0..=1`, end anchor with `at` not 1, a time outside the performance. |
| `motion.track` | Keys out of order, no keys, non-finite values. |
| `motion.interp`, `motion.warp` | Ease parameters out of range, spline tension, non-monotone warp. |
| `motion.layer`, `motion.source` | First unmuted layer not `base`, unknown cycle or gesture or legacy animation, cycle parameter not declared. |
| `motion.pose_base`, `motion.pose_goal`, `motion.pose_reference` | Base cycles, goal weights, duplicate goals, missing reference key. |
| `motion.step` | Steps with a non-positive duration, a negative lift, overlapping steps on one support, `hold_until` before landing. |
| `motion.locomotion`, `motion.leap` | Locomotion needs exactly one of `span` and `from`. Leap parameters out of range. |
| `motion.constraint`, `motion.dynamic`, `motion.policy`, `motion.exception` | Parameter ranges, blends longer than the span, exceptions without a reason. |
| `motion.unknown_style_key`, `motion.style`, `motion.beat_style` | Style keys and values. |
| `motion.scene` | Scene structure and target key order. |
| `motion.start_state` | `StartStateDoc::problems`. |
| `motion.arc` | Arc spans. |

`validate` also checks the cycle and gesture libraries used by sources.

Constants:

- `MAX_SEED` = 2^53.
- `CYCLES` (11), each with its parameters: `breathe` (`rate`, `depth`), `blink` (`rate`, `duration`), `weight_shift` (`period`, `amount`), `ear_twitch` (`rate`, `amount`), `tail_idle` (`rate`, `amount`), `tail_wag` (`rate`, `amount`), `eye_dart` (`rate`, `amount`), `pant` (`rate`, `amount`), `shiver` (`rate`, `amount`), `undulate` (`rate`, `amplitude`, `count`), `noise` (`amplitude`, `frequency`, takes `channels`).
- `GESTURES` (19): `look`, `glance`, `double_take`, `blink`, `head_tilt`, `nod`, `shake`, `sniff`, `flinch`, `crouch`, `hop`, `ear_flick`, `ear_perk`, `ears_back`, `tail_tuck`, `tail_raise`, `shake_off`, `head_dip`, `weight_settle`.
- `LEGACY_ANIMATIONS` (10): `idle`, `stance`, `walk`, `trot`, `run`, `turn`, `sit`, `rest`, `look`, `express`.

`validate_pose_library` checks a pose library's schema, ids and finite values. `validate_document` checks a `PerformanceDocument`: schema, the revision log's integrity, and the base performance.

## Revisions (`revise.rs`, `ops.rs`)

A `PerformanceDocument` is `{ schema, eval_version, base, log }`. `base` is the performance as first created. `log` is a `MotionLog` (`RevisionLog<MotionOp>`) of revisions, branch heads and the active branch. The log is managed by `thrum_gen_core::revlog` with the prefix `motion.`.

The head of a branch is the base with its effective revision chain applied. `resolve(doc, branch)` applies each revision's stored primitive ops (`expanded`). It never evaluates and never reads a file. `resolve_active` uses the active branch.

A `RevisionDraft` is `{ reason, addresses, ops }`. `preview` expands each op of the draft against the resolved head, applies the primitives, validates the result, and returns a `Preview`, or fails with a rejection. A draft with a `Rollback` op is handled by resolving a scratch log with the rollback appended. `apply` records the draft as a revision with the stored expansion, and only when the result is valid. A validation failure is a rejection whose code is the first error's code. `rollback` builds a draft with `Rollback { to }`. `branch` creates a branch at a revision and `adopt` makes it active. An empty reason is `motion.revision_reason`. A stale `expected_head` is `motion.revision_conflict`.

`check_eval_version` returns the warning `motion.eval_version` when a document was written with a different `eval_version`. `parse_document` and `load_document` parse and check the log. `write_document` writes canonical JSON to a temporary file in the same directory, then renames it over the target, so a reader never sees a partial file. `document_hash` is the hash of the whole document, log included.

### Operations

`MotionOp` has 81 variants, tagged by `op`. They are grouped in the source as: intent (`set_brief`, `set_quality`, `set_read_target`, `remove_read_target`, `set_shot_camera`, `add_arc`, `remove_arc`), time (`set_beat`, `set_beat_style`, `set_timing`, `insert_beat`, `remove_beat`, `split_beat`, `insert_time`, `retime_range`), layers (`add_layer`, `remove_layer`, `set_layer`, `move_layer`), sources (`add_source`, `remove_source`, `set_source_span`, `set_source_param`, `set_cycle_suppress`, `realise_gesture`), poses (`add_pose`, `remove_pose`, `move_pose`, `set_pose_values`, `scale_pose`, `set_pose_interp`, `set_pose_offsets`, `set_pose_goals`, `set_pose_base`, `set_pose_reference`, `apply_pose`), keys (`set_key`, `remove_key`, `shift_keys`, `scale_keys`, `set_track`, `key_from_eval`), animator verbs (`add_anticipation`, `add_overshoot`, `add_hold`, `add_breakdown`, `offset_part`, `mirror_pose`, `copy_pose`, `realise_attitude`), constraints (`add_constraint`, `remove_constraint`, `set_constraint`), dynamics (`add_dynamic`, `remove_dynamic`, `set_dynamic`, `bake_dynamic`), style (`set_style`, `apply_style`), policies (`set_limit_policy`, `remove_limit_policy`, `add_exception`, `remove_exception`), locomotion (`set_path`, `set_speed`, `set_gait_param`, `set_facing`, `pin_footfall`, `unpin_footfall`), steps and leaps (`add_step`, `set_step`, `remove_step`, `set_leap`), scene (`set_scene`, `set_target`, `add_target_key`), start (`set_start`, `set_start_state`, `set_binding`), and history (`rollback`). `patch` sets any field by JSON pointer.

Eighteen of these are verbs (`is_verb`): `split_beat`, `insert_time`, `retime_range`, `scale_pose`, `shift_keys`, `scale_keys`, `realise_gesture`, `apply_pose`, `key_from_eval`, `bake_dynamic`, `add_anticipation`, `add_overshoot`, `add_hold`, `add_breakdown`, `offset_part`, `mirror_pose`, `copy_pose`, `realise_attitude`. The other 63 are primitives (`is_primitive`). `expand` turns a verb into primitives against a performance, and a primitive expands to itself. Four verbs need an evaluator (`needs_evaluator`): `key_from_eval`, `bake_dynamic`, `realise_gesture`, `realise_attitude`. `expand_with_diagnostics` also returns warnings, such as `motion.mirror_unsigned`.

`apply_primitive` applies one primitive to a `Performance`. A revision stores both the ops it was drafted with and the primitives they expanded to. Replay applies only the primitives, so resolving a document never calls an `Evaluator`.

`Evaluator` has four methods: `channel_values_at`, `gesture_expansion`, `dynamic_keys` and `attitude_expansion`. The crate that evaluates performances implements it.

`time_refs(perf)` lists every `TimeRef` stored in a performance, each with its JSON pointer. `mirror_channel(channel)` swaps the whole name parts `left` and `right` in a channel id, and leaves other parts unchanged.

## Element addressing and diff (`elements.rs`, `diff.rs`)

`ElementKind` names the addressable kinds: `Beat`, `Layer`, `Source`, `Pose`, `Constraint`, `Dynamic`, `Exception`, `LimitPolicy`, `Arc`, `Target`, `ReadTarget`, `Quality`, `StyleKey`, `BeatStyleKey`, `Step`, `Track`, `GaitParam`, `FootfallPin`. `element_ids` lists the ids of a kind. Footfall pins are written `<support>/<index>`. `nearest_ids` ranks ids by edit distance, and unknown-element errors use it to suggest names.

`diff(a, b)` compares two resolved performances by element address, not array position. It returns `MotionDiff` with `added`, `removed`, `changed` (with the changed fields), and a per-group `summary`. Addresses have these forms: `performance`, `intent`, `read_target:<id>`, `arc:<id>`, `timing`, `beat_order`, `beat:<id>`, `layer_order`, `layer:<id>`, `source:<id>`, `pose:<source>/<id>`, `track:<source>/<channel>`, `key:<source>/<channel>@` followed by the canonical JSON of the key's time reference, `step:<id>`, `constraint:<id>`, `dynamic:<id>`, `style`, `style:<key>`, `limit:<id>`, `exception:<id>`, `scene`, `surface:<id>`, `target:<id>`, `start`, `start_state`, and `binding`.

## Pose libraries (`poselib.rs`)

A `PoseLibrary` is `{ schema, id, poses }`, where `poses` maps a pose name to a `NamedPose { values, doc }`. Values are channel id to number, in channel units. `PoseLibrary::pose(name)` returns the values.

The op `ApplyPose` stores the library name, the pose name, the source, the time, a mask, a weight and the values to apply. `ops.rs` does not reference the `PoseLibrary` type. Loading the library is the caller's job.

## Source files

- `crates/thrum-gen-motion/src/lib.rs`
- `crates/thrum-gen-motion/src/ir.rs`
- `crates/thrum-gen-motion/src/ops.rs`
- `crates/thrum-gen-motion/src/time.rs`
- `crates/thrum-gen-motion/src/track.rs`
- `crates/thrum-gen-motion/src/scene.rs`
- `crates/thrum-gen-motion/src/style.rs`
- `crates/thrum-gen-motion/src/start.rs`
- `crates/thrum-gen-motion/src/template.rs`
- `crates/thrum-gen-motion/src/template_store.rs`
- `crates/thrum-gen-motion/src/repertoire.rs`
- `crates/thrum-gen-motion/src/validate.rs`
- `crates/thrum-gen-motion/src/revise.rs`
- `crates/thrum-gen-motion/src/select.rs`
- `crates/thrum-gen-motion/src/canonical.rs`
- `crates/thrum-gen-motion/src/elements.rs`
- `crates/thrum-gen-motion/src/diff.rs`
- `crates/thrum-gen-motion/src/poselib.rs`
- `crates/thrum-gen-motion/src/util.rs`
- `assets/gen/repertoire/creature.repertoire.json`
- `assets/gen/repertoire/templates/`
- `assets/gen/graph/templates/`
- `assets/gen/schemas/motion.schema.json`, `motion-template.schema.json`, `repertoire.schema.json`, `pose.schema.json`, `style.schema.json`, `scene.schema.json`

## Wired into Thrum

Checked in this session with:

```
grep -rn "thrum_gen_motion\|thrum-gen-motion" crates --include=*.rs --include=*.toml
```

Dropping results under `crates/thrum-gen-` leaves no lines. So:

**(a) Direct calls from Thrum code outside `crates/thrum-gen-*`: none.** No crate outside the `thrum-gen-*` family names `thrum_gen_motion` in a Rust source file or a `Cargo.toml`. `crates/thrum-tools/Cargo.toml` does not depend on `thrum-gen-motion`.

**(b) The crate is used, but only through `thrum-gen-runtime`.** It is not vendored and unused:

- `crates/thrum-gen-runtime/Cargo.toml:17` declares `thrum-gen-motion`, so the runtime depends on it directly. The runtime's motion commands import its items, for example `crates/thrum-gen-runtime/src/commands/motion_cmds.rs:16` (`check_template`, `instantiate`, `resolved_hash`, `validate_document`, and others) and `crates/thrum-gen-runtime/src/commands/repertoire_cmds.rs:15`.
- `crates/thrum-tools/Cargo.toml:22` declares `thrum-gen-runtime`, so `thrum-tools` reaches the motion crate through its dependencies. `thrum-tools` has no direct dependency on `thrum-gen-motion`.
- `crates/thrum-tools/src/tools_gen.rs:11` imports `execute` from `thrum_gen_runtime`. The `gen` family is registered in `crates/thrum-tools/src/lib.rs:31`.
- `gen.command` (`crates/thrum-tools/src/tools_gen.rs:257`) runs any runtime command by its runtime name. Its `dispatch` (`tools_gen.rs:40`) builds a request and calls the runtime's `execute` (`tools_gen.rs:48`). The runtime registry (`crates/thrum-gen-runtime/src/commands/mod.rs:257` and `:269`) includes `motion_cmds::specs()` and `repertoire_cmds::specs()`. So the runtime's `motion.*` and `repertoire.*` commands are reachable from Thrum through `gen.command`. `gen.schema` describes the runtime's command catalogue, so it lists them too.

Other uses sit inside `crates/thrum-gen-*` and are not Thrum callers: `thrum-gen-behaviour`, `thrum-gen-graph`, `thrum-gen-locomotion`, `thrum-gen-observe`, `thrum-gen-perform`, `thrum-gen-perform-bridge`, `thrum-gen-relate`. `thrum-gen-perform-bridge/src/performer.rs:20` names `assets/gen/repertoire/creature.repertoire.json`, and `performer.rs:67` loads it through `TemplateStore::load`. The graph document `assets/gen/graph/quadruped.graph.json` references the twelve graph templates by path.
