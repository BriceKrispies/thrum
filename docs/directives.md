# Directives

A directive is a goal given to a creature in plain words: "pick up speed until you're in a
full sprint", "sneak up on the ball", "wander and sniff around", "come here", "calm down",
"play with the ball". The creature pursues it as a **drive**, a persistent goal in its mind,
and keeps reacting to the world while it does.

Every directive, whatever its words, resolves to the same data: a `Drive`. Nothing downstream
has directive-specific code. The drive biases which intent the mind picks, sets the motor
intent's target, pace and manner each tick, and ends on its own end condition.

## Where it lives

| Piece | Location |
|---|---|
| `Drive`, `DriveGoal`, `SpeedProfile`, `Until`, `MANNER_KEYS` | `crates/thrum-core/src/directive.rs` |
| `StimulusKind::Direct { creature, drive }` | `crates/thrum-core/src/world.rs` |
| `MotorIntent::{urgency, energy, stealth}` | `crates/thrum-core/src/intent.rs` |
| `IntentKind::Travel` | `crates/thrum-core/src/def.rs` |
| Lexicon (`translate`) and the external translator hook | `crates/thrum-mind/src/directive.rs` |
| Drive timers, preemption, bias, motor output | `crates/thrum-mind/src/drive.rs` |
| Drive state (`MindState::drives`, `drive_preempted`) | `crates/thrum-mind/src/state.rs` |
| Stimulus application | `crates/thrum-sim/src/world.rs` (`apply_stimulus`) |
| Tools `creature.direct`, `creature.drives`, `creature.clear_drives` | `crates/thrum-tools/src/tools_directive.rs` |

## The stimulus stores the resolved drive

`creature.direct` turns the text into a `Drive` once, resolves its targets against the world,
and schedules a `StimulusKind::Direct` carrying that `Drive`. The stimulus never carries the
words. A recording therefore holds the exact drive that was applied, and a replay reproduces it
without the lexicon or an external translator being run again. `Direct` with `drive: null`
clears every drive.

## The Drive format

```json
{
  "id": "sprint",
  "goal": { "type": "travel" },
  "speed": { "ramp": { "from": 0.3, "to": 1.0, "seconds": 4.0 } },
  "manner": { "urgency": 0.9 },
  "until": "forever",
  "priority": 0.5
}
```

* `id`: unique within a creature. A drive with an existing id replaces that drive.
* `goal` (internally tagged by `type`):
  * `travel`: `to` (a point), `heading` (radians, 0 faces +Z) or `toward` (an object or creature id).
    With none of them, the creature keeps going in the direction it faces.
  * `explore`: `radius` (m). Wanders and sniffs around the spot where the drive started.
  * `approach`, `avoid`, `play`: `target` (an object or creature id; `here` is the world origin).
  * `stay`, `rest`: no parameters.
* `speed` (externally tagged): `{"fixed": 0.5}`, `{"ramp": {"from", "to", "seconds"}}` (linear,
  then holds `to`), or `"max"` (1.0). Values are fractions of top speed. The motor decides
  what a fraction means in metres per second.
* `manner`: optional map with keys `urgency`, `energy`, `stealth`, `caution`, `playfulness`,
  each in [0, 1]. Absent keys take the motor's defaults (urgency 0.5, energy 0.5, stealth 0).
  `urgency`, `energy` and `stealth` go into `MotorIntent` unchanged. `playfulness` sets a floor
  on the tail wag (0.6 × playfulness), and `caution` a floor on the crouch (0.4 × caution).
* `until` (externally tagged): `"forever"`, `{"seconds": 5.0}`, `"arrived"` (the goal's point is
  reached), `{"tired": 0.8}` (fatigue reaches the level).
* `priority` in [0, 1], default 0.5. How strongly the drive competes, and how strong a reflex
  must be to pause it.

Unknown fields are rejected. `Drive::validate` checks ranges, non-empty ids and targets, and
known manner keys.

## Lexicon

The lexicon is the deterministic translator. It reads the text in lower case, matches phrases
(the longest phrase at a position wins), and collects target names from the words after a
target-taking verb, up to a word that ends the target (`and`, `then`, `until`, `for`, `gently`,
`flat out` and similar). Leading articles (`the`, `a`) are dropped.

