# Species definitions and genetics

This document covers the species definition format (`SpeciesDefinition`), how a genome is sampled from it, how two genomes are mixed, and the validation rules. The code is in `crates/thrum-gen-core/src/species.rs`, `crates/thrum-gen-core/src/expr.rs`, `crates/thrum-gen-genetics/src/sample.rs` and `crates/thrum-gen-genetics/src/validate.rs`. The data is in `assets/gen/species/*.json`.

## The definition

A species definition is JSON with the schema string `ontogen.species/1` (`SPECIES_SCHEMA`). It declares developmental potential and the rules that turn potential plus history into a phenotype. It never stores vertex positions. The structs in `species.rs` carry `#[serde(deny_unknown_fields)]`, so a misspelt rule is an error and not a silently dropped field.

Top-level fields of `SpeciesDefinition`:

| Field | Purpose |
|---|---|
| `schema`, `id`, `revision`, `name`, `family`, `description` | Identity. `revision` must be bumped by any semantic change. `family` names the body-plan family, such as `quadruped`. |
| `traits` | Inherited traits, a map from trait id to `TraitDef`. |
| `correlations`, `trait_constraints` | Sampling-time links between traits. |
| `life_stages`, `growth` | Stages ordered by `from_tick`, and the growth curve. |
| `responses`, `features`, `topology_transitions` | How events move adaptation variables, which anatomical features can appear, and which structures injury may truncate or remove. These are read by `thrum-gen-development` and `thrum-gen-anatomy`. |
| `phenotype` | Ordered expressions that produce the phenotype parameters. Covered in `development.md`. |
| `body_plan` | The structures (`StructureDef`) in declaration order. A parent must be declared before its children. |
| `integrity` | Constraints over phenotype parameters that must stay at or above zero. |
| `material` | Surface treatment, palettes, patterns, region rules, markings. Covered in `materials.md`. |
| `animation` | Locomotion family and the list of supported capabilities. |
| `shape_language` | Shape axes and families that individuals inherit. |
| `personality` | Named expressions over the development state, clamped to `0..1`. |
| `archetypes` | Character sheets, one per shape family. Covered in `design.md`. |

Expressions use the language in `crates/thrum-gen-core/src/expr.rs`:

```text
expr    := term (('+' | '-') term)*
term    := unary (('*' | '/') unary)*
unary   := '-' unary | primary
primary := number | name | name '(' expr (',' expr)* ')' | '(' expr ')'
name    := [A-Za-z_][A-Za-z0-9_.]*
```

Functions are `min`, `max`, `clamp`, `sat`, `lerp`, `smoothstep`, `step`, `abs` and `sqrt`. All evaluation is `Fx` fixed-point arithmetic. The caller resolves variable names through a lookup closure. The conventional namespaces are listed in `development.md`.

### Traits

`TraitDef` has these fields:

| Field | Default | Meaning |
|---|---|---|
| `min`, `max` | required | The trait's range. Values are `Fx`. |
| `distribution` | `bell` | One of `uniform`, `bell`, `skew_low`, `skew_high`. |
| `category` | empty | A free label. The shipped species use `morphology`, `appearance`, `behavior` and `response`. |
| `heritability` | `1` | The share of a parent's value kept when inheriting, `0..1`. The rest is re-sampled. |
| `description` | empty | Documentation. |

Ranges are not forced into `0..1`. The response traits in the shipped quadruped definition run from `0.4` to `1.6`.

The shipped species files are:

| File | `id` | `revision` | `family` | Structures | Traits | Palettes | Archetypes | `shape_language` |
|---|---|---|---|---|---|---|---|---|
| `avian.json` | `avian.pippet` | 1 | avian | 11 | 22 | 4 | 1 | yes |
| `biped.json` | `biped.tarn` | 4 | biped | 15 | 22 | 4 | 4 | yes |
| `gastropod.json` | `gastropod.mollo` | 1 | gastropod | 7 | 22 | 4 | 1 | yes |
| `hexapod.json` | `hexapod.skrit` | 1 | hexapod | 11 | 20 | 6 | 0 | no |
| `hopper.json` | `hopper.emberoo` | 1 | hopper | 12 | 22 | 4 | 1 | yes |
| `quadruped.json` | `quadruped.lurra` | 4 | quadruped | 15 | 25 | 11 | 4 | yes |
| `serpent.json` | `serpent.sirra` | 1 | serpent | 8 | 18 | 6 | 0 | no |
| `theropod.json` | `theropod.raskel` | 1 | theropod | 11 | 22 | 4 | 1 | yes |

