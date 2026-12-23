# Deformation (`ontogen.deform/1`, `thrum-gen-deform`)

`crates/thrum-gen-deform` decides how a creature's surface follows its skeleton. A deform spec stores the decisions by meaning: which regions blend, relax or keep their shape, how skin weights change, which twist helpers exist, and which correctives exist and what drives them. `Deformer` resolves a spec against a rig and a mesh. It evaluates the reference surface and the runtime surface, fits correctives, measures surfaces, and reports findings. The crate does no GPU work. Its only file access is `write_document`.

The crate has no `HashMap`, threads, clocks or randomness (checked by grep over `src/`). Collections that reach output are `BTreeMap`s or sorted `Vec`s.

## Pieces

| Module | Contents |
|---|---|
| `spec` | The document and spec types: `DeformDocument`, `DeformSpec`, `Element`, `ElementSpec`, selectors, drivers, recipes, sculpt operations, `NAMED_DIRECTIONS`. |
| `validate` | `validate(spec)`, `validate_document`, `valid_id`. |
| `select` | Selector resolution to per-vertex masks (`resolve_selector`, `selection_mask`), polylines along chains. |
| `budget` | Corrective grouping (`merge_groups`) and the target budget (`prune`). |
| `driver` | Compilation and evaluation of pose drivers (`evaluate_driver`). |
| `reference` | The reference deformer: the build-time plan and stages 1 to 6, normals. |
| `rigedit` | Stage 0: skin edits and twist helper bones (`apply_rig_edits`, `helper_pose`). |
| `sculpt` | Sculpt operations: centres, falloff and per-vertex deltas. |
| `fit` | Corrective fitting, the area guard, targets, runtime surface, fit cache. |
| `measure` | Rest data and the measurement of a pose (`measure`, `measure_pose`). |
| `metrics` | Metric types, `MetricOptions` (the bands), `MeasureRest`. |
| `findings` | Per-pose validators, severities, responsible elements, merging. |
| `suggest` | Suggested revision ops attached to findings. |
| `poseset` | Generated pose sets (`pose_set`, `quick_pose_set`), `state_name`, `format_value`. |
| `recommend` | `DeformSpec::recommended`, a starting spec for a creature without one. |
| `revise` | Revision ops (`DeformOp`), `resolve`, `apply_revision`, previews, `write_document`. |
| `topo` | Node topology of the mesh: neighbours, node areas, growth of node sets. |
| `linalg` | Quaternion and matrix helpers: Cholesky, SVD-based best rotation, 3x3 solve. |
| `deformer` | The `Deformer` facade and `DeformedSurface`. |

The public surface is re-exported from `src/lib.rs`.

## Documents and the schema

A deform document is `DeformDocument { schema, base, log }` (`spec.rs:44`). `schema` must equal `DEFORM_SCHEMA = "ontogen.deform/1"` (`spec.rs:14`). `base` is a `DeformSpec`. `log` is a `RevisionLog<DeformOp>` from `thrum-gen-core`, and it defaults to empty.

`validate_document` checks the schema string, the revision log (with the `deform.` prefix), and the base spec (`validate.rs:233`).

`parse_document` parses text and fails on any error diagnostic. `write_document` writes canonical JSON to a temporary file beside the target and renames it over the target (`revise.rs:558`).

The JSON Schema for a document is `assets/gen/schemas/deform.schema.json` (1520 lines, measured). Its `$id` is `https://ontogen.dev/schemas/deform/1`, its title is `ontogen.deform/1`, and its `$defs` covers the 14 revision operations and the element, driver and recipe kinds. Its description still names the pre-rename `crates/ontogen-deform/src/spec.rs`. The code is in `thrum-gen-deform`.

Deform findings have no schema file. `assets/gen/schemas/finding.schema.json` (6051 lines, measured) is the motion finding schema: its title is `ontogen.motion-finding/1` and it mirrors `MotionFinding` in `thrum-gen-observe`.

Serialisation conventions (`spec.rs:3`): data-carrying enums are internally tagged with `kind` in snake_case, unit enums are snake_case strings, no struct uses `flatten`, every struct denies unknown fields, and optional fields that are `None` are omitted on output.

## Spec

```
DeformSpec { id, name, elements: [Element], binding: { signature? }, budget: Budget }
Element    { id, note?, select: Selector, spec: ElementSpec }
```

`id` is a slug: `[a-z][a-z0-9_.-]*`, unique in the spec (`validate.rs:10`). The order of `elements` is semantic. Within a stage, the last element that selects a vertex gives that vertex its strength (`spec.rs:64`, and the owner assignment in `reference.rs` `owners`).

`binding.signature`, when set, names the articulation signature the spec was written against. `Deformer::new` warns `deform.signature` when it differs from the creature's (`deformer.rs:67`).

### Budget

| Field | Default | Meaning |
|---|---|---|
| `max_targets` | 64 | Morph targets exported, sculpt targets included. |
| `max_active` | 16 | Targets active at a pose. At least 1 (`validate` errors on 0). |
| `max_delta_vertices` | 0 | Total delta vertices over all targets. 0 means no limit. |

