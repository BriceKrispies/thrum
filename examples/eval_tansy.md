# Thrum evaluation report

Scores are automated proxies for measurable defects. They do not show that motion looks alive; see the human review section at the end.

## Summary

| Scenario | Creature | Result | Overall score | Regressions |
|---|---|---|---|---|
| idle_empty | tansy | pass | 77 | no baseline |
| stimulus_side | tansy | pass | 85 | no baseline |
| object_approach | tansy | pass | 83 | no baseline |
| creature_enters_view | tansy | pass | 78 | no baseline |
| cautious_approach | tansy | pass | 82 | no baseline |
| uneven_terrain_walk | tansy | pass | 85 | no baseline |
| walk_to_attention | tansy | pass | 60 | no baseline |
| curiosity_to_avoidance | tansy | pass | 78 | no baseline |
| repeated_stimuli | tansy | pass | 82 | no baseline |
| personality_contrast | tansy | pass | 72 | no baseline |

## idle_empty

Creature `tansy`, 1200 ticks, final state hash `5ce3ad09ff74e598`, deterministic: yes.

### Expectations

- [pass] Never { actor: "", intents: ["flee", "retreat"] }: 0.00 s in [flee, retreat], needed none
- [pass] MetricAtMost { metric: "idle_com_speed_rms", max: 0.05 }: idle_com_speed_rms = 0.00499, needed at most 0.05000
- [pass] MetricAtMost { metric: "idle_repetition", max: 0.9 }: idle_repetition = 0.00000, needed at most 0.90000
- [pass] MetricAtMost { metric: "foot_slide_max", max: 0.005 }: foot_slide_max = 0.00254, needed at most 0.00500

### Intent timeline

- `tansy`: 0.0 s idle -> 7.4 s wander

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 77: locomotion 100, contact 79, continuity 75, consistency 80, idle liveliness 50.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00254 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.003 | fraction |
| limit_excess_max | 0.4820 | rad |
| joint_speed_p99 | 22.18 | rad/s |
| joint_accel_p99 | 1112.4 | rad/s^2 |
| joint_accel_max | 2454.4 | rad/s^2 |
| discontinuities | 0 | ticks |
| balance_margin_min | 0.0848 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 18.2 | m/s^3 |
| wasted_motion | 5.71 | ratio |
| idle_com_speed_rms | 0.0050 | m/s |
| idle_repetition | 0.00 | 0..1 |
| steps | 50 | count |
| blinks_per_minute | 21.0 | per minute |
| gaze_error_mean | not measured | rad |

### Changes against baseline

No baseline compared.

## stimulus_side

Creature `tansy`, 600 ticks, final state hash `cec1de770ce35198`, deterministic: yes.

### Expectations

- [pass] TimeIn { actor: "", intents: ["observe", "approach", "investigate"], min_seconds: 1.0 }: 8.00 s in [observe, approach, investigate], needed at least 1.00 s

### Intent timeline

- `tansy`: 0.0 s idle -> 2.0 s observe -> 4.8 s approach -> 7.8 s investigate

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 85: locomotion 100, contact 98, continuity 76, consistency 100, idle liveliness 50.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00067 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.001 | fraction |
| limit_excess_max | 0.5684 | rad |
| joint_speed_p99 | 23.25 | rad/s |
| joint_accel_p99 | 1000.0 | rad/s^2 |
| joint_accel_max | 1708.9 | rad/s^2 |
| discontinuities | 0 | ticks |
| balance_margin_min | 0.0857 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 12.2 | m/s^3 |
| wasted_motion | 0.20 | ratio |
| idle_com_speed_rms | 0.0672 | m/s |
| idle_repetition | 0.00 | 0..1 |
| steps | 27 | count |
| blinks_per_minute | 30.0 | per minute |
| gaze_error_mean | 0.416 | rad |

### Changes against baseline

No baseline compared.

## object_approach

Creature `tansy`, 840 ticks, final state hash `d891967a91928eb0`, deterministic: yes.

### Expectations

- [pass] TimeIn { actor: "", intents: ["observe", "approach", "investigate", "retreat", "flee"], min_seconds: 1.0 }: 12.00 s in [observe, approach, investigate, retreat, flee], needed at least 1.00 s

### Intent timeline