These counts were read from the files. The files are data, not code, so they can change without touching the crates.

The quadruped traits, from `assets/gen/species/quadruped.json`:

| Trait | Range | Distribution | Category | Heritability |
|---|---|---|---|---|
| `body_size` | 0 to 1 | bell | morphology | 0.8 |
| `body_length` | 0 to 1 | bell | morphology | 0.8 |
| `girth` | 0 to 1 | bell | morphology | 0.7 |
| `muscularity` | 0 to 1 | bell | morphology | 0.6 |
| `leg_length` | 0 to 1 | uniform | morphology | 0.85 |
| `foot_size` | 0 to 1 | bell | morphology | 0.8 |
| `neck_length` | 0 to 1 | bell | morphology | 0.8 |
| `head_size` | 0 to 1 | bell | morphology | 0.8 |
| `muzzle_length` | 0 to 1 | uniform | morphology | 0.85 |
| `eye_size` | 0 to 1 | bell | morphology | 0.8 |
| `ear_size` | 0 to 1 | uniform | morphology | 0.9 |
| `ear_droop` | 0 to 1 | skew_low | morphology | 0.9 |
| `tail_length` | 0 to 1 | uniform | morphology | 0.85 |
| `tail_bush` | 0 to 1 | bell | morphology | 0.8 |
| `horn_potential` | 0 to 1 | uniform | morphology | 0.9 |
| `horn_curve` | 0 to 1 | bell | morphology | 0.9 |
| `mane_potential` | 0 to 1 | skew_low | morphology | 0.8 |
| `coat_thickness` | 0 to 1 | bell | appearance | 0.7 |
| `marking_intensity` | 0 to 1 | uniform | appearance | 0.6 |
| `boldness` | 0 to 1 | bell | behavior | 0.5 |
| `energy` | 0 to 1 | bell | behavior | 0.5 |
| `curiosity` | 0 to 1 | bell | behavior | 0.5 |
| `cold_response` | 0.4 to 1.6 | bell | response | 0.8 |
| `aquatic_response` | 0.4 to 1.6 | bell | response | 0.8 |
| `athletic_response` | 0.4 to 1.6 | bell | response | 0.8 |

### Life stages, growth, responses and features

`LifeStage` holds `id`, `from_tick` and `sensitivity`. The first stage must start at tick 0. The quadruped stages are `infant` (0), `juvenile` (150), `adolescent` (400), `adult` (800) and `elder` (2400).

`GrowthDef` holds `maturity_tick`, `elder_tick`, `elder_span`, `curve` (`linear`, `smooth` or `ease_out`), `nutrition_weight` and `nutrition_recovery`. The quadruped uses `ease_out`, a maturity tick of 1000, and an elder tick of 2400.

`ResponseRule` maps an event to an adaptation variable. The `event` must be `environment` or `activity`, the only two event kinds that add exposure. `FeatureDef` names a feature that can activate, optionally after a `min_stage`, when a `condition` is above zero, or only through a `rare_activation` event (`rare: true`). A feature with `milestone: true` appears in developmental timelines. The quadruped features are `weaning`, `puberty`, `maturity`, `senescence`, `horns`, `dorsal_fin` and `crest`. Their runtime behaviour is in `development.md`.

## Sampling a genome

`generate_genome(species, seed)` in `crates/thrum-gen-genetics/src/sample.rs` does this, in order:

1. Runs `validate_species`. Any error becomes `species.invalid`.
2. For each trait, in key order, draws one normalised position in `[0, 1]` from the stream `genetics` with that trait id. The shape of the draw follows `distribution`:
   * `uniform`: one unit draw.
   * `bell`: the mean of four unit draws (`RngStream::bell`).
   * `skew_low`: `u * u`.
   * `skew_high`: `1 - (1 - u)^2`.
3. Applies `correlations` in declaration order. A correlation with `strength >= 0` pulls `to` toward the normalised position of `from`. A negative strength pulls it toward the mirror, `1 - from`. The pull is `lerp(to, target, |strength|)`.
4. Scales each position into its trait's `[min, max]`.
5. Applies `trait_constraints` in declaration order. Each bound is an expression over `trait.*`. If both bounds exist and the lower is above the upper, the lower wins. Otherwise the value is clamped into the bounds. The result is then clamped into the trait's own range. Later constraints see earlier results.
6. If the species has a `shape_language`, draws a primary and a secondary family, a blend in `0..0.5`, and a jitter per axis. Each axis becomes the trait `shape.<axis>`, with the value `lerp(primary, secondary, blend) + jitter * (u - 0.5) * 2`, clamped to `0..1`. A missing axis value in a family counts as `0.5`. The result is stored in `Genome.shape_families` as `[primary, secondary]`.