### Element kinds

`ElementSpec` has seven variants, with the `kind` tags shown.

| `kind` | Payload | Fields and defaults (`spec.rs`) | Validation (`validate.rs`) |
|---|---|---|---|
| `blend` | `BlendSpec` | `factor` (required). 0 is linear, 1 is dual quaternion. | `factor` in 0..=1. |
| `relax` | `RelaxSpec` | `strength` 0.5, `iterations` 8, `lambda` 0.5. | `strength`, `lambda` in 0..=1; `iterations` in 1..=32. |
| `volume` | `VolumeSpec` | `bulge?` (`Bulge { strength, max_angle_deg = 120 }`), `cross_scale?` (`CrossScale { strength, channels }`). | Bulge strength in 0..=1; `max_angle_deg` in (0, 180); cross-scale strength in 0..=1. |
| `preserve` | `PreserveSpec` | `strength` (required), `allow_scale` false, `max_deviation` 0.04. | Strength in 0..=1; `max_deviation` positive. |
| `skin` | `SkinSpec` | `smooth` 0, `bias?` (`WeightBias { from_bone, to_bone, shift }`), `max_influences?` (1..=4). | `smooth` in 0..=1; `shift` in -1..=1; bias bones differ; a skin element with no effect is an error (`deform.skin`). |
| `helper` | `HelperElement` | `helper: { kind: "twist", bone, count }`. | `count` in 1..=4; one helper element per bone. |
| `corrective` | `CorrectiveSpec` | `driver`, `recipe`, `mergeable` true. | Driver and recipe checks below. |

`Preserve` and `volume` act on the reference surface. `skin` and `helper` act on the rig and weights before anything is evaluated (stage 0). `corrective` produces a morph target.

### Selectors

A `Selector` is `{ include: [Atom], exclude: [Atom], feather }`. A vertex is selected when some `include` atom holds and no `exclude` atom holds (`select.rs:357`). Its mask is the largest weight of the include atoms that hold. `feather` is in `0..=1`. When it is positive, the mask fades over the boundary distance, measured in `feather * reference_length` (`select.rs:379`).

An `Atom` has these optional fields, and all set fields must hold (`spec.rs:273`):

| Field | Type | Meaning |
|---|---|---|
| `node` | string | An anatomy node. |
| `t` | `[lo, hi]` in 0..=1 | A range along the node's chain, lo <= hi. |
| `along` | `Along { bone, from_len, to_len }` | Signed distance from the named bone's start, in reference lengths, from_len <= to_len. |
| `side` | `Side` | A side of the body. Matches nothing without an articulation. |
| `part` | string | A mesh part. |
| `zone` | string | A zone. |
| `tissue` | `Tissue` | A tissue. |
| `group` | string | A group. |

The per-field matching rules are in `select.rs` (`compile_atom`, `select.rs:164`). An empty atom is an error (`deform.selector`). A selector that selects no vertex gives the warning `deform.unbound`.

### Drivers

`Driver` has five variants (`spec.rs:318`). Each evaluates to a weight in `0..=1` at a pose (`driver.rs`). Non-finite results are treated as 0.