| Phrase | Goal | Speed | Other |
|---|---|---|---|
| `come here` | approach `here` | 0.45 | |
| `go to X`, `go towards X`, `head to X`, `move to X` | travel `toward` X | 0.5 | |
| `walk to X`, `walk towards X` | travel `toward` X | 0.35 | |
| `trot to X` | travel `toward` X | 0.55 | |
| `run to X` | travel `toward` X | 0.75 | |
| `race to X`, `dash to X`, `sprint to X`, `gallop to X` | travel `toward` X | 0.9 | |
| `sneak up on X`, `creep up on X`, `stalk X` | approach X | 0.2 | stealth 0.9 |
| `approach X` | approach X | 0.45 | |
| `sneak`, `creep` | travel ahead | 0.2 | stealth 0.9 |
| `wander`, `explore`, `roam` | explore, radius 4.0 m | 0.35 | |
| `sniff around`, `look around` | explore, radius 1.5 / 2.0 m | 0.35 | |
| `stop`, `stay`, `sit`, `freeze` | stay | 0 | |
| `calm down`, `relax`, `rest` | rest | 0 | |
| `pick up speed`, `speed up`, `accelerate` | travel ahead | ramp 0.3 → 0.8 over 4 s | |
| `slow down` | travel ahead | ramp 0.7 → 0.2 over 3 s | |
| `sprint`, `dash`, `race`, `gallop`, `bolt` | (none) | 0.9 | |
| `run`, `jog`, `trot`, `walk` | (none) | 0.75 / 0.6 / 0.55 / 0.35 | |
| `full sprint`, `full speed`, `flat out` | (none) | max (1.0), or ramp to 1.0 | |
| `play with X`, `play X`, `fetch X` | play with X | 0.6 | playfulness 0.8 |
| `chase X` | play with X | 0.9 | playfulness 0.8 |
| `run away from X`, `back away from X`, `keep away from X`, `avoid X` | avoid X | 0.8 | |
| `slowly`, `gently` | (modifier) | halves the pace | |
| `quickly`, `fast` | (modifier) | at least 0.8 | |
| `quietly`, `sneakily` | (manner) | | stealth 0.8 |
| `happily`, `playfully` | (manner) | | playfulness 0.8 |
| `urgently` | (manner) | | urgency 0.9 |
| `carefully`, `cautiously` | (manner) | | caution 0.8 |
| `lazily` | (manner) | | energy 0.2 |
| `for N seconds` | | | until seconds N |
| `until tired` | | | until tired at fatigue 0.8 |
| `until arrived`, `until you get there`, `until there` | | | until arrived |
| `jump`, `jumps`, `leap`, `hop`, `bound` | (action) | | a one-shot jump on top of the drives in force |

Rules that come with the table:

* Without a goal word, the goal is travel straight ahead. Speed words alone are enough.
* One goal per text. A second goal is reported in `ignored`. Several explore phrases widen one exploration.
* A goal verb without its target is an error: `go to` needs a name.
* A text with nothing understood is an error. Words the lexicon does not know are returned in
  `ignored`, and the rest of the text still applies.
* `understood` lists the phrases that took effect. `ignored` lists the content words that did not.
* Actions (`jump`) are one-shot and do not set a drive. A text that only asks for an action
  leaves the drives in force: `jump` in the middle of `pick up speed until you're in a full
  sprint` jumps and keeps sprinting. A text with a goal or pace and an action (`sprint and
  jump`) installs the drive and asks for the action. Actions are delivered as an `act`
  stimulus, so recordings replay them.

Examples:

| Text | Drive |
|---|---|
| `pick up speed until you're in a full sprint` | travel ahead, ramp 0.05 → 1.0 over 4 s, then hold at 1.0 |
| `jump` | no drive change; the creature jumps (a leap if running, a hop if standing) |
| `sneak up on the ball` | approach `ball` at 0.2, stealth 0.9 |
| `wander and sniff around` | explore, radius 4.0 m, 0.35 |
| `come here` | approach `here` (the world origin) |
| `calm down` | rest |
| `play with the ball` | play with `ball` at 0.6, playfulness 0.8 |
| `go to the box for 5 seconds` | travel towards `box` at 0.5, for 5 s |
| `run away from the critter` | avoid `critter` at 0.8 |

## Targets

Targets are resolved against the world when the directive is applied. A target word is
matched, in order, against: `here`; an object or creature id; an object kind (`ball`, `box`,
`food`, `critter`, matching the first object of that kind). An unmatched target refuses the
directive and the error lists what is in the world. The result of `creature.direct` reports each
`named` word and the `resolved` id.

## External translator

Set `THRUM_DIRECTIVE_CMD` to a command and `creature.direct` runs it for every `text`:

* The text goes to the command's stdin.
* The command writes one drive JSON object to stdout (the format above).
* The drive is validated like any other. A non-zero exit, unreadable output or an invalid drive
  falls back to the lexicon, and the reason is reported in `source.external_error`.

The command is split on whitespace and run without a shell. Its output is stored in the
stimulus, so recordings replay exactly even if the translator later changes or disappears.
A `drive` object given to the tool bypasses translation altogether.

## Behaviour in the mind

Each tick the mind does the following, in this order.

1. **Reflex check.** The lead drive is the one with the highest priority (the earliest installed on
   a tie). It is preempted when fear reaches its priority, when a startle reaches its priority, or
   when the policy's last intent is a reflex that the drive does not serve (`retreat` and `flee`,
   or `backflip`). It resumes when fear falls below 70% of the priority and no reflex holds.
   Events: `drive.preempted` and `drive.resumed`, with the cause.
2. **Timers.** While not preempted, every drive's `active_time` grows by the tick length. Sprinting
   tires the creature: fatigue grows by 0.04 per second for each unit of speed above 0.6.
3. **End conditions**, checked even while preempted.
   * `seconds` ends when `active_time` reaches the limit (`drive.expired`, reason `time`).
   * `tired` ends when fatigue reaches the level (`drive.expired`, reason `tired`).
   * `arrived` ends within 0.35 m of a travel point, or 0.6 m of a target (`drive.done`, reason `arrived`).
   * A named target that no longer exists ends the drive (`drive.done`, reason `target_gone`).
4. **Bias.** Each policy intent gets a utility bonus of 0.9 × priority × the drive's weight for that
   kind (for example, an approach drive weights `approach` at 1.0 and `investigate` at 0.5). The
   existing switch rules still apply, so a bias takes effect when the active intent is committed or
   the lead is clear.
5. **Motor.** While a drive is in force and not preempted, it sets the motor intent's kind (`travel`,
   `wander`, `approach`, `retreat`, `idle` or `rest`), target, focus, pace (from the speed profile,
   slowed when tired unless urgency is high), standoff and manner. The intent id is `drive.<goal>`.

6. **Actions.** A requested jump sets the motor intent's `leap` until the body reports `leaping`
   (`feedback.leap_started`), and is dropped after 1.5 s if the body never begins it
   (`feedback.leap_dropped`). A frightened creature (fear 0.6 or more) does not jump.
   `feedback.leap_landed` follows the landing.

The motor does the jump. Running, it waits for the next pair of hind stances, sinks and drives
off as they end, so the push is made against the ground. The take-off speed comes from the
height, v = sqrt(2 g h), with h rising with speed and energy and falling with fatigue. The flight
is ballistic (2 v / g long, keeping the take-off velocity), the trunk's nose follows the path,
the fore legs fold and then reach, the hind legs trail and then swing under. The fore feet land
first and the hind feet just after; the legs take the landing over a depth matched to the impact
speed, a little speed is lost, and the gait carries on in step. From a standstill it is a hop
with a deeper crouch. Motor events: `leap:gather`, `leap:takeoff`, `leap:landing`, `leap:done`.

`drive.start` is emitted when a drive is installed, and `drive.done` with reason `cleared` when it is
cleared.

A steering command (`steer`) still overrides the motor target, after the drive. Use `steer` to take
manual control of a creature. Clear the drives first if the drive must not come back.

## Tools

* `creature.direct {creature?, text?, drive?, replace? = true}`: installs a drive, applied at the
  next tick. With `replace` (the default), existing drives are cleared first. Returns the drive, the
  translator used, what was understood and ignored, and the target resolutions.
* `creature.drives {creature?}`: drives in force, with `start_tick`, `active_seconds`, `progress`
  (fractions of an `until` limit and of a speed ramp), whether a reflex has paused them, and fatigue.
* `creature.clear_drives {creature?}`: clears every drive at the next tick.
* `sim.inject` accepts `{"type": "direct", "creature": ..., "drive": ...}` directly.

## Determinism

Drives are part of the mind's state. They are in `MindState::hash_into`, so they are in the state
hash, in `CreatureSnapshot` (the mind state), and in every recording checkpoint. A snapshot taken
mid-drive restores to the same state hash, and replay of a recording with `Direct` stimuli
reproduces its hashes. The lexicon and the external translator run only when the directive is
given, so neither is needed for a replay.

## Limits

* The lexicon has no coordinates, headings or turns. `heading` and `to` are reachable only through
  a `drive` object or an external translator.
* `here` is the world origin, the point an operator would stand at in the default scene.
  A different reference point needs a `drive` object with an explicit `to`.
* The external translator is run synchronously with no timeout. Point `THRUM_DIRECTIVE_CMD` only at
  a program you trust.
* Only the lead drive controls the body. Other drives add to the bias and wait for their turn.
* This document describes what the mind sends. What `urgency`, `energy` and `stealth` do to the body
  is decided by `thrum-motor`.