The output is a `Genome` with `traits: BTreeMap<String, Fx>` and `shape_families`.

Every draw comes from its own `StreamDomain`, so adding or removing one trait does not change any other trait's value. The stream keys are described in `determinism.md`.

## Inheritance

`inherit(species, a, b, seed)` builds a child genome from two parents. Both parents are checked with `validate_genome` first.

For each trait, in key order:

* A mixing value is `lerp(a, b, u)` with `u` from the stream `genetics.inherit`.
* A fresh value is the sample the child would get with no parents.
* The child's value is `lerp(fresh, mixed, heritability)`. A heritability of `1` keeps the parental mix and `0` gives the fresh sample.

Constraints run last. Correlations are not applied during inheritance.

When the species has a shape language, the child's two families are chosen from the parents' families with the streams `inherit.primary` and `inherit.secondary`, and the blend and jitter use `inherit.blend` and `inherit.jitter`.

## Validation

`crates/thrum-gen-genetics/src/validate.rs` exports three functions:

* `validate_species(&SpeciesDefinition) -> Vec<Diagnostic>` checks the definition. The error codes it can emit include `species.no_traits`, `species.trait_range`, `species.correlation_trait`, `species.correlation_strength`, `species.heritability`, `species.constraint_trait`, `species.life_stages`, `species.growth`, `species.phenotype_id`, `species.phenotype_range`, `species.expression`, `species.unknown_variable`, `species.response_event`, `species.feature_stage`, `species.marking_program`, `species.palette`, `species.shape_family`, `species.topology_structure`, `species.structure_parent` and `species.personality`.
* `validate_genome(&SpeciesDefinition, &Genome)` checks a genome. Codes: `genome.missing_trait`, `genome.out_of_range`, `genome.unknown_trait`, `genome.shape_family`.
* `validate_art(&ArtDirection)` checks an art-direction document. Codes: `art.schema`, `art.id`, `art.key`, `art.value`.

Expressions are checked against a scope. The namespaces that are always allowed are `adapt.`, `temp.`, `cond.`, `feature.`, `stage.`, `injury.`, `social.` and `skill.`, plus the scalars `growth`, `age`, `elder`, `nutrition` and `stage_t`. Phenotype parameters are readable as `p.<id>` where the expression is allowed to read them. Trait constraints and response sensitivities may read only `trait.*`. A feature `condition` may not read `p.*`. Any other name is `species.unknown_variable`. The namespaces are listed in `development.md`.

Marking programs are checked twice, and the two lists disagree. `validate_species` accepts ten program names: `dorsal_stripe`, `saddle`, `mask`, `blaze`, `socks`, `tail_rings`, `rosettes`, `brindle`, `points` and `belly`. It reports any other name as `species.marking_program`. `resolve_material` in `thrum-gen-material` accepts sixteen, which adds `cap`, `bib`, `tail_tip`, `ear_tips`, `flank_spots` and `gloves`. Because `generate_genome` runs `validate_species` first, a species that names one of those six programs is refused before materials are resolved. Until the two lists agree, those six programs cannot be used from species data.

## Shipped data and what it exercises

The quadruped file is the most complete example. It carries 25 traits, four correlations, four trait constraints, five life stages, twelve response rules, seven features, a 15-structure body plan, 11 palettes, four archetypes and a `shape_language` with four families (`soft`, `keen`, `sturdy`, `lithe`) over five axes (`round`, `taper`, `angular`, `heft`, `flow`). Its `topology_transitions` allow horns to emerge, the dorsal fin to emerge, the crest to emerge, and the horn, tail and ear to be truncated, and the horn to be lost.

Six shipped species declare a `shape_language`: `avian`, `biped`, `gastropod`, `hopper`, `quadruped` and `theropod`. `hexapod` and `serpent` do not.

## Source files

* `crates/thrum-gen-core/src/species.rs`: the types.
* `crates/thrum-gen-core/src/expr.rs`: the expression language.
* `crates/thrum-gen-genetics/src/sample.rs`: `generate_genome`, `inherit`.
* `crates/thrum-gen-genetics/src/validate.rs`: `validate_species`, `validate_genome`, `validate_art`.
* `assets/gen/species/*.json`: the species data.
* `assets/gen/schemas/species.schema.json`: the JSON Schema, `https://ontogen.dev/schemas/species/1`.