- `tansy`: 0.0 s idle -> 2.0 s observe -> 6.7 s retreat -> 7.6 s observe

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 83: locomotion 100, contact 100, continuity 80, consistency 100, idle liveliness 37.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00004 | m per tick |
| penetration_max | 0.00002 | m |
| unreached_fraction | 0.000 | fraction |
| limit_excess_max | 1.0551 | rad |
| joint_speed_p99 | 26.55 | rad/s |
| joint_accel_p99 | 781.0 | rad/s^2 |
| joint_accel_max | 1597.3 | rad/s^2 |
| discontinuities | 0 | ticks |
| balance_margin_min | 0.0615 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 16.3 | m/s^3 |
| wasted_motion | 0.55 | ratio |
| idle_com_speed_rms | 0.0293 | m/s |
| idle_repetition | 0.91 | 0..1 |
| steps | 7 | count |
| blinks_per_minute | 25.7 | per minute |
| gaze_error_mean | 0.300 | rad |

### Changes against baseline

No baseline compared.

## creature_enters_view

Creature `tansy`, 1200 ticks, final state hash `305f1547d4a3b655`, deterministic: yes.

### Expectations

- [pass] TimeIn { actor: "", intents: ["observe", "approach", "investigate"], min_seconds: 1.0 }: 13.07 s in [observe, approach, investigate], needed at least 1.00 s

### Intent timeline

- `tansy`: 0.0 s idle -> 6.9 s observe -> 10.1 s approach -> 16.6 s investigate

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 78: locomotion 100, contact 98, continuity 42, consistency 100, idle liveliness 50.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00067 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.002 | fraction |
| limit_excess_max | 1.6535 | rad |
| joint_speed_p99 | 30.73 | rad/s |
| joint_accel_p99 | 1222.3 | rad/s^2 |
| joint_accel_max | 3510.1 | rad/s^2 |
| discontinuities | 5 | ticks |
| balance_margin_min | 0.0932 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 12.2 | m/s^3 |
| wasted_motion | 0.39 | ratio |
| idle_com_speed_rms | 0.0437 | m/s |
| idle_repetition | 0.00 | 0..1 |
| steps | 55 | count |
| blinks_per_minute | 33.0 | per minute |
| gaze_error_mean | 0.444 | rad |

### Changes against baseline

No baseline compared.

## cautious_approach

Creature `tansy`, 1440 ticks, final state hash `cf7a5fe6bd72ffdd`, deterministic: yes.

### Expectations

- [pass] TimeIn { actor: "", intents: ["approach"], min_seconds: 1.0 }: 4.33 s in [approach], needed at least 1.00 s
- [pass] EndsWithin { actor: "", point: [0.0, 0.0, 1.6], distance: 0.8 }: ended 0.52 m from the point, needed within 0.80 m

### Intent timeline

- `tansy`: 0.0 s idle -> 1.0 s observe -> 4.1 s approach -> 8.4 s observe

### Key metrics

`tansy` (revision `f8ef9bc0045d8454`), overall 82: locomotion 100, contact 100, continuity 79, consistency 100, idle liveliness 31.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00006 | m per tick |
| penetration_max | 0.00003 | m |
| unreached_fraction | 0.001 | fraction |
| limit_excess_max | 0.2222 | rad |
| joint_speed_p99 | 19.63 | rad/s |
| joint_accel_p99 | 888.6 | rad/s^2 |
| joint_accel_max | 2865.0 | rad/s^2 |
| discontinuities | 1 | ticks |
| balance_margin_min | 0.0801 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 18.2 | m/s^3 |
| wasted_motion | 0.16 | ratio |
| idle_com_speed_rms | 0.0198 | m/s |
| idle_repetition | 0.92 | 0..1 |
| steps | 24 | count |
| blinks_per_minute | 22.5 | per minute |
| gaze_error_mean | 0.367 | rad |

### Changes against baseline

No baseline compared.

## uneven_terrain_walk

Creature `tansy`, 1440 ticks, final state hash `f2a94655fd18903d`, deterministic: yes.

### Expectations

- [pass] MetricAtMost { metric: "penetration_max", max: 0.01 }: penetration_max = 0.00129, needed at most 0.01000
- [pass] MetricAtMost { metric: "foot_slide_max", max: 0.01 }: foot_slide_max = 0.00000, needed at most 0.01000

### Intent timeline