| `kind` | Fields | Weight |
|---|---|---|
| `always` | none | 1. |
| `joint_cone` | `bone`, `center_deg` (intrinsic XYZ degrees), `radius_deg` (positive), `kernel` (`cosine` default, or `linear`) | With `x = angle(relative rotation, centre) / radius`: 0 when `x >= 1`; otherwise `0.5 (1 + cos(pi x))` for cosine, or `1 - x` for linear. |
| `rbf` | `bones`, `centers` (`{ rotations_deg, value }`), `sigma_deg` (positive) | A sum of `lambda_k exp(-(d_k / sigma)^2)` over the centres, where the `lambda` are solved once by Cholesky with a 1e-4 diagonal regulariser. `d_k` is the rotation distance over the listed bones. |
| `channel` | `channel`, `from?` (default: the channel's neutral), `to` | `smoothstep((v - from) / (to - from))`, clamped. `to == from` gives 0. |
| `all` | `of: [Driver]` | The product of the members' weights. |

A driver that names a bone the rig lacks, a bone with no parent, or a channel the articulation lacks does not bind. It gives the warning `deform.unbound` and weight 0 (`driver.rs:19`). Bones are looked up in the edited rig, so a helper bone can drive a corrective.

### Recipes

`Recipe` is `fit` or `sculpt` (`spec.rs:384`).

- `fit` has `samples` (a list of `Sample`) and `sweeps` (default 2, 1..=8). A `Sample` is either `pose` (`{ name }`, a name from the generated pose set, section "Pose sets") or `state` (`{ values }`, channel values). With no samples, the samples are derived from the driver: the cone centre and the point halfway to it, the channel's `to` value and its midpoint, or each RBF centre. A fit corrective with no samples and no derivable driver centre is an error (`deform.recipe`). A pose name the pose set lacks gives the warning `deform.unbound`.
- `sculpt` has `ops` (a non-empty list of `SculptOp`, see "Sculpt operations").

## Revision operations

`DeformOp` is tagged by `op` in snake_case and has 14 variants (`revise.rs:21`). The schema's `$defs` lists the same 14 (checked).

| `op` | Effect |
|---|---|
| `add_element` | Appends an element. The id must be new. |
| `remove_element` | Removes an element. |
| `set_element` | Replaces named fields of an element's `spec`. `kind` and `id` cannot be set. |
| `move_element` | Moves an element before another, or to the end. |
| `set_selector` | Replaces an element's selector. |
| `set_driver` | Replaces a corrective's driver. |
| `set_recipe` | Replaces a corrective's recipe. |
| `set_fit_samples` | Replaces the samples of a fit corrective. |
| `add_sculpt`, `set_sculpt`, `remove_sculpt` | Edit a sculpt corrective's operations, by operation id. |
| `set_budget` | Replaces the budget. |
| `rollback` | Moves the branch head to an earlier revision. Must be the only op of its revision. |
| `patch` | Replaces the value at a JSON pointer in the spec. The result must validate. |

`DeformRevision { author, reason, addresses, ops }` is what a caller supplies. A reason is required (`revise.rs:318`). `resolve(base, log, branch)` gives the spec at the head of a branch by applying the effective chain, oldest first. `apply_revision` validates the prospective spec and appends it, and changes nothing on error. It takes an expected head to detect concurrent changes (`deform.revision_conflict`).

`preview_revision_scoped` evaluates the two specs over a `PoseScope` and returns a `RevisionPreview`:

| Field | Meaning |
|---|---|
| `diagnostics` | Validation of the prospective spec. |
| `fixed` | Finding ids present before and absent after. |
| `resolved` | The same list as `fixed`, kept for existing callers. |
| `introduced` | Finding ids absent before and present after. |
| `unchanged` | Finding ids present in both. |
| `changes` | `MetricChange { pose, part, metric, before, after }` for area ratio, volume ratio, inverted count, bad area share, and fit gap, where they moved. |
| `poses` | Number of poses evaluated. |

`PoseScope` is `Quick` (singles at the extremes), `Affected` (the generated poses whose controls move a bone that weights a touched element, plus the quick set), `All`, or `Named`. `preview_revision` uses `Affected`.

## Reference deformer

`Deformer::deform(pose, channels)` returns the reference surface, a `DeformedSurface { positions, normals }` (`deformer.rs:201`). The surface is built in stages. Stages 1 to 5 are `reference_positions`; stage 6 is `stage_sculpt`. With no elements and a bind pose, `deform` returns the bind mesh unchanged.

| Stage | Function | What it does |
|---|---|---|
| 1. Linear blend | `skinned` | Linear blend skinning of the bind mesh with the skin matrices of the pose (`p1`). The blended 3x3 per vertex (`m3`) is kept for later stages. |
| 2. Dual-quaternion blend | `stage_blend` | Where a `blend` element covers a vertex, moves it toward the dual-quaternion blend of the same influences by the element's `factor`. |
| 3. Relax | `stage_relax` | Smooths the node positions of each `relax` element over `iterations` rings with Jacobi-style double buffering (`smooth_local`), then restores each node's detail in its local frame. The `relax` strength scales the result per vertex. |
| 4. Preserve | `stage_preserve` | For each `preserve` element, the best rigid fit of its nodes to their bind shape (SVD rotation, plus a uniform scale when `allow_scale`). Degenerate regions (fewer than 4 nodes, or flat) do nothing and are reported as `deform.degenerate` at build. |
| 5. Volume | `stage_volume` | The `bulge` term moves vertices of a bent joint outward by a function of the child's bend angle, capped at `max_angle_deg`. The cross-scale term rescales the swept section of each chain part by a per-station factor, clamped to 0.5..2, when a listed channel is not at its neutral value. |
| 6. Sculpt | `stage_sculpt` | Adds the summed delta of each sculpt corrective, scaled by its driver weight and rotated by `m3`. |

Normals (`surface_normals`, reference.rs) come from the inverse transpose of the blended 3x3 applied to bind normals. Around moved nodes they are corrected by the change of the area normal.

`Deformer::deform_runtime(pose, channels)` is the runtime surface. It is linear blend skinning of the edited mesh, plus the active corrective morph targets applied before skinning (`fit.rs` `runtime_with`).

### Edit order at build

`Deformer::new(mesh, rig, art, spec)` (`deformer.rs:59`) does, in order:

1. `validate(spec)` and the reserved morph prefix check (`deform.morph_name`, for mesh morphs named `corr.*`).
2. Resolves every selector to a mask (`resolve_selector`).
3. Applies the rig edits (stage 0, `edit_rig`). A helper on a bone with no child is an error.
4. Builds the `Plan` (per-stage vertex strengths and rest data).
5. Compiles drivers and sculpt targets.

Errors make `new` fail with an `OntogenError` that carries the diagnostics. Warnings and notes stay in `Deformer::issues()`.

## Stage 0: skin edits and twist helpers

`apply_rig_edits(rig, mesh, spec)` (`rigedit.rs:79`) returns the rig with helper bones appended. It changes the mesh's weights in place. `Deformer` applies the same edits internally.

- `skin` with `smooth`: 8 iterations of neighbour averaging of each vertex's weight row, blended by `mask * smooth`.
- `skin` with `bias`: moves `min(|shift|, 1)` of the weight from one bone to the other, in the direction of the sign of `shift`, for the selected vertices.
- `skin` with `max_influences`: keeps the largest `n` weights (1..4).
- `helper` (twist): appends `count` helper bones named `<bone>~twist.<k>` under the bone. The weight that the bone has over the selection is split between the bone and its helpers by position along the bone's axis (`split_weights`). A helper carries the twist of the bone's child, the lowest-index non-helper child (`twist_child`).

Every vertex row is renormalised and kept to at most four influences (`write_row`).

`helper_pose(rig, pose)` fills the locals of the helper bones from the anatomy locals. A helper's rotation is a fraction `k/(n+1)` of the child's twist about the bone's Y axis, and its scale is the parent's scale. Locals missing from the pose take their bind values.

## Sculpt operations

A sculpt corrective holds `ops`. Each `SculptOp` has:

| Field | Meaning |
|---|---|
| `id` | Unique in the element. |
| `kind` | `inflate`, `deflate`, `smooth` or `pull`. |
| `region` | A `Selector` restricting the vertices the operation may move. |
| `at` | `SurfacePoint { t, angle_deg }`: a point along the chain and around its axis. |
| `radius` | Positive, in reference lengths. |
| `falloff` | `smooth` (default), `linear` or `gaussian`. |
| `amount` | Inflate and deflate: non-negative, in reference lengths. Smooth: 0..=1. Pull: reference lengths. |
| `direction` | Pull only. `normal` (default), `named` (`up`, `down`, `forward`, `back`, `left`, `right`, `along_chain`, `against_chain`) or `vector` (in the frame of the dominant bone of the centre vertex). |

`sculpt_target` (`sculpt.rs:54`) finds the centre of each operation: the bind vertex in its region with the least squared distance in (arc length, angle) coordinates from `at`. Each vertex in the region gets a weight `falloff(kind, distance / radius) * mask`, and then:

- inflate moves along the bind normal by `amount * L * k`;
- deflate moves against it;
- smooth moves toward the mean of its neighbours by `amount * k`;
- pull moves along the chosen direction by `amount * L * k`.

The deltas of all operations are summed, multiplied by the element mask, and stored sparsely, with normal deltas from the area normals of the displaced surface. `L` is the reference length.

## Fit samples

Fit samples need a state for each sample. `derived_states` (`fit.rs:172`) gives them from a driver, as described under Recipes. A sample pose is solved with the base rig (`solve_pose`), skinned, and evaluated on the reference surface (`sample_data`).

## Corrective fitting

`run_fit` (`fit.rs:291`) fits every fit corrective with a driver and a mask:

1. Each corrective's samples are collected and deduplicated by state name. The driver's weight is evaluated at each sample.
2. Each vertex in the element's mask gets a delta, found by sweeps. In a sweep, the vertex's delta is the least-squares solution over its samples, using the sample's skin matrix `M`, the residual `r` of the reference minus the runtime surface, and the weight `w_k` of the corrective at each sample. The residual excludes the other correctives' current deltas. The solution is `(sum w_k^2 M^T M + eps I)^-1 sum w_k M^T r_k`, multiplied by the mask and by the vertex's affinity.
3. `affinity` is the vertex's weight on the driver's bones (helpers count on their parents), divided by 0.25 and clamped to 0..1. A vertex far from the driving joint gets a smaller share of the delta.
4. The length of each delta is capped at 3 mean bind edge lengths at its node.
5. A vertex is degenerate at a sample when no sample matrix has a determinant of at least 1e-3. It is unreached when its total sample weight is zero. Both are counted in `FitReport`.
6. Normal deltas come from the average of `(normal_ref - normal_lbs)` mapped back by `M^T`, weighted by the sample weights.

Sweeps run `max(sweeps)` times over all correctives, so a corrective with fewer sweeps stops early.

### Area guard

`guard` (`fit.rs:746`) checks each fitted corrective against the zone deviation of the runtime surface. A zone is a part, region and `t` bucket of width 0.1 (`MeasureRest::node_zone`). A corrective is scaled by the first gain in `[1.0, 0.75, 0.5, 0.25]` for which no zone's `|area ratio - 1|` at any of its samples grows by more than 0.05. If none passes, its gain is 0. The gain is reported as `FitReport.gain`.

### Fit cache

`fit_key` (`fit.rs:269`) hashes the element, the other elements whose masks overlap it, the sample names, the mesh geometry hash, the base rig hash and the articulation signature. `FitCache` stores each corrective's sparse delta and normal delta under that key. `Deformer::with_fit_cache(cache)` reuses a cached fit with an identical key instead of refitting. `fit_cache()` returns the cache after fitting.

## Targets and the budget

Correctives are grouped by `merge_groups` (`budget.rs:41`). Members that have equal drivers (by canonical JSON), the same recipe kind (sculpt or fit), and `mergeable` set on both form one group. Groups are ordered by their first member. A group exports one morph target named `corr.<id>`, or `corr.<id1>+<id2>+...` when merged. Each merged group is listed in `BudgetReport.merged`.

Each target gets a gain: the sum over its samples and delta vertices of `(|e + delta|^2 - |e|^2) / L^2`, where `e` is the residual without the target. `prune` (`budget.rs:62`) keeps sculpt targets always, and they count toward `max_targets`. Fit targets are then walked by gain, highest first (ties by name). A target is kept while the count is below `max_targets` and, when `max_delta_vertices` is positive, while the total delta vertices stay within it.

`BudgetReport` (`budget.rs:24`):

| Field | Meaning |
|---|---|
| `merged` | Merged groups, with their members. |
| `kept` | Target names kept, in target order. |
| `dropped` | `DroppedTarget { target, gain }` for each dropped target. |
| `residual_kept` | `rms_rel` of the fit samples with the kept targets. |
| `residual_all` | The same with every target. |

`FitReport` is per fitted corrective: its samples with `rms`, `max` and `rms_rel` (in reference lengths), the number of vertices with a delta, the degenerate and unreached counts, and the area guard `gain`.

## Metrics

`Deformer::measure_pose(pose, channels, ctx)` returns `DeformMetrics` for the runtime surface (`measure.rs:120`). `Deformer::measure(surface, pose, ctx)` measures a surface you supply. `MeasureContext { attached, options }` holds `attached`, a list of `(child part, parent part)` pairs whose crossings and gaps are tolerated as in bind, and `options`, a `MetricOptions`.

`DeformMetrics` holds:

- `vertex`: per-vertex `area_ratio`, `edge_stretch` and `displacement_from_lbs`.
- `parts`: per part, a `PartMetrics` with `area_ratio`, `volume_ratio` (`None` when unreliable), `bad_area_share`, `inverted`, `collapsed`, `triangles`, `fit_gap`, the worst places (`worst_low`, `worst_high`, `worst_inverted`, `worst_collapsed`, `worst_gap`), and the `drivers` (up to three bones whose relative rotation is above 0.1 rad).
- `regions`: per preserve element, the deviation from the best rigid fit (`dev_rms`, `dev_max`, against `max_deviation`).
- `pairs`: new self-intersections per part pair, from `thrum_gen_mesh::analysis::analyse`.
- `attachments`: the gap growth between attached parts against a band.
- `extreme`: true when the pose holds a channel at the end of its range (`is_extreme`).

A part's volume is measured on its chain: the swept section over 24 stations along the region's bones (`measure.rs`, `PartVolume::Chain`). A closed part with no boundary edges uses its signed volume. Parts with more than two boundary loops, or with too many empty stations, are unreliable, and get the note `deform.volume_unreliable` and no volume threshold.

`MetricOptions` holds the bands. The defaults (`metrics.rs:60`) are:

| Band | Default |
|---|---|
| `vertex_area_warn` / `vertex_area_error` | [0.70, 1.5] / [0.5, 2.5] |
| `part_area_warn` / `part_area_error` | [0.75, 1.5] / [0.5, 2.5] |
| `bad_area_share` | 0.02 |
| `volume_warn` / `volume_error` | [0.85, 1.15] / [0.6, 1.6] |
| `inverted_error_share` | 0.01 |
| `collapsed_warn_share` | 0.005 (`collapse_ratio` 0.05) |
| `new_intersections_warn` / `new_intersections_error` | 8 / 64 |
| `fit_gap_warn` / `fit_gap_error` | 0.01 / 0.03 (reference lengths) |
| `extreme_area` / `extreme_volume` | [0.25, 3.0] / [0.5, 2.0] |
| `extreme_inverted_share` | 0.01 |
| `extreme_new_intersections` | 200 |
| `extreme_fit_gap` | 0.1 |
| `extreme_factor` | 6.0 (times a preserve element's `max_deviation`, and times the separation band) |
| `intersections` / `intersections_bounded` / `reference` | true / false / true |

`intersections_bounded` restricts the crossing analysis to parts that moved in the pose and their neighbours. `reference` controls whether `measure_pose` also evaluates the reference surface for `fit_gap`.

## Findings

`findings(m, pose, pose_data, spec, ctx, covered)` and `findings_with` (`findings.rs:200`) turn one pose's metrics into `DeformFinding`s. `Deformer::validate_poses_detailed` measures each pose and returns its `ValidatedPose`. `Deformer::validate_poses` merges the findings and adds the fit findings (below).

A finding has these fields:

| Field | Meaning |
|---|---|
| `id` | `<code>@<part or region>@<pose>`. |
| `code` | The validator (below). |
| `severity` | `info`, `warning` or `error`. |
| `part`, `region` | The part, and for a preserve region its node and `t`. |
| `pose`, `also_at` | The worst pose, and the other poses where the same validator fires after merging. |
| `drivers` | The driving bones of the part, with their angles. |
| `value`, `band`, `error_band`, `hard_band` | The measured value and the bands it was judged against. |
| `extreme` | The pose is extreme, so the extreme bands applied. |
| `element` | The responsible element, if any. |
| `covered_by` | A declared exception, see below. |
| `suggest` | Suggested `DeformOp`s. |

### Validators

Codes emitted by `findings.rs`:

| Code | Measures | Responsible elements (`addressing`) |
|---|---|---|
| `deform.area_compress`, `deform.area_stretch` | Part area ratio, or a vertex area ratio. | blend, relax, skin, helper, corrective |
| `deform.volume_loss`, `deform.volume_gain` | Part volume ratio. | volume, relax, skin, corrective |
| `deform.inverted` | Share of inverted triangles. | relax, blend, skin, corrective |
| `deform.collapsed` | Share of collapsed triangles (warning only). | relax, blend, skin, corrective |
| `deform.new_intersections` | New self-intersections over the whole creature. | corrective |
| `deform.separation` | Gap growth between attached parts. | volume, corrective |
| `deform.shape_deviation` | Deviation of a preserve region from its rigid fit. | preserve |
| `deform.fit_gap` | Runtime distance from the reference surface. | corrective, skin, helper |

Severity is decided by `Bands::severity` (`findings.rs:115`). A value outside the hard band is an error. At an intermediate pose, a value outside the error band is an error. Otherwise a value outside the warning band is a warning. At an extreme pose the error band does not apply, so only the hard band gives an error.

The responsible element is the last element in the place's element list whose kind is one of the validator's addressing kinds (`responsible`, `findings.rs:97`).

Two more codes come from the build, not from poses:

- `deform.fit_degenerate` (from `Deformer::fit_findings`): a vertex with no usable sample matrix. Its suggestion adds a twist helper on the parent of the degenerate bone.
- `deform.budget` (from `fit_findings`): targets were dropped by the budget. Its suggestion raises `max_targets` by the number dropped.

The build also reports `deform.degenerate` as info for a preserve region that is too small or flat.

### Exceptions

A `CoveredSpan { kind, subjects, from_s, to_s, id }` is a declared exception. An `over_compress` span covers `deform.area_compress` and `deform.volume_loss`. A `stretch` span covers `deform.area_stretch` and `deform.volume_gain`. When the pose time lies in the span and the subject matches, the finding's severity becomes `info` and `covered_by` names the span.

### Suggestions

`suggest.rs` builds revision ops. Each one changes the runtime surface.

- `skin`: raises the responsible skin element's `smooth` by 0.25, or adds a skin element with `smooth` 0.5.
- `volume`: sets the responsible volume element's bulge, or adds one. The strength comes from the loss.
- `helper`: adds a twist helper on the driving bone's parent when that bone twists by more than 30 degrees.
- `corrective`: adds a joint-cone fit corrective on the driving bone, centred on its rotation at this pose, with radius `clamp(0.75 * angle, 20, 90)` degrees, sampled at this pose. With `with_targets`, it first adds blend and relax elements over the region when none cover it.
- `preserve`: raises the responsible preserve strength by 0.25, or adds a preserve element at 0.9 with `max_deviation` 0.04.
- `fit_samples`: adds this pose to the responsible fit corrective's samples.
- `deflate` (for new intersections): a sculpt corrective that deflates the two crossing parts by 0.02 at mid-chain.

`merge_findings` (`findings.rs:360`) keeps one finding per (code, part): the worst by severity and then by distance outside the band. The other poses go in `also_at`.

## Pose sets

`pose_set(art, classes)` (`poseset.rs:276`) generates named control states from an articulation. `PoseClass` has seven values: `single`, `pair`, `diagonal`, `attitude_pair`, `opposed`, `face_pair`, and `frame`. `PoseClass::GENERATED` lists the first six, in that order. `frame` poses are supplied by the caller, and never generated. A `NamedPose { name, class, state, time_s? }` is one state.

| Class | Generated from |
|---|---|
| `single` | Each component of a body, attitude, chain, orient, effector, gaze or face control, at fractions -1, -0.5, 0.5 and 1 of its range. Components named `ik`, `follow`, `wave.phase` and `wave.count` are skipped. Unbounded ends are skipped. |
| `pair` | Each joint and its parent joint (the bone before it in the first non-joint control that lists it), with the principal axis of each joint, at each of the four min and max combinations. |
| `diagonal` | Each ball joint at eight steps of 45 degrees of swing, with twist at its minimum and maximum. |
| `attitude_pair` | Pairs of components of the `attitude` control, at their ends. |
| `opposed` | Each control and its mirror, with opposite fractions of the same component. |
| `face_pair` | Pairs of components of the `face` control, both at their maximum. |

`quick_pose_set` is the singles at the two extremes. A name is `channel=value` joined by `&`, in channel order, with values from `format_value` (three decimals, a sign, no trailing zeros). A duplicate name keeps its first pose.

## Build-time validation

`validate(spec)` (`validate.rs:108`) checks a spec without a creature. Its codes are:

| Code | Check |
|---|---|
| `deform.id` | Malformed or repeated element id, or sculpt operation id. |
| `deform.selector` | Empty atom, `t` outside 0..=1 or inverted, `along` inverted, feather outside 0..=1. |
| `deform.range` | A scalar outside its range (see the element table). |
| `deform.driver` | Non-positive cone radius or RBF sigma, RBF with no centres or mismatched rotations, empty `all`, ramp with `to == from`. |
| `deform.recipe` | A fit corrective with no samples and no derivable driver, sweeps outside 1..=8, a sculpt corrective with no operations. |
| `deform.skin` | A skin element with no effect, or a bias from a bone to itself. |
| `deform.helper` | Twist count outside 1..=4, or two helpers on one bone. |
| `deform.sculpt` | Non-positive radius, negative inflate or deflate amount, unknown named direction. |
| `deform.schema`, `deform.revision*` | Document schema and revision integrity (`validate_document`, revision apply). |

`Deformer::new` adds the build-time codes `deform.unbound`, `deform.degenerate`, `deform.morph_name`, `deform.signature`, and `deform.helper` for a helper on a bone with no child.

## Recommended spec

`DeformSpec::recommended(art, mesh, rig)` (`recommend.rs`) gives a starting spec for a creature without one. Its ids are `auto.skin.<node>`, `auto.volume.<node>`, `auto.band.<node>` and `auto.twist.<bone>`. It contains no correctives.

- A `skin` smoothing element on each chain or limb node where the weights switch from one side of a joint to the other over less than the local limb radius. The joint region spans 1.5 radii on each side.
- A `volume` element with bulge 0.75 and `max_angle_deg` 120 on each effector, neck and tail node.
- When the body has a `body:squash` channel, a `volume` element with that channel as cross-scale (strength 1) over the bands where the squashed body bone meets its rigid children.
- Two twist helpers on the parent of each joint whose twist range is more than 60 degrees.

Smooth weights are not changed, because smoothing an already wide blend spreads a collapse instead of reducing it (doc comment, `recommend.rs:99`).

## Public API

These are the entry points that other crates use. Signatures are in the source files named.

| Item | Where | Purpose |
|---|---|---|
| `Deformer::new(mesh, rig, art, spec)` | `deformer.rs:59` | Resolve a spec against a creature. |
| `Deformer::deform` / `deform_runtime` | `deformer.rs:201`, `:219` | Reference and runtime surfaces. |
| `Deformer::corrective_targets` | `deformer.rs:229` | `corr.*` morph targets. |
| `Deformer::corrective_weights` | `deformer.rs:248` | Active correctives and weights at a pose, at most `max_active`. |
| `Deformer::fit_reports`, `budget_report`, `fit_cache`, `with_fit_cache` | `deformer.rs` | Fit results, budget result, and reuse of cached fits. |
| `Deformer::mesh`, `rig`, `issues`, `spec`, `articulation`, `mask` | `deformer.rs` | Edited mesh and rig, build issues, and the resolved mask of an element. |
| `Deformer::measure`, `measure_pose` | `measure.rs:112`, `:120` | Metrics. |
| `Deformer::validate_poses`, `validate_poses_detailed`, `fit_findings` | `findings.rs:395` onward | Findings. |
| `Deformer::driver_rotations` | `findings.rs:485` | Relative rotations of driver bones. |
| `evaluate_driver(driver, rig, art, pose, channels)` | `driver.rs:136` | The weight of one driver. |
| `findings`, `findings_with`, `merge_findings` | `findings.rs` | Per-pose findings and their merge. |
| `pose_set`, `quick_pose_set`, `state_name`, `format_value` | `poseset.rs` | Pose sets and names. |
| `selection_mask(mesh, rig, art, sel)` | `select.rs:406` | Selector mask over a mesh. |
| `apply_rig_edits`, `helper_pose` | `rigedit.rs` | Stage 0 and helper locals. |
| `apply_op`, `apply_revision`, `resolve`, `spec_hash` | `revise.rs` | Revisions. |
| `preview_revision`, `preview_revision_scoped`, `PoseScope` | `revise.rs` | Previews. |
| `parse_document`, `write_document` | `revise.rs:548`, `:558` | Document I/O. |
| `validate`, `validate_document`, `valid_id` | `validate.rs` | Validation. |
| `DeformSpec::empty`, `DeformSpec::recommended` | `spec.rs:75`, `recommend.rs:101` | Constructors. |

## Source files

| File | Lines |
|---|---|
| `crates/thrum-gen-deform/src/lib.rs` | 45 |
| `crates/thrum-gen-deform/src/budget.rs` | 78 |
| `crates/thrum-gen-deform/src/deformer.rs` | 263 |
| `crates/thrum-gen-deform/src/driver.rs` | 142 |
| `crates/thrum-gen-deform/src/findings.rs` | 497 |
| `crates/thrum-gen-deform/src/fit.rs` | 824 |
| `crates/thrum-gen-deform/src/linalg.rs` | 220 |
| `crates/thrum-gen-deform/src/measure.rs` | 467 |
| `crates/thrum-gen-deform/src/metrics.rs` | 515 |
| `crates/thrum-gen-deform/src/poseset.rs` | 303 |
| `crates/thrum-gen-deform/src/recommend.rs` | 251 |
| `crates/thrum-gen-deform/src/reference.rs` | 681 |
| `crates/thrum-gen-deform/src/revise.rs` | 568 |
| `crates/thrum-gen-deform/src/rigedit.rs` | 334 |
| `crates/thrum-gen-deform/src/sculpt.rs` | 200 |
| `crates/thrum-gen-deform/src/select.rs` | 411 |
| `crates/thrum-gen-deform/src/spec.rs` | 506 |
| `crates/thrum-gen-deform/src/suggest.rs` | 194 |
| `crates/thrum-gen-deform/src/topo.rs` | 181 |
| `crates/thrum-gen-deform/src/validate.rs` | 246 |
| `assets/gen/schemas/deform.schema.json` | 1520 |
| `assets/gen/schemas/finding.schema.json` | 6051 |

Line counts were measured with `wc -l` in this session. The crate totals 6926 lines.

Related crates, for the types cited: `crates/thrum-gen-core/src/artifact.rs` (`MeshData`, `RigData`, `Bone`, `Pose`, `Transform`), `crates/thrum-gen-core/src/revlog.rs` (`RevisionLog`, `RevisionOp`, `append`, `effective_chain`), `crates/thrum-gen-rig/src/articulate.rs` (`Articulation`), `crates/thrum-gen-rig/src/control.rs` (`ControlState`), `crates/thrum-gen-mesh/src/analysis/mod.rs` (`AnalysisOptions`, `MeshAnalysis`).

## Wired into Thrum

Grep for `thrum_gen_deform` and `thrum-gen-deform` across `crates` (`*.rs` and `*.toml`), excluding `crates/thrum-gen-*`, finds only the workspace declaration (`Cargo.toml:63`: `thrum-gen-deform = { path = "crates/thrum-gen-deform" }`). No Thrum crate outside `crates/thrum-gen-*` calls items from `thrum-gen-deform`.

(a) Direct calls from Thrum code outside `crates/thrum-gen-*`: none.

(b) The crate is not called directly by any crate outside `crates/thrum-gen-*`. It is reached through dependencies, as follows.

- `thrum-tools` depends on `thrum-gen-runtime` (`crates/thrum-tools/Cargo.toml:22`). `crates/thrum-tools/src/tools_gen.rs:11` imports `execute` from it.
- `thrum-gen-runtime` depends on `thrum-gen-deform` (`crates/thrum-gen-runtime/Cargo.toml:16`) and calls it directly: `crates/thrum-gen-runtime/src/session.rs:587` (`Deformer::new`), `crates/thrum-gen-runtime/src/commands/deform_cmds.rs:19` (imports), and `crates/thrum-gen-runtime/src/commands/pose_support.rs:12`.
- `thrum-gen-runtime` also depends on `thrum-gen-observe` (`crates/thrum-gen-runtime/Cargo.toml:21`). `thrum-gen-observe` depends on `thrum-gen-deform` (`crates/thrum-gen-observe/Cargo.toml:15`; calls in `src/deformation.rs:8` and `src/diagnose.rs:16`). Nothing outside `crates/thrum-gen-*` depends on `thrum-gen-observe`.

So the crate is reachable from Thrum only through `thrum-gen-runtime`, which `thrum-tools` uses. Inside the runtime, the deform commands are registered by `deform_cmds::specs()` (`crates/thrum-gen-runtime/src/commands/deform_cmds.rs:1339`), included in the command catalogue at `crates/thrum-gen-runtime/src/commands/mod.rs:255`. Their runtime names are `deform.new`, `deform.recommend`, `deform.show`, `deform.revise.preview`, `deform.revise.apply`, `deform.rollback`, `deform.log`, `deform.branch.create`, `deform.branch.adopt`, `deform.branch.list`, `deform.poseset`, `deform.validate`, `deform.fit` and `deform.inspect`.

The `gen` tool family exposes them. `gen.command` (`crates/thrum-tools/src/tools_gen.rs:257`) runs any generator command by runtime name, and `dispatch` (`tools_gen.rs:40`) passes the name to `execute`. The family is registered by `crates/thrum-tools/src/lib.rs:31`. So the runtime's deform commands are reachable from Thrum through `gen.command` with a name such as `deform.validate`. No `gen.*` tool is a deform-specific tool.

