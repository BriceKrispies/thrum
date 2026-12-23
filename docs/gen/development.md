# Development: events, state and expression

A creature's history is an ordered log of events. `crates/thrum-gen-development` turns that log into a `DevelopmentState`, expresses the phenotype for a state, derives personality axes and milestones, and explains or compares states through the causal ledger. The state types are in `crates/thrum-gen-core/src/event.rs`. The rules are in `crates/thrum-gen-development/src/`. Everything is `Fx` fixed-point arithmetic.

```text
genome + species + events --replay / apply_event--> DevelopmentState --express_phenotype--> Phenotype
                                                         |                                     |
                                                         +--milestones--> [(feature, tick)]    |
                                                         +--express_personality(+ Phenotype)-+--> personality axes
```

## Event envelope

`EventEnvelope` (`EVENT_SCHEMA`, `ontogen.event/1`) is the common wrapper. The event body is a `kind` tagged union with `params`:

```json
{"schema":"ontogen.event/1","id":"ev-0003","creature_id":"","tick":120,"seq":0,
 "type":"activity","params":{"activity":"swimming","intensity":0.8,"duration":40},
 "source":{"origin":"cli"}}
```

| Field | Rule |
|---|---|
| `schema` | Must equal `ontogen.event/1`. |
| `id` | Non-empty (`event.id_empty`) and unique within the log. |
| `creature_id` | Optional. An empty string means the creature the event is applied to. |
| `tick` | Logical tick at which the event starts. |
| `seq` | Tie-breaker for events on the same tick. Defaults to 0. |
| `type` and `params` | One of the twelve event kinds below. |
| `source` | Provenance (`origin`, `note`). Not used in the rules. |

The log order is `(tick, seq, id)` (`EventEnvelope::order_key`).

## Event kinds

The kinds are the variants of `EventKind` in `event.rs`. The bounds are the ones enforced in `crates/thrum-gen-development/src/validate.rs`. A violated bound is `event.invalid_params`.

| `type` | Parameters and bounds | Effect |
|---|---|---|
| `time_advance` | `ticks` 1 to 100000 | Runs `ticks` ticks. |
| `growth` | `amount` -0.2 to 0.2 | `maturation` becomes `clamp01(maturation + amount)`, and `growth` is recomputed. |
| `nutrition` | `quality` 0 to 2 (1 is neutral), `duration` 1 to 10000 | Sets `nutrition` to `quality`, held for `duration` ticks. |
| `environment` | `factor` non-empty, `intensity` 0 to 1, `duration` 1 to 10000 | Adds exposure to every response rule whose `event` is `environment` and whose `key` is `factor`. |
| `activity` | `activity` non-empty, `intensity` 0 to 1, `duration` 1 to 10000 | Adds exposure to every response rule whose `event` is `activity` and whose `key` is `activity`. |
| `injury` | `target` node id, `injury` one of `scar`, `truncate`, `loss`, `fracture`, `severity` in (0, 1], optional `at` | Creates an injury. See "Injuries and anchors". |
| `recovery` | `injury_id`, `amount` in (0, 1] | Heals an earlier injury. An unknown id is `event.unknown_injury`. |
| `conditioning` | `behavior` non-empty, `strength` -1 to 1 | Moves `cond.<behavior>`. |
| `cosmetic` | `target` node id, `cosmetic` kind, `color` as `#rrggbb`, `size` in (0, 0.5], optional `at` | Adds a `FeatureAnchor`. |
| `rare_activation` | `feature` | Activates a feature declared `rare`. |
| `social` | `kind` non-empty, `valence` -1 to 1, `intensity` 0 to 1 | Moves `social.<kind>`. |
| `learning` | `skill` non-empty, `amount` 0 to 1 | Raises `skill.<skill>`. |

`at` is an `AnchorCoord` with `t`, `angle` and `depth`, each within 0 to 1. When it is omitted, the default is `t = 0.5`, `angle = 0.25` and `depth = 1` (`AnchorCoord::default`, as used by the code).