- `tansy`: 0.0 s idle -> 1.0 s observe -> 4.5 s approach -> 10.4 s investigate -> 18.3 s idle

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 85: locomotion 100, contact 97, continuity 79, consistency 100, idle liveliness 50.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00000 | m per tick |
| penetration_max | 0.00129 | m |
| unreached_fraction | 0.001 | fraction |
| limit_excess_max | 0.0000 | rad |
| joint_speed_p99 | 23.28 | rad/s |
| joint_accel_p99 | 977.8 | rad/s^2 |
| joint_accel_max | 1714.6 | rad/s^2 |
| discontinuities | 0 | ticks |
| balance_margin_min | 0.0803 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 18.2 | m/s^3 |
| wasted_motion | 0.13 | ratio |
| idle_com_speed_rms | 0.0141 | m/s |
| idle_repetition | 0.00 | 0..1 |
| steps | 51 | count |
| blinks_per_minute | 30.0 | per minute |
| gaze_error_mean | 0.622 | rad |

### Changes against baseline

No baseline compared.

## walk_to_attention

Creature `tansy`, 960 ticks, final state hash `7e4c364600e96605`, deterministic: yes.

### Expectations

- [pass] MetricAtMost { metric: "joint_accel_p99", max: 2500.0 }: joint_accel_p99 = 2395.44482, needed at most 2500.00000
- [pass] MetricAtMost { metric: "discontinuities", max: 12.0 }: discontinuities = 8.00000, needed at most 12.00000

### Intent timeline

- `tansy`: 0.0 s idle -> 1.0 s observe -> 4.5 s approach -> 5.0 s observe -> 8.0 s approach -> 11.6 s observe

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 60: locomotion 100, contact 33, continuity 17, consistency 100, idle liveliness 50.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00687 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.007 | fraction |
| limit_excess_max | 1.7223 | rad |
| joint_speed_p99 | 54.10 | rad/s |
| joint_accel_p99 | 2395.4 | rad/s^2 |
| joint_accel_max | 9012.3 | rad/s^2 |
| discontinuities | 8 | ticks |
| balance_margin_min | 0.0803 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 17.3 | m/s^3 |
| wasted_motion | 0.31 | ratio |
| idle_com_speed_rms | 0.0420 | m/s |
| idle_repetition | 0.00 | 0..1 |
| steps | 30 | count |
| blinks_per_minute | 33.8 | per minute |
| gaze_error_mean | 0.315 | rad |

### Changes against baseline

No baseline compared.

## curiosity_to_avoidance

Creature `tansy`, 960 ticks, final state hash `0e89dedecee20f6e`, deterministic: yes.

### Expectations

- [pass] TimeIn { actor: "", intents: ["observe", "approach", "investigate"], min_seconds: 1.0 }: 14.38 s in [observe, approach, investigate], needed at least 1.00 s
- [pass] TimeIn { actor: "", intents: ["retreat", "flee"], min_seconds: 0.5 }: 0.62 s in [retreat, flee], needed at least 0.50 s

### Intent timeline

- `tansy`: 0.0 s idle -> 1.0 s observe -> 3.9 s approach -> 7.6 s investigate -> 8.1 s retreat -> 8.7 s investigate -> 9.0 s approach -> 10.3 s investigate

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 78: locomotion 100, contact 88, continuity 74, consistency 80, idle liveliness 50.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00166 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.003 | fraction |
| limit_excess_max | 0.7121 | rad |
| joint_speed_p99 | 23.68 | rad/s |
| joint_accel_p99 | 1075.5 | rad/s^2 |
| joint_accel_max | 2422.9 | rad/s^2 |
| discontinuities | 0 | ticks |
| balance_margin_min | 0.0810 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 29.0 | m/s^3 |
| wasted_motion | 3.55 | ratio |
| idle_com_speed_rms | 0.0079 | m/s |
| idle_repetition | 0.00 | 0..1 |
| steps | 46 | count |
| blinks_per_minute | 33.8 | per minute |
| gaze_error_mean | 0.668 | rad |

### Changes against baseline

No baseline compared.

## repeated_stimuli

Creature `tansy`, 1440 ticks, final state hash `35e78361b5def230`, deterministic: yes.

### Expectations

None asserted; behaviour is reported only.

### Intent timeline

- `tansy`: 0.0 s idle -> 2.0 s observe -> 3.8 s idle -> 6.0 s observe -> 7.8 s idle -> 10.0 s observe -> 11.8 s idle -> 14.0 s observe -> 15.8 s idle -> 18.0 s observe -> 19.8 s idle

