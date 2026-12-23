# Creature definition format

A creature is one JSON file. The file is the only editable source of truth: geometry, rig, paint, mind and motor control are all derived from it when it is loaded, and every live edit replaces the file's content as a new revision.

The format is implemented by `crates/thrum-core/src/def.rs` (structure, validation, parameter addressing), `crates/thrum-core/src/graph.rs` (expression graphs), `crates/thrum-mind/src/policy.rs` (behaviour vocabulary), `crates/thrum-motor/src/params.rs` (motor vocabulary) and `crates/thrum-morph/src/resolve.rs` (anatomy constraints). The demonstration files are `creatures/tansy.json` and `creatures/quill.json`.

Units and conventions are those of `thrum-core`: right-handed, +Y up, +Z forward (a creature at yaw 0 faces +Z), +X is the creature's left. Lengths are metres, times seconds, angles radians, except names ending in `_deg`, which are degrees. Colours are sRGB triples in [0, 1].

## Top level

| Field | Required | Type | Meaning |
|---|---|---|---|
| `format_version` | yes | integer | Must be `1` (`thrum_core::FORMAT_VERSION`). A value newer than the build is rejected. Files read back by the glTF sidecar reader are checked the same way. |
| `id` | yes | string | Stable creature identifier. A live edit cannot change it. Must be non-empty. |
| `name` | yes | string | Display name. |
| `description` | no | string | Free text. |
| `seed` | yes | integer (u64) | Seeds the mind and motor random streams. The same seed, definition and stimuli reproduce the same run. |
| `morphology` | yes | object | Anatomy: `cell_size` and `parts`. |
| `materials` | yes | object | Surfaces, paint layers, eye colours, nose colour, decals. |
| `personality` | yes | object | Six persistent traits. |
| `perception` | no | object | Sensing limits. Defaults apply when absent. |
| `behavior` | yes | object | Behaviour policy: an expression graph and the intents that read it. |
| `motor` | no | object | Motor tuning: fixed parameter values and an optional motor graph. |

## Morphology

`morphology` has two fields:

* `cell_size` (number, default `0.006`): the marching-grid cell size in metres. It must lie in [0.002, 0.03]. Smaller values resolve finer detail and take longer to build. The demonstration files use `0.005`.
* `parts` (array): the anatomical parts, in definition order.

Each part is an object:

| Field | Required | Meaning |
|---|---|---|
| `id` | yes | Unique within the creature, non-empty, without dots, and not `personality`. Parameter paths use this id (`ear.length`). |
| `kind` | yes | One of the twelve part kinds below. |
| `parent` | yes, except the torso | Id of the part this one attaches to. |
| `mirror` | no (default `false`) | Instantiates the part on both sides as `<id>.l` (creature's left, +X) and `<id>.r`. A child of a mirrored part must itself be mirrored. |
| `params` | no | Explicit parameter values. Any parameter not listed takes its default from the table below. |
| `material` | no | Key into `materials.surfaces`. Defaults to `body`. |

### Part kinds and attachment rules

Validation (`CreatureDef::validate`) enforces these rules. A definition must contain exactly one torso.

| Kind | Role | May attach to |
|---|---|---|
| `torso` | The trunk. Has no parent. | nothing (root) |
| `neck` | Neck between torso and head | `torso` |
| `head` | Head | `neck` or `torso` |
| `snout` | Muzzle beyond the skull | `head` |
| `jaw` | Lower jaw | `snout` |
| `eye` | Eyeball and socket | `head` |
| `ear` | Ear | `head` |
| `horn` | Horn | `head` |
| `leg` | Leg with knee, ankle and paw | `torso` |
| `arm` | Arm with elbow and hand | `torso` |
| `tail` | Tail | `torso` |
| `tuft` | Anchored ellipsoid lump, for example a crest | `torso` or `head` |

### Parameters

Every parameter has bounds. Setting a value outside them is refused. The tables below are generated from the `param_specs` function in `def.rs`; the values are the source values, not rounded. `Default` is the value used when `params` does not name the parameter.

#### `torso`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `length` | 0.04 | 0.8 | 0.22 | hip-to-chest distance along the spine (m) |
| `width` | 0.04 | 0.6 | 0.17 | full body width (m) |
| `height` | 0.04 | 0.6 | 0.16 | full body height (m) |
| `chest` | 0.5 | 1.8 | 1.0 | chest girth scale |
| `belly` | 0.5 | 1.8 | 1.05 | belly girth scale |
| `hip` | 0.5 | 1.8 | 0.95 | hip girth scale |
| `belly_sag` | -0.3 | 0.6 | 0.12 | how far the belly hangs below the spine line, as a fraction of height |
| `pitch_deg` | -20.0 | 90.0 | 4.0 | spine pitch: 0 horizontal (quadruped), 90 upright (biped) |
| `stance` | 0.6 | 0.98 | 0.88 | leg extension ratio of the supporting legs at rest |
| `blend` | 0.005 | 0.2 | 0.05 | smooth blend radius between body masses (m) |

#### `neck`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `length` | 0.0 | 0.4 | 0.06 | neck length (m) |
| `radius` | 0.01 | 0.25 | 0.055 | neck radius at the base (m) |
| `taper` | 0.4 | 1.3 | 0.85 | radius ratio at the head end |
| `pitch_deg` | -30.0 | 110.0 | 50.0 | neck direction above horizontal-forward |
| `fore` | -1.0 | 1.0 | 0.55 | attachment position along the chest front (fraction) |
| `rise` | -1.0 | 1.0 | 0.35 | attachment height on the chest (fraction of half height) |
| `blend` | 0.005 | 0.2 | 0.045 | smooth blend radius (m) |

#### `head`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `size` | 0.02 | 0.4 | 0.095 | base head radius (m) |
| `width` | 0.5 | 1.8 | 1.08 | width scale |
| `height` | 0.5 | 1.8 | 0.94 | height scale |
| `depth` | 0.5 | 1.8 | 1.0 | front-to-back scale |
| `tilt_deg` | -45.0 | 45.0 | 0.0 | resting head pitch, positive looks up |
| `cheek` | 0.0 | 0.8 | 0.25 | cheek fullness |
| `brow` | 0.0 | 0.6 | 0.1 | brow ridge fullness above the eyes |
| `scale` | 0.3 | 3.0 | 1.0 | uniform scale of the head and everything attached to it |
| `blend` | 0.005 | 0.2 | 0.04 | smooth blend radius (m) |

#### `snout`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `length` | 0.0 | 0.4 | 0.05 | muzzle length beyond the skull (m) |
| `width` | 0.15 | 1.0 | 0.52 | width as a fraction of head width |
| `height` | 0.15 | 1.0 | 0.42 | height as a fraction of head height |
| `drop` | -0.4 | 0.8 | 0.28 | vertical offset below the head centre (fraction of half height) |
| `taper` | 0.3 | 1.2 | 0.8 | tip radius ratio |
| `nose` | 0.0 | 0.06 | 0.014 | nose pad radius (m), 0 for none |
| `blend` | 0.005 | 0.2 | 0.03 | smooth blend radius (m) |

#### `jaw`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `length` | 0.3 | 1.2 | 0.85 | jaw length relative to the muzzle |
| `width` | 0.2 | 1.2 | 0.8 | jaw width relative to the muzzle |
| `depth` | 0.1 | 1.0 | 0.45 | jaw thickness relative to muzzle height |
| `drop` | 0.0 | 1.0 | 0.45 | how far the jaw sits below the muzzle axis (fraction of muzzle height) |
| `blend` | 0.002 | 0.1 | 0.012 | smooth blend radius (m) |

#### `eye`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `size` | 0.004 | 0.1 | 0.027 | eyeball radius (m) |
| `spacing` | 0.05 | 0.95 | 0.5 | lateral position on the face (fraction of half width) |
| `height` | -0.7 | 0.8 | 0.12 | vertical position on the face (fraction of half height) |
| `bulge` | 0.0 | 1.0 | 0.45 | how far the eyeball protrudes from the skull |
| `iris` | 0.2 | 0.98 | 0.72 | iris radius as a fraction of the eye |
| `pupil` | 0.1 | 0.95 | 0.55 | pupil radius as a fraction of the iris |
| `lid` | 0.0 | 0.9 | 0.12 | resting upper eyelid closure |

#### `ear`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `length` | 0.01 | 0.5 | 0.09 | ear length (m) |
| `width` | 0.008 | 0.25 | 0.05 | ear width at the base (m) |
| `thickness` | 0.003 | 0.08 | 0.012 | ear thickness (m) |
| `tip` | 0.1 | 1.3 | 0.45 | tip width ratio; below 1 is pointed |
| `side` | 0.0 | 1.0 | 0.6 | lateral attachment (fraction of half width) |
| `up` | -0.3 | 1.0 | 0.7 | vertical attachment (fraction of half height) |
| `back` | -1.0 | 1.0 | 0.15 | attachment behind the head centre (fraction of half depth) |
| `splay_deg` | -30.0 | 120.0 | 22.0 | outward tilt from vertical |
| `back_deg` | -60.0 | 90.0 | 8.0 | backward tilt |
| `blend` | 0.002 | 0.1 | 0.014 | smooth blend radius (m) |

#### `leg`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `upper` | 0.02 | 0.5 | 0.085 | upper leg length (m) |
| `lower` | 0.02 | 0.5 | 0.085 | lower leg length (m) |
| `foot` | 0.01 | 0.2 | 0.04 | paw length forward of the ankle (m) |
| `thickness` | 0.008 | 0.2 | 0.036 | upper leg radius (m) |
| `taper` | 0.3 | 1.2 | 0.68 | ankle radius ratio |
| `paw` | 0.008 | 0.15 | 0.03 | paw radius (m) |
| `toes` | 0.0 | 1.0 | 0.35 | toe bump prominence |
| `muscle` | 0.0 | 1.0 | 0.4 | fullness of the thigh or shoulder muscle |
| `at_u` | 0.0 | 1.0 | 0.0 | attachment along the spine: 0 hip, 1 chest |
| `at_side` | 0.0 | 1.3 | 0.62 | lateral attachment (fraction of half width) |
| `at_drop` | -0.5 | 1.2 | 0.35 | attachment below the spine (fraction of half height) |
| `stance_side` | -0.6 | 0.8 | 0.05 | extra lateral foot offset (fraction of half width) |
| `stance_fore` | -0.8 | 0.8 | 0.0 | foot offset forward of the hip joint (fraction of leg length) |
| `knee` | -1.0 | 1.0 | 1.0 | knee bend direction: +1 forward, -1 backward |
| `blend` | 0.005 | 0.2 | 0.03 | smooth blend radius (m) |

#### `arm`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `upper` | 0.01 | 0.4 | 0.055 | upper arm length (m) |
| `lower` | 0.01 | 0.4 | 0.055 | forearm length (m) |
| `hand` | 0.005 | 0.12 | 0.022 | hand radius (m) |
| `thickness` | 0.005 | 0.15 | 0.022 | upper arm radius (m) |
| `taper` | 0.3 | 1.2 | 0.8 | wrist radius ratio |
| `at_u` | 0.0 | 1.0 | 0.92 | attachment along the spine: 0 hip, 1 chest |
| `at_side` | 0.0 | 1.3 | 0.9 | lateral attachment (fraction of half width) |
| `at_drop` | -0.8 | 1.0 | -0.1 | attachment below the spine (fraction of half height) |
| `hang_deg` | 0.0 | 100.0 | 22.0 | outward angle from straight down |
| `fore_deg` | -60.0 | 90.0 | 12.0 | forward swing of the resting arm |
| `elbow_deg` | 0.0 | 120.0 | 28.0 | resting elbow bend |
| `blend` | 0.005 | 0.2 | 0.025 | smooth blend radius (m) |

#### `tail`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `length` | 0.01 | 0.8 | 0.16 | tail length (m) |
| `base` | 0.005 | 0.2 | 0.032 | radius at the base (m) |
| `tip` | 0.003 | 0.2 | 0.016 | radius at the tip (m) |
| `lift_deg` | -60.0 | 110.0 | 38.0 | angle of the tail base above horizontal-backward |
| `curl_deg` | -120.0 | 200.0 | 35.0 | total upward curl along the tail |
| `tuft` | 0.0 | 0.12 | 0.0 | tuft radius at the tip (m), 0 for none |
| `at_drop` | -1.0 | 1.0 | -0.25 | attachment below the spine (fraction of half height) |
| `blend` | 0.005 | 0.2 | 0.03 | smooth blend radius (m) |

#### `horn`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `length` | 0.005 | 0.3 | 0.04 | horn length (m) |
| `radius` | 0.003 | 0.08 | 0.012 | base radius (m) |
| `side` | 0.0 | 1.0 | 0.3 | lateral attachment (fraction of half width) |
| `up` | -0.3 | 1.0 | 0.9 | vertical attachment (fraction of half height) |
| `back` | -1.0 | 1.0 | 0.0 | attachment behind the head centre (fraction of half depth) |
| `splay_deg` | -30.0 | 120.0 | 12.0 | outward tilt from vertical |
| `back_deg` | -60.0 | 90.0 | 20.0 | backward tilt |

#### `tuft`

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `at_x` | -1.5 | 1.5 | 0.0 | lateral anchor in the parent frame (fraction of half width) |
| `at_y` | -1.5 | 1.5 | 0.0 | vertical anchor in the parent frame (fraction of half height) |
| `at_z` | -1.5 | 1.5 | 0.0 | fore-aft anchor in the parent frame (fraction of half depth) |
| `rx` | 0.003 | 0.3 | 0.03 | lateral radius (m) |
| `ry` | 0.003 | 0.3 | 0.03 | vertical radius (m) |
| `rz` | 0.003 | 0.3 | 0.03 | fore-aft radius (m) |
| `blend` | 0.002 | 0.2 | 0.03 | smooth blend radius (m) |


### Addressing

A morphology parameter is addressed as `<part id>.<parameter>`, for example `leg_front.upper`. `personality.<trait>` addresses a trait, `perception.<name>` a perception field, and `motor.<name>` a motor parameter. `creature.set_param` and the overrides of `sim.replay` accept all four kinds of path. `creature.set_params` accepts morphology, `personality.` and `motor.` paths; use `creature.set_param` for `perception.` paths.

## Materials

```json
"materials": {
  "surfaces": { "body": { "color": [0.84, 0.56, 0.3], "roughness": 0.78 } },
  "layers": [],
  "eye": { "sclera": [0.97, 0.96, 0.94], "iris": [0.25, 0.42, 0.3], "pupil": [0.03, 0.03, 0.04] },
  "nose_color": [0.09, 0.07, 0.08],
  "decals": []
}
```

* `surfaces`: a map from name to `{color, roughness}`. `roughness` defaults to `0.75`. The name `body` is required. Each part's `material` key selects one surface; an unknown key is a validation error.
* `layers`: paint layers, applied in list order over the base colour (see below). Optional.
* `eye`: sclera, iris and pupil colours. The values shown are the defaults used when the field is absent.
* `nose_color`: colour of the nose pad. Default `[0.09, 0.07, 0.08]`.
* `decals`: crisp painted strokes (see below). Optional.
* `style`: the creature's artistic render style in the lit view: `plush` (felted soft toy), `toon` (cel shading with an ink line) or `painterly` (storybook gouache). These draw the coat as one sculpted surface at the fur's volume instead of strands. Leave it out for strand fur. Optional; render modes other than `lit` override it.

Changing colours, roughness, eye colours, layers or decals is a repaint: geometry and rig are not rebuilt (`creature.set_material`).

### Paint layers

A layer is `{ "id", "kind", "color", "amount", "parts" }`:

* `id`: unique identifier, used by `creature.set_material` with `layer` and `remove_layer`.
* `kind`: an object tagged by `type`, one of the kinds below.
* `color`: sRGB colour.
* `amount` (default `1.0`): blend strength of the layer.
* `parts` (default empty): definition ids of the parts the layer applies to. Empty means every part. Mirrored parts match their definition id, so `leg` covers both legs.

| `type` | Fields | Effect |
|---|---|---|
| `underside` | `softness` | Lighter underside: weight grows where the surface faces down. |
| `distal` | `start`, `softness` | Towards the far end of a limb, tail or ear, beyond `start` in [0, 1] along the part. |
| `spots` | `scale`, `threshold`, `seed` | Noise blotches in rest space. |
| `mask` | `anchor`, `at`, `radius`, `softness` | A soft ball around the point `at` in the frame of the part instance `anchor` (normalised coordinates); `radius` in metres. |
| `bands` | `count`, `width` | Bands running along the part axis. |
| `front` | `softness` | The side of a part that faces the creature's front (for example the inner ear). |

### Decals

A decal is a crisp stroke evaluated per pixel in rest space:

```json
{ "id": "mouth_l", "anchor": "snout", "a": [0.0, -0.45, 0.95], "b": [0.5, -0.75, 0.55], "radius": 0.0022, "color": [0.25, 0.14, 0.12] }
```

* `anchor`: the part whose frame the points `a` and `b` are given in, normalised by that part's radii.
* `radius`: stroke radius in metres. It is scaled by the part's scale.
* `color`: sRGB colour.

`anchor` matches both part instance names and definition ids. A decal on a mirrored part is drawn on both sides, with the x coordinate of `a` and `b` flipped on the right side. Each stroke is split into four segments and projected onto the body surface before it is drawn.

The renderer's scene shader holds at most 24 decals (`MAX_DECALS`). Any beyond that are not drawn, and no validation error is raised.

## Personality

```json
"personality": { "curiosity": 0.8, "caution": 0.55, "sociability": 0.55, "energy": 0.55, "confidence": 0.45, "excitability": 0.45 }
```

Six traits, each in [0, 1]: `curiosity`, `caution`, `sociability`, `energy`, `confidence`, `excitability`. They are fixed for the life of a definition; internal state (arousal, fear, fatigue, mood, curiosity drive, attention) changes at runtime instead. The behaviour graph reads them as `trait.<name>` inputs. Set with `personality.<trait>`.

## Perception

| Field | Default | Constraint | Meaning |
|---|---|---|---|
| `fov_deg` | `210.0` | (0, 360] | Total horizontal field of view in degrees. |
| `view_range` | `4.0` | > 0 | Farthest distance at which anything is seen, in metres. Reduced in low light. |
| `hearing_range` | `6.0` | >= 0 | Distance at which a sound of loudness 1 is just audible, in metres. |
| `near_sense` | `0.3` | >= 0 | Radius within which things are sensed regardless of direction, in metres. |
| `memory_span` | `20.0` | > 0 | Seconds an unobserved thing stays as a percept. |

Set with `perception.<name>`. Sounds are kept as percepts for 2 seconds regardless of `memory_span`.

## Behaviour

```json
"behavior": {
  "graph": { "nodes": { "...": { "op": "..." } } },
  "intents": [ { "id": "observe", "kind": "observe", "utility": "u_observe", "params": {} } ],
  "hysteresis": 0.08,
  "min_commit": 0.8,
  "urgent_margin": 0.35
}
```

* `graph`: a graph document (see the expression language below).
* `intents`: the list of intents. It must not be empty; ids must be non-empty and unique.
* `hysteresis` (default `0.08`): utility bonus given to the active intent, so the creature does not flip between near-equal intents.
* `min_commit` (default `0.8`): seconds an intent stays active before a challenger may replace it.
* `urgent_margin` (default `0.35`): a challenger that beats the active intent by this margin may replace it before `min_commit` has elapsed.
* `hysteresis`, `min_commit` and `urgent_margin` must be finite and non-negative.

Each tick every intent's `utility` is evaluated. The highest adjusted utility wins, subject to the commit rule above. The chosen intent's `params` then set the motor intent (below).

### Intents

Each intent is `{ "id", "kind", "utility", "params" }`:

* `id`: unique name, used in traces and by `sim.compare_runs` summaries.
* `kind`: one of the motor behaviours in `thrum_core::def::IntentKind`:

| `kind` | Meaning |
|---|---|
| `idle` | Stay put, relaxed; attention drifts. |
| `observe` | Stay put and attend to the focus. |
| `approach` | Walk towards the focus, stopping at `standoff`. |
| `investigate` | Close-range inspection: lean in, sniff. |
| `retreat` | Back away from the focus while watching it. |
| `flee` | Turn and move away fast. |
| `rest` | Settle and recover energy. |
| `wander` | Amble to a self-chosen nearby spot. |
| `backflip` | Crouch, leap and turn one backward somersault on the spot. One flip per time the intent becomes active. |

* `utility`: a graph operand (a node name, an input name, or a number). The highest value wins.
* `params`: map from recognised parameter names to graph operands. Each value is evaluated every tick.

Recognised `params` names. Any other name is an error. A value replaces the default that the intent kind would otherwise use for that quantity. Each is clamped to the range shown when the motor intent is built:

| Name | Range or unit | Meaning |
|---|---|---|
| `speed` | [0, 1] fraction of top speed | Desired movement speed. |
| `standoff` | metres | Stop when within this distance of the move target. |
| `crouch` | [0, 1] | Crouch target. |
| `lean` | [-1, 1] | -1 leaning back, +1 leaning in. |
| `head_height` | [-1, 1] | -1 head low, +1 head high. |
| `ears` | [-1, 1] | -1 flattened back, +1 pricked forward. |
| `tail` | [-1, 1] | -1 tucked, +1 high. |
| `tail_wag` | [0, 1] | Wag amount. |
| `attention` | [0, 1] | 0 gaze drifts freely, 1 gaze locked on the focus. |
| `distance` | metres | How far `retreat` and `flee` move away from the focus. |
| `radius` | metres | Radius of the area `wander` moves within. |

### Behaviour inputs

Graph nodes read these names. The order is the order of `thrum_mind::INPUTS`.

| Input | Meaning |
|---|---|
| `trait.curiosity`, `trait.caution`, `trait.sociability`, `trait.energy`, `trait.confidence`, `trait.excitability` | Personality traits. |
| `state.arousal`, `state.fear`, `state.fatigue`, `state.mood`, `state.curiosity`, `state.attention` | Internal state. Curiosity is the accumulated drive to investigate. |
| `focus.present` | 1 when something is attended, otherwise 0. |
| `focus.distance` | Metres to the attended thing; 99 with no focus. |
| `focus.threat`, `focus.interest`, `focus.novelty`, `focus.familiarity` | Appraisal of the attended thing, each in [0, 1]. |
| `focus.closing_speed` | Metres per second; positive when approaching. |
| `focus.size` | Radius of the attended thing, in metres. |
| `focus.visible` | 1 when currently sensed. |
| `focus.is_creature`, `focus.is_sound` | 1 when the attended thing is another creature or a sound. |
| `body.speed` | Current speed as a fraction of top speed. |
| `body.blocked`, `body.arrived` | 1 when movement is obstructed or the move target was reached. |
| `intent.time` | Seconds in the active intent. |
| `env.light`, `env.noise` | Environment light and background noise, in [0, 1]. |
| `state.playfulness` | The urge to play, in [0, 1]. It rises slowly while the creature is content and rested, jumps with gentle touch, falls with fear, and returns to 0 when a backflip lands. |
| `body.flipping` | 1 from the wind-up of a backflip until its landing has been absorbed. |

### Expression graph

A graph is `{ "nodes": { "<name>": { "op": "<operator>", ... } } }`. Each node computes a number or a boolean. An operand is either a number literal or a string: a string names a node, checked first, or an input from the vocabulary above.

| `op` | Fields | Result |
|---|---|---|
| `add`, `sub`, `mul`, `min`, `max` | `a`, `b` | Number. |
| `div` | `a`, `b` | Number. Division by a value with magnitude below 1e-9 gives 0. |
| `neg`, `abs` | `a` | Number. |
| `inv` | `a` | `1 - a`. |
| `clamp` | `x`, `lo`, `hi` | `x` limited to [lo, hi]. |
| `lerp` | `a`, `b`, `t` | `a + (b - a) * t`. |
| `smoothstep` | `lo`, `hi`, `x` | Hermite ramp from 0 at `lo` to 1 at `hi`, clamped. |
| `curve` | `x`, `points` | Piecewise-linear curve through `points` (an array of `[x, y]` with ascending `x`), clamped at the ends. |
| `gt`, `lt` | `a`, `b` | Boolean: `a > b`, `a < b`. |
| `and`, `or` | `a`, `b` | Boolean operands. |
| `not` | `a` | Boolean operand. |
| `select` | `cond`, `a`, `b` | Number: `a` when the boolean `cond` holds, otherwise `b`. |

A boolean is true when its value is above 0.5. A non-finite result is stored as 0. The graph has no loops, user functions or side effects. Compilation rejects cycles, unknown references, a node that has the same name as an input, and operands of the wrong type. The compiled graph is validated before a new definition becomes live.

## Motor

```json
"motor": {
  "params": { "sway": 1.1, "breath_rate": 0.55 },
  "graph": { "nodes": { "bob": { "op": "lerp", "a": 0.8, "b": 1.0, "t": "arousal" } } }
}
```

* `params`: map from motor parameter names to values inside their bounds. Unknown names and out-of-range values are rejected.
* `graph`: optional motor graph in the same expression language. A node whose name equals a motor parameter drives that parameter every tick. Its value is clamped to the parameter's bounds. The example above makes `bob` vary with arousal.
* `physics`: optional boolean, default `false` (and omitted when false). When `true` the creature is also simulated as a physical body (docs/physics.md, section 5): the motor's pose becomes the target its muscles track, its root, pose and body feedback come from the physics, and a `backflip` intent plays the learnt `flip` skill from `assets/skills/<id>.skills.json` (learnt with the `physics.learn` tool).

The motor graph's input vocabulary (`thrum_motor::GRAPH_INPUTS`) is: `arousal`, `fear`, `fatigue`, `mood`, `attention`, `speed` (fraction of top speed on the previous tick), and `crouch` (current crouch, 0 to 1). A node cannot have the same name as an input.

Motor parameters, from `crates/thrum-motor/src/params.rs` (`SPECS`). Lengths are fractions of leg length unless stated:

| Parameter | Min | Max | Default | Meaning |
|---|---|---|---|---|
| `top_speed` | 0.5 | 8.0 | 3.1 | top speed in leg lengths per second |
| `accel` | 0.2 | 12.0 | 2.4 | acceleration in top speeds per second |
| `turn_rate` | 0.5 | 12.0 | 3.6 | maximum body turn rate (rad/s) |
| `step_length` | 0.2 | 1.4 | 0.72 | distance a foot may trail before it steps |
| `step_height` | 0.05 | 0.8 | 0.32 | foot lift at mid swing |
| `step_time` | 0.08 | 0.6 | 0.22 | swing duration at rest (s); shortens with speed |
| `stance_width` | 0.6 | 1.8 | 1.0 | lateral foot spacing multiplier |
| `bob` | 0.0 | 2.0 | 1.0 | how strongly gait drives vertical body motion |
| `sway` | 0.0 | 2.5 | 1.0 | weight shift towards the supporting feet |
| `lean_into_motion` | 0.0 | 2.5 | 1.0 | body pitch with acceleration and roll into turns |
| `breath_rate` | 0.1 | 1.5 | 0.42 | resting breaths per second |
| `breath_depth` | 0.0 | 2.5 | 1.0 | breathing amplitude |
| `blink_interval` | 0.8 | 12.0 | 3.4 | mean seconds between blinks |
| `head_speed` | 0.3 | 6.0 | 2.4 | head tracking response (Hz) |
| `eye_speed` | 2.0 | 20.0 | 9.0 | eye tracking response (Hz) |
| `head_share` | 0.0 | 1.0 | 0.7 | share of a gaze shift taken by head and neck rather than eyes |
| `ear_liveliness` | 0.0 | 2.5 | 1.0 | ear tracking, flicks and follow-through |
| `tail_liveliness` | 0.0 | 2.5 | 1.0 | tail sway, wag and follow-through |
| `idle_drift` | 0.0 | 2.5 | 1.0 | slow involuntary weight and posture drift when standing |
| `posture_speed` | 0.3 | 6.0 | 1.8 | rate at which posture follows intention (Hz) |
| `arm_swing` | 0.0 | 2.5 | 1.0 | arm counter-swing while walking |

## Constraint issues

Anatomy is resolved into a blueprint, and the resolver records issues. An issue with severity `error` prevents the build, so the live creature keeps its previous revision. A `warning` is reported (in `creature.constraints`, `creature.inspect` and `diag.validation`) and the build proceeds.

| Code | Severity | Condition |
|---|---|---|
| `torso.missing` | error | The resolved anatomy has no torso. |
| `legs.none` | warning | No legs. The body rests on the ground. |
| `leg.unreachable` | error | The leg cannot reach the ground from its attachment: the two-bone solution has no valid knee. |
| `leg.overbent` | warning | At rest the ankle is closer to the attachment than 45% of the leg's length. |
| `part.too_thin` | error | Ankle radius (`taper` times `thickness`), wrist radius, or tail tip radius is below 1.3 mesh cells; or ear thickness is below 1.25 mesh cells. The message names the part. |
| `head.missing` | warning | No head. |
| `eye.too_large` | error | An eye's radius exceeds 75% of the smaller skull radius. |
| `eye.large` | warning | An eye's radius exceeds 55% of the smaller skull radius. |
| `eye.overlap` | warning | Two eyes' centres are closer than 1.7 eye radii. |
| `balance.com_outside_support` | warning | The estimated centre of mass lies outside the range of foot contacts, with a margin. |

Definition-level validation (`CreatureDef::validate` and `thrum_sim::validate_def`) reports errors without codes. Examples of the messages: "creature id is empty"; "exactly one torso is required, found N"; "part X cannot attach to Y"; "part X attaches to mirrored Y and must be mirrored too"; "materials.surfaces must define body"; "part X uses unknown material M"; "behavior.intents is empty"; "morphology.cell_size must be within [0.002, 0.03]"; "definition format_version N is newer than supported 1"; "perception: values out of range"; and the policy and motor-program compile errors.

## Minimal skeleton

A definition needs a torso, a `body` material, all six personality traits and at least one intent. Everything else may be left to its default:

```json
{
  "format_version": 1,
  "id": "example",
  "name": "Example",
  "seed": 1,
  "morphology": {
    "parts": [
      { "id": "torso", "kind": "torso" },
      { "id": "head", "kind": "head", "parent": "torso" }
    ]
  },
  "materials": { "surfaces": { "body": { "color": [0.6, 0.6, 0.6] } } },
  "personality": { "curiosity": 0.5, "caution": 0.5, "sociability": 0.5, "energy": 0.5, "confidence": 0.5, "excitability": 0.5 },
  "behavior": {
    "graph": { "nodes": { "u_idle": { "op": "add", "a": 0.22, "b": 0.0 } } },
    "intents": [ { "id": "idle", "kind": "idle", "utility": "u_idle" } ]
  }
}
```

The example has no legs, so resolving it produces the `legs.none` warning. Load it with `creature.create` and read the issues with `creature.constraints`.