The `target` of an injury or cosmetic event must be an exact anatomy node id. A paired structure takes `<id>.left` or `<id>.right`. An unpaired structure takes its own id. Anything else is `event.unknown_target`. Node ids are listed in `anatomy.md`.

A `truncate` injury requires a `topology_transitions` entry of kind `truncate` for the structure, and a `loss` injury requires one of kind `loss`. Otherwise the event is `event.transition_not_allowed`. A `rare_activation` fails with `event.unknown_feature`, `event.feature_not_rare` or `event.feature_requirements_unmet`. The last of these names the unmet `min_stage` or `condition` in its hint.

## Ordering and idempotency

`apply_event(species, genome, state, event)` in `apply.rs` works like this:

* If the event id is already in `state.applied`, it returns `ApplyOutcome::AlreadyApplied` and the state is untouched. Already-applied ids are not validated again.
* Otherwise `validate_event` runs. An event whose ordering key is not greater than `state.last_order` fails with `event.out_of_order`, and its hint asks for the event to be inserted into the log and the log replayed.
* An event more than `MAX_TICK_AHEAD` (100000) ticks beyond the current tick fails with `event.invalid_params`. This bound stops any input from making the tick loop run without limit.
* The event is applied to a copy of the state. The copy replaces the caller's state only on success, so a failure, including an expression error inside the tick loop, leaves the caller's state unchanged.
* Outcomes are `Applied`, `AppliedNoEffect` (no response rule matched an environment or activity event, or a rare feature was already active) and `AlreadyApplied`.

`insert_event(log, event)` in `log.rs` keeps the log sorted by `(tick, seq, id)` and returns `Appended`, `Inserted { index }` or `Duplicate`. A different event with the same id is `event.id_conflict`.

## The four kinds of state

| Kind | Fields | Behaviour |
|---|---|---|
| Inherited | `Genome.traits` | Never changes. See `species-and-genetics.md`. |
| Temporary | `exposure`, `nutrition`, `nutrition_hold` | Decays. |
| Persistent adaptation | `adaptations`, `conditioning`, `social`, `skills`, `maturation`, `growth`, `elder`, `nourishment` | Integrated by ticks and by events. |
| Permanent | `injuries`, `anchors`, `features`, `removed`, `truncated` | Only grows, or is marked. |

The full `DevelopmentState` also holds `tick`, `stage`, `applied` (the idempotency list), `last_order`, and `ledger`. `initial_state` gives tick 0 in the first life stage with `maturation`, `growth` and `elder` at 0, `nutrition` at 1, and every other collection empty.

## Tick integration

`step` in `crates/thrum-gen-development/src/step.rs` advances the state by one tick. `cause` is the id of the event the tick is attributed to. In order:

1. `tick` increases by 1. `stage` becomes the last life stage whose `from_tick` is at or before the tick.
2. Nutrition. While `nutrition_hold` is above 0 it counts down. Otherwise `nutrition` moves toward 1 by `growth.nutrition_recovery` and does not overshoot. Then `nourishment += (clamp(nutrition - 1, -1, 1) - nourishment) * 0.004`.
3. Maturation. The rate is `65536 / maturity_tick` in raw units (at least 1), multiplied by `max(0.25, 1 + nutrition_weight * (nutrition - 1))`. `maturation` rises by that rate and is capped at 1. `growth` is the growth curve of `maturation`: `linear` gives `m`, `smooth` gives `smoothstep(0, 1, m)`, and `ease_out` gives `1 - (1 - m)^2`. The change in `growth` is recorded against `cause`.
4. `elder = clamp01((tick - elder_tick) / elder_span)`, which is 0 up to `elder_tick`.
5. Response rules, in declaration order. For each rule, `e` is `exposure[rule.id]` and `a` is `adaptations[rule.target]`, both 0 when absent. `drive = clamp(e - threshold, 0, 1)`.
   * When `drive > 0`, `delta = rate * drive * sens * stage_sensitivity * (saturation - a) / saturation`, clamped to `[0, inertia]`. Here `sens` is the rule's `sensitivity` expression over `trait.*`, or 1 when none is set. The new value is `min(saturation, a + delta)`. The change is recorded as `adapt.<target>` against the event that last added exposure (`exposure_source`), or against `cause` if there is none.
   * Otherwise, when `regression > 0` and `a > 0`, `a` drops by `regression` but not below 0.
   * Then exposure decays: `e -= e * decay`. A result below `1/1024` (raw 64) removes the entry and its source.
6. Automatic features. Every feature that is not `rare` and is not yet active activates when its `min_stage` (if any) is reached and its `condition` (if any) is above 0. Activation records `{ tick, event_id: cause }` and a ledger entry `feature.<id>` of 1. Features never deactivate.

Exposure is added by events, not by time. `environment` and `activity` events set `exposure[rule.id] = min(200, exposure + intensity * duration)` and record the event id as the source of that exposure. Nothing adapts until a tick runs, and nothing adapts while exposure is at or below the rule's `threshold`.

Other effects, in `apply.rs`:

* `conditioning` sets `c = clamp(c + strength * 0.25 * stage_sensitivity, -1, 1)`.
* `social` sets `s = clamp(s + valence * intensity * 0.3 * stage_sensitivity, -1, 1)`.
* `learning` sets `k = clamp01(k + amount * 0.25 * stage_sensitivity)`.
* `growth` adds `amount` to `maturation` and recomputes `growth`.
* `nutrition` sets `nutrition` to `quality` and `nutrition_hold` to `duration`.
* `cosmetic` appends a `FeatureAnchor` of the given kind and colour.

A response rule may name only the events `environment` and `activity`. Any other event name is `species.response_event`.

## Injuries and anchors

`injury` creates an `Injury { id, target, injury, severity, healed, tick }`, where `id` is the event id. The four kinds have these effects, in `apply_injury`:

| Kind | Effect |
|---|---|
| `scar` | Adds a `FeatureAnchor` of kind `scar` at the given coordinate, sized `0.02 + 0.06 * severity`. |
| `fracture` | Records the ledger entry `injury.<target>` with the severity. The expression `injury.<node>` reads the sum of effective fracture weights. |
| `truncate` | Sets `truncated[target]` to `max(0.1, min(old, 1 - 0.9 * severity))`. Anchors beyond the new tip are migrated to the tip, and the rest are rescaled. Adds a `truncation` anchor at the tip. |
| `loss` | Adds the node to `removed`, and marks its anchors `orphaned`. |

`recovery` raises `healed` by `amount`, capped at 1. A scar's strength becomes `severity * (1 - 0.6 * healed)`. A fracture's effective weight is `severity * (1 - 0.7 * healed)`.

`FeatureAnchor` has `id`, `kind`, `node`, `coord`, `size`, `strength`, `color`, `created_tick` and `status`. `coord` is an `AnchorCoord`. `status` is `AnchorStatus`. The anchor types and their migration rules are described in `contracts.md`. The anchor resolution is in `crates/thrum-gen-anatomy/src/anchors.rs`.

## Ledger

`DevelopmentState.ledger` is a list of `Contribution { event_id, variable, delta, tick }`. `record` in `util.rs` adds `delta` to the entry for the pair `(event_id, variable)`, creating it when it is new, and ignores zero deltas. The variables used are `maturation`, `growth`, `nutrition`, `adapt.<target>`, `cond.<behaviour>`, `social.<kind>`, `skill.<skill>`, `feature.<id>` and `injury.<node>`. `explain` reads the ledger to say which events moved a value.

## Expression namespaces

`expression_env(genome, state, species, phenotype)` in `env.rs` resolves names for every species expression:

| Name | Value |
|---|---|
| `trait.<id>`, `shape.<axis>` | Genome trait. `shape.<axis>` is the same as `trait.shape.<axis>`. |
| `p.<id>` | An already expressed phenotype parameter. |
| `adapt.<target>` | Persistent adaptation. `adapt.nourishment` reads `nourishment`. |
| `temp.<rule id>` | Temporary exposure. |
| `cond.<behaviour>` | Conditioning. |
| `social.<kind>`, `skill.<name>` | Social balance and learned skill. |
| `feature.<id>`, `stage.<id>` | 1 when the feature is active or the stage is current, otherwise 0. |
| `injury.<node>` | The summed effective fracture weight on a node, capped at 1. |
| `growth`, `elder`, `nutrition` | Scalars from the state. |
| `age` | `tick / maturity_tick`. |
| `stage_t` | Progress through the current life stage, `0..1`. |

Names outside these namespaces are unresolved. In particular `art.*` is not resolved here. The compiler wraps this environment to supply art-direction values.

## Phenotype and personality

`express_phenotype(species, genome, state)` evaluates `species.phenotype` in declaration order. Each value is clamped to its declared `[min, max]` and is then readable by later parameters as `p.<id>`.

`express_personality(species, genome, state, phenotype)` evaluates each `species.personality` expression over the same environment and clamps the results to `0..1`. The quadruped declares the axes `boldness`, `sociability`, `energy`, `curiosity`, `calm` and `affection`.

`milestones(species, state)` returns the active features whose definition has `milestone: true`, as `(feature id, activation tick)`. They are ordered by tick, then by ledger position, then by declaration order.

## Replay, insertion and truncation

`replay(species, genome, events, until_tick)` in `log.rs` rebuilds a state from a log:

* Duplicate events with the same id are ignored when identical. A different event with the same id is `event.id_conflict`.
* Events are sorted by `(tick, seq, id)`.
* A `time_advance` is lazy. It sets a pending target that runs before the next later event or at the end of the log, so an event can start inside an earlier advance.
* `until_tick` drops later events and caps every advance at that tick.

For an append-only log, `replay` gives the same state as applying each event with `apply_event`.

`truncate_log(events, until_tick)` returns the part of a log up to a tick, shortening a `time_advance` that would pass it.

`explain(species, genome, state, param)` in `explain.rs` returns an `Explanation` for one phenotype parameter. It lists the expression, the variables it reads with their values, the ledger contributions, the events involved and the milestones. `diff_states(species, genome, a, b)` returns a `StateDiff` with the changed phenotype values, adaptations, conditioning, social balance and skills, the features and milestones present in only one state, and the stage and tick of each.

## Validation

`validate_event(species, state, event)` in `validate.rs` checks an event against the species and the state it would be applied to. It checks the envelope (`event.schema`, `event.id_empty`), ordering (`event.out_of_order`), the bounds in the table above, the node target, the topology transitions, and the feature requirements at the event's tick. A `condition` depends on the genome, so it is checked at application time.

## Source files

* `crates/thrum-gen-core/src/event.rs`: `EventEnvelope`, `EventKind`, `InjuryKind`, `AnchorCoord`, `FeatureAnchor`, `Injury`, `DevelopmentState`, `Contribution`.
* `crates/thrum-gen-development/src/apply.rs`: `apply_event`, `initial_state`, `ApplyOutcome`.
* `crates/thrum-gen-development/src/step.rs`: `step`, `unmet_requirement`, `activate_feature`.
* `crates/thrum-gen-development/src/util.rs`: `record`, `growth_curve`, `stage_at`, `fracture_effective`.
* `crates/thrum-gen-development/src/env.rs`: `expression_env`, `express_phenotype`, `express_personality`, `milestones`.
* `crates/thrum-gen-development/src/log.rs`: `replay`, `insert_event`, `truncate_log`.
* `crates/thrum-gen-development/src/explain.rs`: `explain`, `diff_states`.
* `crates/thrum-gen-development/src/validate.rs`: `validate_event`.
* `crates/thrum-gen-development/tests/development.rs`: the behaviour tests.