### Key metrics

`tansy` (revision `73cacf49671a65f9`), overall 82: locomotion 100, contact 100, continuity 100, consistency 100, idle liveliness 8.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00000 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.000 | fraction |
| limit_excess_max | 0.0000 | rad |
| joint_speed_p99 | 3.94 | rad/s |
| joint_accel_p99 | 68.6 | rad/s^2 |
| joint_accel_max | 473.3 | rad/s^2 |
| discontinuities | 0 | ticks |
| balance_margin_min | 0.1700 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 0.0 | m/s^3 |
| wasted_motion | 0.55 | ratio |
| idle_com_speed_rms | 0.0055 | m/s |
| idle_repetition | 0.96 | 0..1 |
| steps | 0 | count |
| blinks_per_minute | 42.5 | per minute |
| gaze_error_mean | 0.180 | rad |

### Changes against baseline

No baseline compared.

## personality_contrast

Creature `tansy`, 960 ticks, final state hash `7919fbc4fd9dd6bd`, deterministic: yes.

### Expectations

- [pass] Differs { a: ".bold", b: ".timid" }: intents differ on 88% of ticks (first at tick 120); max fear 0.29 vs 0.81; closest approach 0.08 m vs 0.54 m; travelled 1.32 m vs 0.96 m; end positions 40.03 m apart

### Intent timeline

- `tansy.bold`: 0.0 s idle -> 2.0 s approach -> 4.4 s investigate -> 6.6 s approach -> 7.1 s investigate
- `tansy.timid`: 0.0 s idle -> 2.0 s observe -> 6.1 s retreat -> 7.0 s flee -> 8.6 s observe

### Key metrics

`tansy.bold` (revision `5bfff83eba4c31e2`), overall 74: locomotion 100, contact 66, continuity 65, consistency 90, idle liveliness 50.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00373 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.006 | fraction |
| limit_excess_max | 0.9148 | rad |
| joint_speed_p99 | 25.93 | rad/s |
| joint_accel_p99 | 1099.4 | rad/s^2 |
| joint_accel_max | 2759.5 | rad/s^2 |
| discontinuities | 1 | ticks |
| balance_margin_min | 0.0746 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 18.2 | m/s^3 |
| wasted_motion | 1.78 | ratio |
| idle_com_speed_rms | 0.0090 | m/s |
| idle_repetition | 0.00 | 0..1 |
| steps | 36 | count |
| blinks_per_minute | 30.0 | per minute |
| gaze_error_mean | 1.158 | rad |

`tansy.timid` (revision `71a3355ff0907df6`), overall 69: locomotion 100, contact 77, continuity 47, consistency 100, idle liveliness 20.

| Metric | Value | Unit |
|---|---|---|
| foot_slide_max | 0.00273 | m per tick |
| penetration_max | 0.00000 | m |
| unreached_fraction | 0.004 | fraction |
| limit_excess_max | 1.0823 | rad |
| joint_speed_p99 | 40.33 | rad/s |
| joint_accel_p99 | 1497.4 | rad/s^2 |
| joint_accel_max | 2931.0 | rad/s^2 |
| discontinuities | 2 | ticks |
| balance_margin_min | 0.0563 | m |
| unbalanced_fraction | 0.000 | fraction |
| body_jerk_max | 18.2 | m/s^3 |
| wasted_motion | 0.28 | ratio |
| idle_com_speed_rms | 0.0459 | m/s |
| idle_repetition | 0.94 | 0..1 |
| steps | 27 | count |
| blinks_per_minute | 33.8 | per minute |
| gaze_error_mean | 0.337 | rad |

### Changes against baseline

No baseline compared.

## Human review

An automated score cannot judge the following. A person fills in each item per scenario after watching the rendered output.

### idle_empty

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### stimulus_side

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### object_approach

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### creature_enters_view

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### cautious_approach

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### uneven_terrain_walk

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### walk_to_attention

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### curiosity_to_avoidance

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### repeated_stimuli

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

### personality_contrast

- [ ] Appeal: does the creature look pleasant and alive to watch?
- [ ] Readability of intent: can a viewer tell what it wants and why it changed its mind?
- [ ] Naturalness of timing: do reactions, pauses and transitions start and end at believable moments?
- [ ] Idle behaviour: does stillness feel alive rather than frozen or looping?
- [ ] Personality: do differently configured creatures read as different characters?
- Reviewer notes:

