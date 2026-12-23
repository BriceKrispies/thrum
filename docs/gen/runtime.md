# Runtime: `thrum-gen-runtime`

`crates/thrum-gen-runtime` is the orchestration layer of the creature generator. It holds the session (species and art lookup, creatures in memory, derived-artifact caches, the lazily created renderer, live bindings and view state), the command registry that every entry point executes through, and the modules that evaluate and critique a creature. The CLI, the newline-delimited JSON service and Thrum's `gen` tool family all call the same `execute` function. The crate has no second implementation of any operation: each command is a registry entry whose handler calls into the other `thrum-gen-*` crates.

The crate root says the same: "The command layer: one registry of typed, self-describing commands that the CLI, the service and the studio all execute through `execute`. There is no second implementation of any operation."

Measured in this tree with `wc -l` and `grep -c`: 88 `.rs` files and 45,594 lines under `src/`, of which 49 files are in `src/commands/`. The registry holds 189 commands (see [Commands](#commands)).

## Pieces

`lib.rs` declares these modules. The crate re-exports `execute`, `registry`, `run`, `serve`, `CommandRequest`, `CommandResponse`, `RenderOptions`, `SceneItem`, `Session` and `ViewState`.

| Module | Contents |
|---|---|
| `session` | `Session`: species and art lookup, creatures held in memory (`mem:` and `live:` handles), the articulation, deformer, compiled-performance and sample caches, the lazily created renderer, view state. |
| `commands` | The registry (`registry()`), the envelope (`CommandRequest`, `CommandResponse`), parameter coercion (`Params`), `execute`, `run`, `serve`, and one `*_cmds.rs` file per command family. |
| `synth` | Derived-artifact synthesis (anatomy, mesh, rig, skin, material, textures, clips) with content-addressed LRU caches. |
| `cache` | `Lru<V>`, the byte-budgeted LRU cache used by `synth`, and `CacheStats`. |
| `depgraph` | `Resource` (the regeneration graph), `invalidated_by`, `Compatibility` and `classify_species_change`. |
| `reload` | Live bindings (`live.open`, `live.poll`, `live.close`, `live.log`), file watching, staged regeneration, last-known-good retention. |
| `creature` | Canonical operations on a `CreatureDocument` with no GPU and no mesh: generate, apply events, replay, rewind, branch, migrate, breed. |
| `design` | The creature design IR as synthesis drives it: profiles, the recorded revision log, the designed compile. |
| `annotate` | Inspection markers: labelled overlays on a render, placed by `place_labels` and painted by `draw_overlay`. |
| `evaluation` | Pure-geometry form evaluation of a head: validity, coherence and match measures, gated by `thresholds`. |
| `critique` | Deterministic critique of a creature: mesh analysis, render-based visual measures, pose-set deformation, validators, and the critique report. |
| `qc` | Quality control of one creature in five groups (structural, functional, visual, developmental, expressive). |
| `headform`, `reference`, `silhouette`, `image`, `diagnostics`, `eval`, `demo` | The head form, reference-image fitting, CPU silhouette analysis, image helpers, diagnostics, the evaluation harness, and the end-to-end demo scenario. |

## Session

`Session::new(origin)` (session.rs) builds a session. The public fields are:

| Field | Meaning |
|---|---|
| `origin` | Recorded as the `source.origin` of events and in provenance. |
| `synth` | The `Synthesizer` and its three caches. |
| `species_dirs` | Directories searched for `<name>.json` species, in order. |
| `art_dirs` | Directories searched for `<name>.json` art directions, in order. |
| `shader_dir` | Directory shaders are hot-reloaded from, when set. |
| `view` | The `ViewState`: creature, camera, animation and time, playing, timeline tick, selection, pass, lighting, overlays, `compare_with`, gallery seed start. |
| `live` | The `LiveSet` of live bindings and the file watch list. |
| `eval_texture_size` | Texture size baked for evaluation renders and quality control. Starts at 256. |

The constructor reads two environment variables. `ONTOGEN_SPECIES_DIR`, when set, is searched before `assets/gen/species`. `ONTOGEN_ART_DIR`, when set, is searched before `assets/gen/art`. Thrum's `gen` tool family overrides both lists with `assets/gen/species` and `assets/gen/art` under its own root (see [Wired into Thrum](#wired-into-thrum)).

Species and art can also be built in. `BUILTIN_SPECIES` holds four species compiled into the binary: `quadruped`, `biped`, `hexapod` and `serpent`. `BUILTIN_ART` holds one art direction, `default`. The `species_help` text in `commands/handlers.rs` states the lookup rule: a built-in name always means the built-in; any other bare name is looked up as `<name>.json` in the species directories; a value ending in `.json` or containing `/` or `\` is a file path.

### Creatures in memory

A creature in the session is held under a handle. `HandleKind` has three values:

| Kind | Handle | Eviction |
|---|---|---|
| `Auto` | `mem:<creature id>@<first 10 hex digits of the state hash>`, built by `snapshot_handle` | Least recently used first, beyond `MAX_AUTO_SNAPSHOTS` = 512. An earlier state is never replaced by a later one. |
| `Named` | `mem:<name>`, stored with `put_memory` under a name the caller chose | Never evicted; replaced only by the caller. |
| `Live` | `live:<name>` | Never evicted; removed by `live.close`. |

`Session::remember` stores a snapshot and returns its handle. `memory_info` returns a `HandleInfo` (`handle`, `creature_id`, `tick`, `state_hash`, `kind`) for each held creature, ordered by handle. `drop_handle` releases one. `load_creature` resolves a file path or an in-memory handle to a document.

### Other session state

`articulation`, `deformer`, `compiled_get`/`compiled_put`, and `samples_get`/`samples_put` keep derived values across commands. The caps and eviction rules are in [Caches](#caches).

The renderer is created on first use by `renderer()`, which calls `Renderer::new_headless()`. Canonical work never calls it. If a shader directory was set before the renderer existed, a failure to apply it is logged as a rejected shader event and returned by the next `live.poll`.

## Command layer

### Envelope

A request is a `CommandRequest`: `id` (any JSON value, echoed back), `command` (a string) and `params` (a JSON object). A response is a `CommandResponse`: `id`, `ok`, `command`, and either `result` or `error` (an `OntogenError` with a stable dotted `code`, a `message`, `subjects`, `hint` and `diagnostics`). Every response has `meta`: `elapsed_ms`, `generator` (the generator version), `build`, and `check_failed`. `check_failed` is true when the command succeeded but its result reports `valid`, `passed` or `verified` as `false`.

`execute(session, request)` looks the command up in `registry()`, builds `Params`, and calls the handler. The command name has dots where the CLI has spaces: `event.apply` is `ontogen event apply` on the command line. A panic in a handler is caught and returned as an `internal.panic` error, so a long-lived service survives it. `run(session, command, params)` is the in-process form: it returns the result or the error.

`serve(session, input, output)` reads newline-delimited JSON requests and writes one response line per request, in request order. A line that is not a valid request, or is not valid UTF-8, gets a `request.invalid` response. A `shutdown` request ends the loop and is answered with `{"handled": <count>}`. End of input does the same.

### Parameters

`Params::build` checks a request against the command's `ParamSpec`s:

- A key that matches no parameter is `command.unknown_param`. Keys are read with `-` replaced by `_`.
- A `null` value is dropped.
- A missing required parameter is `command.missing_param`.
- Each `one_of` group needs at least one member present, or the same code is returned.
- An absent parameter that declares a default receives it.

Values are coerced to the declared type `Ty`:

| `Ty` | Accepts | Notes |
|---|---|---|
| `Str` | string | Numbers are converted to strings. |
| `Path` | string | A file path, or a `mem:` or `live:` handle where a creature is expected. |
| `U64` | non-negative integer | Strings are parsed. `ranged` enforces a range. |
| `F64` | finite number | Strings are parsed. |
| `Bool` | boolean | Strings `true`, `1`, `yes`, `false`, `0`, `no`. |
| `Enum(values)` | one of the values | `_` and `-` are interchangeable. |
| `Json` | any JSON value | A string that starts with `{` or `[` is parsed as JSON. |
| `List` | list of strings | Comma-separated, or a JSON array when the string starts with `[`. |
| `Numbers` | list of numbers | Comma-separated, or a JSON array. |

Accessors on `Params` are `has`, `str`, `need`, `u64`, `ranged`, `f64`, `f32`, `flag`, `bool_or`, `json`, `list`, `numbers` and `vec3`.

### Registry

`registry()` (commands/mod.rs) concatenates the `specs()` functions of 34 command modules, then pushes three entries: `demo` (from `demo::spec()`), `commands` and `schema`. A `CommandSpec` has a `name`, a `summary`, `params`, a `returns` description, and four flags:

| Flag | Set by | Meaning |
|---|---|---|
| `needs_gpu` | `.gpu()` (42 call sites in `commands/`) | Needs a Vulkan adapter. |
| `deterministic` | default; `.varying()` clears it | Identical inputs give an identical `result`, timings excluded. |
| `stateful` | `.stateful()` | The effect lives in the session unless `out` is given. |
| `one_of` | `.needs_one_of(...)` | Groups of parameters, at least one of which must be given. |

The `commands` command lists every entry with `name`, `cli`, `summary` and the three flags. `schema` (optionally narrowed by `command`) returns each command's parameters as JSON Schema, plus the request and response envelope, the four data contracts, and `error_code_prefixes`.

Data contracts are compiled in from `assets/gen/schemas/`: `species.schema.json`, `event.schema.json`, `creature.schema.json` and `package-manifest.schema.json`. `ERROR_CODE_PREFIXES` lists 55 subsystem prefixes, such as `species.`, `event.`, `live.`, `design.` and `motion.`.

### Shared parameter sets

Several commands take the same parameters from a helper. The helper names below are the ones the command tables use.

| Helper | Defined in | Parameters |
|---|---|---|
| `creature_param()` | `handlers.rs` | `creature` (Path, required) |
| `out_param()` | `handlers.rs` | `out` (Path) |
| `art_param()` | `mod.rs` | `art` (Str): an art direction for this call only |
| `animation_params()` | `handlers.rs` | `animation`, `time`, `speed`, `turn`, `look_at` (Numbers), `points_of_interest` (Json), `expression` (Enum), `emotion` (Enum), `emotion_intensity`, `overrides` (Json) |
| `tick_param()` | `design_cmds.rs`, `pose_cmds.rs` | `tick` (U64) |
| `size_param()`, `quality_param()` | `eval_cmds.rs` | `size` (U64), `quality` (Enum) |
| `creature_params(required)` | `motion_support.rs` | `creature` (Path, required or optional), `tick` (U64), `art` |
| `creature_opt_params()`, `creature_req_params()` | `graph_support.rs` | `creature_params(false)` and `creature_params(true)` |
| `graph_params()` | `graph_support.rs` | `graph` (Path, required), `branch` (Str), `revision` (Str) |
| `write_params()` | `graph_support.rs`, `deform_cmds.rs`, `motion_support.rs` | `dry` (Bool, default false), `out` (Path): the write is done in place unless `out` is given |
| `author_params()` | `graph_support.rs` | `reason`, `addresses` (List), `author` (Str), `author_kind` (Enum of three values, the second one the default; see `author_kind` in `graph_support.rs`) |
| `deform_ref_params(required)` | `deform_cmds.rs` | `deform` (Path), `branch`, `revision` |
| `performance_params()` | `motion_support.rs` | `performance` (Path, required), `branch` |
| `layers_param()` | `motion_support.rs` | `layers` (Json) |
| `detail_params()` | `motion_support.rs`, `motion_obs.rs` | `detail` (Enum), `limit` (U64) |
| `render_params()` | `render_cmds.rs` | `camera` (Str, default), `camera_position`, `camera_target`, `camera_up` (Numbers), `yaw`, `pitch`, `distance`, `fov`, `zoom` (F64), `projection` (Enum), `width`, `height`, `texture_size`, `tick` (U64), `pass`, `lighting`, `quality` (Enum), `background` (Str), `overlays`, `hide` (List), `highlight_bone` (Str), `morphs` (Json), `clay`, `fur` (Bool) |
| `levels_param()` | `render_cmds.rs` | `levels` (Enum) |
| `pose_input_params()` | `pose_support.rs` | `pose`, `goals` (Json), `limits` (Enum), `excess` (F64), `lenient` (Bool) |
| `reference_param()` | `reference_cmds.rs` | `reference` (Path; default `DEFAULT_REFERENCE`) |
| `compare_params()` | `relate_author_cmds.rs` | `relationship` (Str, required), `to`, `bridge_from`, `out_dir` (Path), `images` (Bool), `view`, `columns` (U64), `size` (U64), `quality` |
| `performer_params()` | `perform_cmds.rs` | `creature`, `tick`, `repertoire` (Path), `scene` (Json), `initial`, `condition` (Json), `detail` (Enum), `personality` (Json), `seed` (U64) |
| `image_params()` | `perform_cmds.rs` | `images`, `sheet`, `map`, `trails` (Bool), `out_dir` (Path), `view`, `sheet_times` (Numbers), `sheet_count`, `columns`, `size` (U64), `landmarks` (List), `lighting`, `clay`, `fur`, `quality`, `texture_size`, `apng` (Path), `apng_fps` (U64), `sequence` (Path) |
| `review_params()` | `motion_composite_cmds.rs` | `rate` (F64), `validators` (List), `min_severity`, `attribute`, `deform` (Json), `against` (Str), `top` (U64), `times` (Json), `views` (List), `critique` (Path), `out_dir` (Path), `images` (Bool), `size`, `max_px` (U64), `lighting`, `detail` (Str), `limit` (U64) |
| `image_params()` | `motion_frame_cmds.rs` | `images`, `out`, `out_dir`, `size`, `max_px`, `labels`, `legend`, `lighting`, `clay`, `fur`, `overlays`, `quality`, `texture_size`, `deform`, `focus`, `heading` |
| `thresholds_param()`, `span_params()`, `watch_params()`, `data_out_param()` | `motion_obs.rs` | `thresholds` (Json); `from`, `to`, `beat`; `landmarks`, `controls` (List), `frame` (Json); `data_out` (Path) |

Commands whose parameters come from a helper that is not in this table are marked in [Commands](#commands) with the helper's name. Their parameter lists are in the helper's source.

## Commands

The 189 commands are listed by the module that registers them. The parameter column gives each parameter's type in brackets; `*` marks a required one where the source text read for this document shows `req(`. A default is shown after `=` where the source shows one. `schema` prints the authoritative list with required flags and help text, and `commands` prints the summaries.

Where a row names a helper or a local parameter set without listing its names, the set is defined in the file given, and the row is not expanded here.

### Session and data (handlers.rs, 25)

| Command | Flags | Parameters |
|---|---|---|
| `generate` | stateful | `species`* [Str], `seed` [U64] =0, `out` [Path] |
| `inspect` | | `creature`* [Path], `section` [Enum: all, summary, traits, phenotype, development, anatomy, rig, material, animation, events, provenance] =all |
| `advance` | stateful | `creature`*, `ticks` [U64] =1, `out`, `allow_reorder` [Bool] |
| `event.apply` | stateful; one_of `input`, `events` | `creature`*, `input` [Path], `events` [Json], `allow_reorder` [Bool], `out` |
| `replay` | | `creature`*, `verify` [Bool], `geometry` [Bool], `out` |
| `rewind` | stateful | `creature`*, `tick`* [U64], `out` |
| `branch` | stateful | `creature`*, `label`* [Str], `at_tick` [U64], `out` |
| `compare` | | `a`* [Path], `b`* [Path] |
| `explain` | | `creature`*, `param`* [Str] |
| `timeline` | | `creature`* |
| `migrate` | stateful | `creature`*, `species`* [Str], `out` |
| `mesh.stats` | varying | `creature`*, `quality` [Enum low, medium, high] =medium, `art`, `record` [Bool], `out` |
| `mesh.head_cage` | | `creature`*, `quality` =medium, `out_dir`* [Path] |
| `mesh.sculpt` | | `creature`*, `quality` =medium |
| `anatomy.nodes` | | `creature`*, `node` [Str] |
| `provenance` | | `creature`* |
| `pose` | | `creature`*, `animation_params`, `clamp` [Bool] =true |
| `animation.info` | | `creature`* |
| `species.list` | varying | none |
| `species.validate` | | `species`* [Str], `probe_seeds` [U64] =6 |
| `cache` | varying, stateful | `clear` [Bool], `budget_mb` [U64] (0..65536) |
| `profile` | varying | `species`* [Str], `seeds` [Str] =1..8, `ticks` [U64] =0, `quality` =medium, `texture_size` [U64] =1024 |
| `view` | varying, stateful | `set` [Json] |
| `session.list` | varying | none |
| `session.drop` | varying, stateful | `handle`* [Str] |

### Rendering, live bindings and export (render_cmds.rs, 14)

| Command | Flags | Parameters |
|---|---|---|
| `render` | gpu, varying | `creature`*, `out`* [Path], `cage` [Bool] =false, `animation_params`, `render_params` |
| `render.sheet` | gpu, varying | `creature`*, `out`* [Path], `views` [List] =front,side,three-quarter,rear, `out_dir` [Path], `columns` [U64], `sheet_params` (not expanded here) |
| `render.compare` | gpu, varying | `creatures`* [List], `out`* [Path], `labels` [List], `views` [List] =three-quarter,side, `columns` [U64], `title` [Str], `animation_params`, further parameters in source |
| `render.stages` | gpu, varying | `creature`*, `out`* [Path], `ticks` [List], `columns` [U64], `animation_params`, `render_params_without(["tick"])` |
| `render.batch` | gpu, varying; one_of `out_dir`, `sheet` | `species`* [Str], `seeds`* [Str], `ticks` [U64] =0, `out_dir` [Path], `sheet` [Path], `columns` [U64], `shared_scale` [Bool] =true, `animation_params`, `render_params_without(["tick"])` |
| `export` | varying | `creature`*, `format` [Enum glb, bundle, dir] =glb, `out`* [Path], `quality` =medium, `texture_size` [U64] =1024, `fps` [F64] =30, `animations` [List], `stages` [Bool] =true, `screenshots` [Bool] =true, `art` |
| `import` | varying, stateful | `path`* [Path], `out` |
| `validate` | varying; one_of `creature`, `glb`, `package` | `creature` [Path], `glb` [Path], `package` [Path], `deep` [Bool] =true, `quality` =medium |
| `adapter` | gpu, varying | none |
| `live.open` | varying, stateful | `species`* [Path], `seed` [U64] =0, `name` [Str] =main, `events` [Path], `shaders` [Path], `art` [Path], `select` [Bool] =true, `replace` [Bool] |
| `live.poll` | varying, stateful | none |
| `live.close` | varying, stateful | `name`* [Str] |
| `live.log` | varying | `limit` [U64] =20 |
| `regress.screenshots` | gpu, varying | `dir`* [Path], `update` [Bool], `mean_tolerance` [F64] =4, `fraction_tolerance` [F64] =0.08, `size` [U64] =256 |

### Capture, reference and head form (capture_cmds.rs, reference_cmds.rs, headform_cmds.rs, critique_cmds.rs)

| Command | Flags | Parameters |
|---|---|---|
| `capture` | gpu, varying | `creature`*, `out` [Path], `views` [List], `passes` [List], `camera` [Path], `focus` [Str], `markers` [List], `labels` [Enum], `marker_filter` [Str], `hidden` [Enum], `fur`, `cage`, `sheet` [Bool], `width`, `height` [U64], `quality` [Enum], `texture_size` [U64], `tick` [U64], `art` |
| `locate` | gpu, varying | `creature`*, `view` [Str] =three-quarter-front, `camera` [Json], `x`* [U64], `y`* [U64], `focus` [Str], `width` [U64] =560, `height` [U64] =480, `quality` =medium, `texture_size` [U64] =1024, `tick` [U64], `art` |
| `reference.show` | | `creature` [Path], `out` [Path], `quality`, `texture_size`, `tick`, `reference` [Path] |
| `reference.fit` | | `creature`*, `reference`, `out` [Path], `landmarks` [Enum face, head, all] =face, `head_pose` [Bool] =false, `huber_px`, `fov_min`, `fov_max`, `prior_px`, `fov_prior`, `fov_sigma` [F64], `quality` =medium, `texture_size` [U64] =64, `tick`, `art` |
| `reference.compare` | gpu | `creature`*, `reference`, `camera` [Path], `out`* [Path], `views` [List] =front,profile,three-quarter, `fur` [Bool] =false, `tile` [U64] =560, `quality` =medium, `texture_size` [U64] =256, `tick`, `art` |
| `reference.measure` | | `out` [Path], `window`, `fold_deg`, plus the `shape` set (creature, quality, tick, art) |
| `reference.folds` | gpu | `out`* [Path], `view` [Enum front, profile, three-quarter] =three-quarter, `size` [U64] =1024, `texture_size` [U64] =64, `window`, `fold_deg`, plus `shape` |
| `reference.review` | gpu | `reference`, `out`* [Path], `tile` [U64] =480, `size` [U64] =1024, `texture_size` [U64] =256, `window`, `fold_deg`, plus `shape` |
| `critique` | gpu | `creature`*, `views` [List], `out` [Path], `observations` [Path], `visual`, `deformation` [Bool], `width`, `height` [U64], `quality`, `texture_size` [U64], `tick` [U64], `against` [Path], `against_view` [Str], `art` |

`shape` is a local helper in `headform_cmds.rs`; the `let v` list in that file gives creature, quality, tick, window, fold_deg and art.

### Design and authoring (design_cmds.rs, 15)

| Command | Flags | Parameters |
|---|---|---|
| `design.show` | | `creature`, `tick`, `art` |
| `design.parts` | | `creature`, `level` [Enum primary, secondary, tertiary], `class` [Str], `tick`, `art` |
| `design.part` | | `creature`, `part` [Str], `tick`, `art` |
| `design.relations` | | `creature`, `part` [Str], `tick`, `art` |
| `design.intent` | | `creature`, `tick`, `art` |
| `design.explain` | | `creature`, `part`* [Str], `param` [Str], `tick`, `art` |
| `design.diff` | | `a`* [Str], `b`* [Str], `creature` [Path], `art` |
| `profile.list` | | none |
| `profile.show` | | `profile`* [Str] |
| `library.list` | | none |
| `library.show` | | `module`* [Str] |
| `revise.preview` | stateful | `creature`, `ops`* [Json], `reason` [Str], `allow_identity_change` [List], `resolves` [List], `author` [Str], `author_kind` [Enum of three values, see `design_cmds.rs`] (default: the second), `measure` [Bool] =true, `quality` =low, `art` |
| `revise.apply` | stateful | as `revise.preview`, plus `out` [Path] |
| `revise.rollback` | stateful | `creature`, `to`* [Str], `reason`, `allow_identity_change`, `author`, `author_kind` (default: the second value), `measure` =true, `quality` =low, `out`, `art` |
| `revise.log` | | `creature` |

### Evaluation and quality control (eval_cmds.rs, eval_form_cmds.rs, 10)

| Command | Flags | Parameters |
|---|---|---|
| `eval.diagnostics` | gpu, varying | declared through the local `one(...)` wrapper; not expanded here |
| `eval.expressions` | gpu, varying | `one(...)`, not expanded here |
| `eval.motion` | gpu, varying | `animations` [List], and `one(...)` |
| `eval.development` | gpu, varying | `one(...)`, not expanded here |
| `eval.compare` | gpu, varying | `creatures`* [List], `labels` [List], `out`* [Path], `size`, `quality`, `art` |
| `eval.gallery` | gpu, varying | `species`* [Str], `seeds`* [Str], `ticks` [List], `histories` [List], `columns` [U64], `shared_scale` [Bool] =false, `out`, `size`, `quality`, `art` |
| `eval.all` | gpu, varying | `out_dir`* [Path], `seed` [U64] =42, `events_dir` [Path] =assets/gen/events, `size`, `quality`, `scale` [Enum full, small] =full, `art` |
| `qc` | varying | `creature`*, `quality`, `size`, `render` [Bool] =true, `art` |
| `eval.form` | | one_of `creature`, `fixture`; `creature`, `fixture`, `out`*, `quality`, `tick`, `label`, `camera`, `reference`, `baseline`, `size`, `view_size`, `silhouette_px`, `art` |
| `eval.form_compare` | | `dirs`* [List], `out`* [Path], `size` [U64] =512 |

### Graph and performance authoring (graph_cmds.rs, graph_cover_cmds.rs, graph_doc_cmds.rs, relate_cmds.rs, relate_author_cmds.rs, stage_cmds.rs)

| Command | Flags | Parameters |
|---|---|---|
| `graph.new` | | `id`* [Str], `name`, `defaults` [Json], `bind` [Bool] =false, `out` [Path], `dry` [Bool] =false, `creature_opt_params` |
| `graph.show` | | `graph_params`, `detail_params`, `sections` [List], `element` [Str], `full` [Bool] =false, `out` |
| `graph.overview` | | `graph_params`, `creature_opt_params`, `max_chars` [U64] =6000 |
| `graph.validate` | | `graph_params`, `creature_opt_params`, `templates` [Path], `realise` [Bool] =true, `limit` [U64] |
| `graph.revise.preview` | | `revise_params` (local, `graph_doc_cmds.rs`) |
| `graph.revise.apply` | varying | `revise_params`, `write_params` |
| `graph.rollback` | | `to` [Str], `author_params`, `graph_params`, `write_params` |
| `graph.log` | | `graph_params`, `limit` [U64] =20, `element` [Str] |
| `graph.branch.create` | | `graph_params`, `name`* [Str], `from` [Str], `write_params` |
| `graph.branch.adopt` | | `graph_params`, `name`* [Str], `write_params` |
| `graph.branch.list` | | `graph_params` |
| `graph.diff` | | `graph_params`, `a`* [Str], `b`* [Str], `relationship` [Str], `limit` [U64] =50 |
| `graph.schema` | | `definition` [Str], `full` [Bool] =false |
| `graph.vocabulary` | | `topics` [List] |
| `graph.coverage` | | `diagnose`, `text` [Bool], `filter` [Str], `limit`, `rows`, `findings_limit` [U64], `creature_req_params`, `graph_params` |
| `graph.reachability` | | `from` [Str], `synthesize` [Bool] =false, `limit` [U64], `creature_req_params`, `graph_params` |
| `graph.compat` | | `nodes` [List], `a`, `b` [Str], `templates` [Path], `limit` [U64], `creature_req_params`, `graph_params` |
| `graph.concurrency` | | `nodes`* [List], `templates` [Path], `limit` [U64], `creature_req_params`, `graph_params` |
| `graph.allow` | varying | `node` [Str], `posture`* [Str], `templates` [Path], `write_params`, `creature_req_params`, `graph_params`, `author_params` |
| `graph.capture_posture` | | `state`* [Str], `id`* [Str], `family`, `class` [Str], `margin_len` [F64] =0.05, `bridge_from` [Str], `out` [Path], `creature_req_params`, `graph_params` |
| `relate.synthesize` | | `graph`, `relationship`, `from`, `to`, `variant`, `out`, `baseline` (from `synth_params`, `graph_cmds.rs`) |
| `graph.postures` | gpu | `graph`*, `detail`, `limit`, `posture`, `out_dir`, `images`, `views`, `size`, `sheet`, `sheet_tile`, `quality`, `texture_size`, `fur`, `lighting` (from `posture_params`) |
| `graph.classify` | | `performance` and `branch`, `at`, `layers`, `limit` (from `classify_params`) |
| `relate.sweep` | gpu | `graph`*, `targets`*, `page_size`, `page`, `at`, `out_dir`*, `control`, `neutral`, `images`, `cut_strips`, `view`, `columns`, `size`, `quality`, `texture_size`, `fur`, `lighting`, plus `performance_params` |
| `relate.resolve` | | `graph_params`, `creature_req_params`, `state`* [Str], `target`* [Str], `bridge_from`, `prefer`, `variant` [Str], `style` set, `priority` [U64], `reaction` [Bool] =false, `analytic` [Bool] =false, `out`, `limit` |
| `relate.inspect` | | `graph_params`, `creature_req_params`, `render` set, `bridge` [Path], `relationship`, `state`, `to`, `variant`, `bridge_from` [Str], `style` set, `limit` [U64] |
| `relate.compare` | | `graph_params`, `creature_req_params`, `compare_params`, `a` [Str], `b`* [Str], `variant`, `style` set |
| `relate.variants` | | `graph_params`, `relationship`* [Str], `state`, `to`, `bridge_from` [Str] |
| `relate.try` | varying | `graph_params` (without revision), `creature_req_params`, `author_params`, `compare_params`, `render` set, `ops` [Json], `ops_file` [Path], `variant`, `style` set, `commit` [Bool] =false, `allow_regressions` [Bool] =false, `out`, `dry` [Bool] =false |
| `relate.adopt` | varying | `graph_params` (without revision), `creature_req_params`, `author_params`, `bridge`* [Path], `relationship`* [Str], `as` [Enum auto, patches, authored] =auto, `bridge_from` [Str], `write_params` |
| `relate.adapt` | varying | `graph_params` (without revision), `creature_req_params`, `author_params`, `write_params`, `apply` [Bool] =false |
| `stage.run` | | `run` set in `stage_cmds.rs` (not expanded here) |
| `stage.explain` | | `graph`, `state`, `node`, `request` |

### Repertoire, performer and demo (repertoire_cmds.rs, perform_cmds.rs, perform_demo.rs)

| Command | Flags | Parameters |
|---|---|---|
| `repertoire.show` | | `repertoire`* [Path], `creature` [Path], `tick` [U64], `art` |
| `repertoire.validate` | | `repertoire`*, `creature`, `tick`, `art` |
| `repertoire.pin` | stateful | `pin` set in `repertoire_cmds.rs` (not expanded here) |
| `repertoire.bake` | | `bake` set in `repertoire_cmds.rs` (not expanded here) |
| `perform.style` | stateful | `style` set in `perform_cmds.rs`, which includes `creature`, `tick`, `personality`, `condition`, `manner`, `dry`, `out` |
| `perform.plan` | | `plan` set in `perform_cmds.rs` (not expanded here) |
| `perform.run` | gpu | `run` set in `perform_cmds.rs`, with `performer_params` and `image_params` |
| `perform.demo` | gpu | `creature`, `tick`, `repertoire`*, `scene`, `object` [Str], `initial`, `personalities`, `other`, `species_other`, `seconds`, `out_dir`*, `art` |

### Behaviour and motion (behaviour_cmds.rs, 7)

| Command | Flags | Parameters |
|---|---|---|
| `react` | | `creature`*, `stimulus`* [Enum: stranger, owner, food, loud_noise, threat, play, touch, rest], `intensity` [F64] =1 |
| `personality` | | `creature`* |
| `animation.sample` | | `creature`*, `animation`* [Str], `emotion`, `emotion_intensity` [F64] =1, `fps` [F64] =30, `frames` [U64], `life` [Bool] =true, `art` |
| `motion.report` | | `creature`*, `animation`* [Str], `life` [Bool] =true, `liveness_seconds` [F64] =20, `liveness_fps` [F64] =120, `time`, `speed`, `turn`, `look_at`, `points_of_interest`, `emotion`, `emotion_intensity` (from `animation_params`), `art` |
| `art.show` | varying | `art` [Str] |
| `art.set` | varying, stateful | `art`* [Str] |
| `breed` | stateful | `a`* [Path], `b`* [Path], `seed`* [U64], `out` |

### Motion (motion_*.rs, 42 commands)

The motion commands take the performance document and its revisions as described in the motion authoring documents. Parameter names are listed where the source text read for this document shows them.

| Command | Flags | Parameters |
|---|---|---|
| `motion.new` | stateful; one_of `id`, `performance` | `new_params`: `id`, `name`, `intent`, `beats`, `performance`, `looping`, `fps`, `snap`, `scene`, `style`, `start`, `seed`, `requires`, `bind` |
| `motion.show` | | `show` set (`motion_cmds.rs`) |
| `motion.validate` | one_of `performance`, `template` | `performance`, `template`, `branch`, `revision` |
| `motion.diff` | | `performance`* [Path], `a`* [Str], `b`* [Str], `limit` [U64] |
| `motion.instantiate` | stateful | `template`* [Path], `values` [Json], `targets` [Json], `id` [Str], `dry` [Bool] =false, `out` [Path] |
| `motion.bake` | | `bake` set (`motion_bake_cmds.rs`) |
| `motion.bench` | varying | `bench` set (`motion_bake_cmds.rs`) |
| `motion.migrate` | stateful | `mig` set (`motion_bake_cmds.rs`) |
| `motion.collide` | | `d` set (`motion_collide_cmds.rs`) |
| `motion.compare` | gpu | `cmp` set (`motion_compare_cmds.rs`) |
| `motion.variations` | gpu, stateful | `var` set (`motion_compare_cmds.rs`) |
| `motion.retarget` | gpu, stateful | `ret` set (`motion_compare_cmds.rs`) |
| `motion.review` | gpu | `review_params` |
| `motion.iterate` | gpu, stateful | `iter` set (`motion_composite_cmds.rs`) |
| `motion.batch` | gpu | `batch` set (`motion_composite_cmds.rs`) |
| `motion.contacts` | | `contacts_p` set (`motion_contact_cmds.rs`) |
| `motion.plan` | | `plan_p` set (`motion_contact_cmds.rs`) |
| `motion.silhouette` | gpu | `sil` set (`motion_contact_cmds.rs`) |
| `motion.deformation` | gpu | `def_p` set (`motion_contact_cmds.rs`) |
| `motion.critique.package` | gpu | `pk` set (`motion_critique_cmds.rs`) |
| `motion.critique.observe` | stateful | `obs` set (`motion_critique_cmds.rs`) |
| `motion.critique.recheck` | stateful | `rc` set (`motion_critique_cmds.rs`) |
| `motion.critique.list` | | `ls` set (`motion_critique_cmds.rs`) |
| `motion.diagnose` | | `d` set (`motion_diag_cmds.rs`) |
| `motion.capture` | gpu | `c` set (`motion_diag_cmds.rs`) |
| `motion.frame` | gpu; one_of `at`, `sequence` | `image_params` (`motion_frame_cmds.rs`) and the frame parameters in `params` |
| `motion.trails` | gpu | `trails` set (`motion_observe_cmds.rs`) |
| `motion.timeline` | | `timeline_p` set (`motion_observe_cmds.rs`) |
| `motion.derivatives` | | `deriv` set (`motion_observe_cmds.rs`) |
| `motion.curves` | | `curves` set (`motion_observe_cmds.rs`) |
| `motion.rhythm` | | `rhy` set (`motion_observe_cmds.rs`) |
| `motion.pose_diff` | | `pd` set (`motion_observe_cmds.rs`) |
| `motion.revise.preview` | | `revise_params(false)` (`motion_revise_cmds.rs`): `quality`, `ops`, `ops_file`, `reason`, `addresses`, `author`, `author_kind`, `expected_head`, `detail`, `quick`, `thresholds`, `rate`, `out_dir`, `images`, `times`, `views`, `size` |
| `motion.revise.apply` | stateful | `revise_params(true)` |
| `motion.rollback` | stateful | `rollback` set (`motion_revise_cmds.rs`) |
| `motion.log` | | `log` set (`motion_revise_cmds.rs`) |
| `motion.branch.create` | stateful | `create` set (`motion_revise_cmds.rs`) |
| `motion.branch.adopt` | stateful | `adopt_p` set (`motion_revise_cmds.rs`) |
| `motion.branch.list` | | `perf_only()` (`motion_revise_cmds.rs`) |
| `motion.explain` | | `explain` set (`motion_revise_cmds.rs`) |
| `motion.expand` | | `expand` set (`motion_revise_cmds.rs`) |
| `motion.sheet` | gpu | `sheet` set (`motion_sheet_cmds.rs`): `size`, `times`, `step`, `from`, `to`, `beat`, `views`, `fit`, `pass`, `columns`, `layout` |
| `motion.onion` | gpu; one_of `times`, `at`, `between` | `onion` set (`motion_sheet_cmds.rs`) |
| `motion.vocabulary` | | `params`: `topics` [List], `contains` [Str] |

### Deformation (deform_cmds.rs, 14)

| Command | Flags | Parameters |
|---|---|---|
| `deform.new` | stateful | `id`, `name`, `elements`, `budget`, `creature`, `tick`, `quality`, `bind`, `art`, `dry`, `out` |
| `deform.recommend` | stateful | `recommend_params` (not expanded here) |
| `deform.show` | | `show_params` (not expanded here) |
| `deform.revise.preview` | | `revise_params(false)`: `deform` (Path), `branch`, `creature`, `tick`, `quality`, `quick`, `ops`, `ops_file`, `reason`, `addresses`, `author`, `author_kind`, `expected_head`, `bands`, `intersections`, `scope`, `art` |
| `deform.revise.apply` | stateful | `revise_params(true)`: as above with `revision` removed, plus `dry`, `out` |
| `deform.rollback` | stateful | `rollback_params` (not expanded here) |
| `deform.log` | | `log_params` (not expanded here) |
| `deform.branch.create` | stateful | `deform`, `name`, `from` |
| `deform.branch.adopt` | stateful | `branch_adopt_params` (not expanded here) |
| `deform.branch.list` | | `deform`* [Path] |
| `deform.poseset` | | `poseset_params` (not expanded here) |
| `deform.validate` | | `validate_params` (not expanded here) |
| `deform.fit` | | `fit_params` (not expanded here) |
| `deform.inspect` | gpu | `inspect_params` (not expanded here) |

### Sweeps and search (sweep_cmds.rs, 2)

| Command | Flags | Parameters |
|---|---|---|
| `revise.sweep` | gpu | `creature`, `tick`, `part`* [Str], `param`* [Str], `values`* [Numbers], `mode` [Enum], `view`, `focus` [Str], `passes` [List], `out` [Path], `allow_identity_change` [List], `width`, `height` [U64], `quality`, `texture_size` [U64], `art` |
| `design.search` | | `creature`, `query`* [Str], `limit` [U64], `tick`, `art` |

### Program-level commands (mod.rs and demo.rs, 3)

| Command | Flags | Parameters |
|---|---|---|
| `commands` | | none. Lists every command with `name`, `cli`, `summary`, `needs_gpu`, `deterministic`, `stateful`. |
| `schema` | | `command` [Str], `art` [Str] |
| `demo` | gpu, varying | `out` [Path] =artifacts/demo, `seed` [U64] =42, `events_dir` [Path] =assets/gen/events, `species_file` [Path] =assets/gen/species/quadruped.json, `size` [U64] =768, `reference` [Bool] =true |

### Count

The count of 189 comes from two sources. `CommandSpec::new(` occurs 188 times in `src/commands/` (the `grep -rc` total over the command modules, including the two in `mod.rs`). `demo.rs` builds its spec with a `CommandSpec {` literal, which adds one. The 34 `all.extend(...)` calls and three `all.push(...)` calls in `registry()` are the same set, grouped by source.

## Caches

Two layers of cache exist.

### Derived artifacts: `synth::Synthesizer`

`Synthesizer::default()` is `Synthesizer::new(512 << 20)`: a 512 MiB budget. `Synthesizer::new` splits it three ways: geometry gets half, textures three eighths, clips one eighth. Each of the three is a `cache::Lru`.

`Lru<V>` (cache.rs) is keyed by string. Each entry records an approximate byte size. `insert` evicts the least recently used entries until the new value fits; a value larger than the whole budget is returned but not retained. `get` counts hits and misses. `CacheStats` reports `entries`, `bytes`, `budget_bytes`, `hits`, `misses` and `evictions`. `set_budget` shrinks the cache at once when the budget falls.

Keys are content keys:

- Geometry is keyed by `geometry_for(graph, quality, design_key)`, where the design key is `levels|head label|profile hash`.
- Textures are keyed by `geometry_key|material hash|mark hash|surface hash|texture_size`, or `geometry_key|unbaked` when baking is off.

A key changes when any input changes, so a cached value cannot be stale. `cache` (handlers.rs) shows these statistics per class. Its `budget_mb` parameter sets the total in MiB, 0 to 65536, and `clear` drops every entry.

### Session caches

Caps are fixed constants or literals in `session.rs`:

| Cache | Cap | Eviction |
|---|---|---|
| Automatic creature snapshots (`mem:` handles) | `MAX_AUTO_SNAPSHOTS` = 512 | Least recently used by `last_used`. |
| Articulations, keyed by geometry key | `MAX_ARTICULATIONS` = 16 | When full, the first key in map order is removed. This is not least-recently-used. |
| Deformers, keyed by geometry key and spec hash | `MAX_DEFORMERS` = 4 | Oldest first; a hit moves the entry to the end. |
| Compiled performances | `MAX_COMPILED` = 6 | Oldest first; `compiled_get` moves a hit to the end. |
| Sample sets, keyed by compile key, range and step | 4 (literal in `samples_put`) | Oldest first; `samples_get` moves a hit to the end. |

`ONTOGEN_BAKE_STATS`, when set, makes `synthesize` print bake statistics to stderr.

## Hot reloading

Live bindings let a creature follow its source files. `live.open` binds `live:<name>` to a species file and optionally an events file, an art direction file and a shader directory. The name may contain letters, digits, `-` and `_`; anything else is `live.name`. Opening a name that is already bound is `live.name_in_use` unless `replace` is passed. `live.close` removes the binding and its creature, and stops watching files no other binding uses. `live.log` returns the reload log, which keeps the latest `MAX_LOG` = 500 events.

Everything in `live.open` is validated first: the species, the events, the art direction and the shaders. The session, the view state and the watch list change only when the whole open succeeds.

### Detection

A binding's files are its species file, its events file and its art direction file. A `notify` recommended watcher is created on first watch. It sends a wake-up on each file-system event, watching the parent directory of each file non-recursively. The wake-up is only a hint. `live_poll` reads every watched file and compares its content hash with the hash last applied to each binding. A binding is dirty when any of its files differs. A watcher that cannot be created or registered only loses the hint; the content comparison still detects changes.

### Reload steps

`poll_binding` (reload.rs) does the following for a dirty binding:

1. Read the current species, events and art files together.
2. Validate them. An events file that is empty or only whitespace is `live.events_empty`. An art direction must parse and pass `validate_art`.
3. Stage: regenerate the creature from its seed and events into a staging copy. Nothing live has changed yet.
4. Swap: replace the working creature and the last-known-good definition, together, once.
5. Report one `ReloadEvent` for the binding.

A rejected reload (`status: rejected`) keeps the previous creature, and the files are not marked applied, so the binding is retried when any of its files changes again. A rejection is reported only when the set of (file, hash) pairs differs from the one last reported, which is kept in `last_rejection`. A file that cannot be read gives one `missing` event, keeps the last good creature, and marks the binding out of sync until it is readable again.

`ReloadKind` has five values: `Species`, `Events`, `Art`, `Both` (more than one file of one binding changed together) and `Shader`. `ReloadStatus` has three: `Applied`, `Rejected` and `Missing`.

### Art direction

An art direction restyles and does not change who the creature is. A change of the art file alone produces `kind: art`. The reload regenerates anatomy, mesh, rig, skin, clips and textures under the new art direction, and the genome, development state and phenotype are unchanged. On a swap the art direction becomes the session's art direction. Its errors are `art.parse` and `art.invalid`, and `live.open` fails the whole open when the file is bad.

### Shaders

`live_shaders(dir)` reads every built-in shader file name from the directory, checks the WGSL without a GPU (`validate_wgsl`), and on success reloads the renderer's shaders and records them as watched. A failure is `shader.compile_failed` and changes nothing.

### Poll output

`live.poll` returns `reloads` (one per binding per poll, plus one for the shader directory when it changed), `bindings` (each with `handle`, `in_sync`, `species_path`, `events_path`, `last_error`, `missing_files`), `creatures`, `view`, and `view_preserved`.

After a reload, `reconcile_view` keeps view state valid. A `timeline_tick` beyond the creature's tick is clamped, a `selection` that no longer names a node or bone is cleared, and a `compare_with` that no longer resolves is cleared. Each change is listed in `view_adjustments`. `view_preserved` is true when there were none.

Saved creature files are never affected by hot reloading. They inline their species definition and change only through `migrate`.

## Dependency graph and synthesis

`depgraph::Resource` has 24 variants: 10 sources and 14 derived. `Resource::inputs()` gives each derived resource's inputs, and `invalidated_by(changed)` returns the derived resources that transitively depend on any changed resource, in the order of `Resource::ALL`.

| Derived resource | Inputs |
|---|---|
| `Genome` | `GeneticsRules` |
| `DevelopmentState` | `DevelopmentRules`, `Genome`, `EventLog` |
| `Phenotype` | `PhenotypeRules`, `Genome`, `DevelopmentState` |
| `Anatomy` | `BodyPlan`, `ArtDirection`, `Phenotype`, `DevelopmentState` |
| `Mesh` | `Anatomy`, `MeshParams` |
| `Rig` | `Anatomy` |
| `SkinWeights` | `Mesh`, `Rig` |
| `AnimationParams` | `AnimationRules`, `Phenotype`, `DevelopmentState` |
| `AnimationClips` | `AnimationParams`, `Rig` |
| `MaterialDescriptor` | `MaterialRules`, `Genome`, `Phenotype`, `DevelopmentState` |
| `Textures` | `MaterialDescriptor`, `Mesh`, `Anatomy` |
| `GpuGeometry` | `Mesh`, `SkinWeights` |
| `GpuTextures` | `Textures` |
| `RenderPipelines` | `ShaderSource` |

`Resource::is_canonical` is true for `Genome`, `DevelopmentState`, `Phenotype` and `MaterialDescriptor`.

`classify_species_change(old, new)` returns a `SpeciesChange` with a `Compatibility` class. The variants are `Identical`, `Identity`, `Presentation`, `Semantics` and `Topology`. `SpeciesChange` carries `revision_changed`, which is set when the species `revision` changes.

`synth::Synthesizer::synthesize(doc, opts)` runs the stages in this order: anatomy and design (`designed`), then geometry (cached), then textures (cached), and then clips and poses on request. Each stage's key comes from its inputs, so a cosmetic event re-bakes textures and reuses the mesh.

`annotate.rs` provides the marker layer used by `capture`. `Scene::markers` computes marker sets from a posed creature's semantic pass. `place_labels` lays out the labels, in one of three `LabelMode` values (`Full`, `Short`, `Codes`). `draw_overlay` paints them on the render.

## Evaluation

`evaluation/mod.rs` evaluates a head's form from positions and triangles tagged by part (skin, neck, eye, ear, other head part, body). It draws fixed views with a CPU rasteriser (`raster`), so the same input gives the same numbers on every machine. The measures are in head widths in the head frame of `headform`. Its families are:

| Module | Measures |
|---|---|
| `defects` | Degenerate faces, slivers, non-manifold edges and vertices, unexpected boundaries, inconsistent winding, self-crossings, skin inside an eyeball. |
| `sharpness` | Whether the skin is one shell, and undeclared sharp features. |
| `enclosure` | How each eyeball sits in the skin: aperture, proud depth, margin gap, collar and ring measures. |
| `junctions` | The valley between named regions (`default_junctions`, `JunctionSpec`). |
| `silhouette` | Outline structure per view. |
| `depth` | Forward order of features, and relief profiles. |
| `sheet` | Diagnostic sheet images. |
| `thresholds` | The table of bands (`THRESHOLDS`, `lookup`). Every gated number is a row of this table. |
| `fixture` | Calibration fixtures. |

The `eval.form` command (`eval_form_cmds.rs`) builds the input from a creature or a fixture and calls this module. `eval.form_compare` lays several outputs side by side.

## Critique

`critique/mod.rs` is a deterministic critique of a creature, described in its module docs as: mesh and part table to `MeshAnalysis`; silhouette and semantic renders to `ViewMeasure`; a skinned pose set to `PoseResult`; both sets pass through validators to `Finding`s and a `CritiqueReport`. External observations are kept in a separate list. An issue id is a hash of the validator id and subject, so it does not depend on the order findings are produced in.

The entry points are:

- `prepare(mesh, who, design)` builds a `Prepared` value from the mesh, with the part table and profile. Without a design, the design is stood up from the part table (`design_from_parts`).
- `measure_views` and `render_views` (`visual`) produce `ViewMeasure`s from silhouette and semantic images.
- `measure_poses` (`deform`) produces `PoseResult`s over the pose set.
- `assemble(prepared, views, poses)` returns the `CritiqueReport` and pose summaries.
- `observe_json(report, design, value)` appends external observations.

The `critique` command (`critique_cmds.rs`) calls these in that order. Its `against` parameter is a reference image; the command writes side-by-side sheets and does not judge the image.

## Quality control

`qc::run(session, doc, opts)` returns a `QcReport` for one creature. Each of the five groups has hard constraints (pass or fail; a failure is a defect) and heuristics (numbers with an acceptable range, flagged `warn` outside it, never used to reject). QC measures the creature. It never regenerates or repairs it, and it names the node, animation or emotion at fault in `subjects`. The visual group needs a renderer and reports `skipped` without one. The `qc` command (`eval_cmds.rs`) calls `qc::run`.

## Source files

Paths are relative to the repository root, `docs2/`.

- `crates/thrum-gen-runtime/src/lib.rs`: module list and re-exports.
- `crates/thrum-gen-runtime/src/session.rs`: `Session`, handles, art and species lookup, caches with their caps, renderer.
- `crates/thrum-gen-runtime/src/commands/mod.rs`: `CommandSpec`, `ParamSpec`, `Ty`, `registry`, `execute`, `run`, `serve`, `Params`, schema.
- `crates/thrum-gen-runtime/src/commands/handlers.rs`: the session and data commands, with `creature_param`, `out_param`, `animation_params`.
- `crates/thrum-gen-runtime/src/commands/*_cmds.rs`: one file per command family, each with a `specs()` function.
- `crates/thrum-gen-runtime/src/cache.rs`: `Lru`, `CacheStats`.
- `crates/thrum-gen-runtime/src/synth.rs`: `Synthesizer`, `Artifacts`, the three caches and their keys.
- `crates/thrum-gen-runtime/src/depgraph.rs`: `Resource`, `invalidated_by`, `Compatibility`, `classify_species_change`.
- `crates/thrum-gen-runtime/src/reload.rs`: `LiveSet`, `LiveOpen`, `live_open`, `live_close`, `live_shaders`, `live_poll`, `poll_binding`, `reconcile_view`.
- `crates/thrum-gen-runtime/src/creature.rs`: canonical operations on `CreatureDocument`.
- `crates/thrum-gen-runtime/src/design.rs`: profiles, `default_profile_dirs`, the revision log and the designed compile.
- `crates/thrum-gen-runtime/src/annotate.rs`: `Scene`, `LabelMode`, `place_labels`, `draw_overlay`.
- `crates/thrum-gen-runtime/src/evaluation/`: `mod.rs` and the measure modules, with `thresholds.rs`.
- `crates/thrum-gen-runtime/src/critique/`: `mod.rs`, `visual.rs`, `deform.rs`, `validators.rs`, `design.rs`.
- `crates/thrum-gen-runtime/src/qc.rs`: `run`, `QcReport`, `QcOptions`.
- `crates/thrum-gen-runtime/src/demo.rs`: the end-to-end scenario and its `spec()`.
- `crates/thrum-gen-runtime/Cargo.toml`: dependencies on the other `thrum-gen-*` crates.

## Wired into Thrum

Measured with the grep the brief specifies, `grep -rn "thrum_gen_runtime\|thrum-gen-runtime" crates --include=*.rs --include=*.toml`, three hits fall outside `crates/thrum-gen-*`:

- `crates/thrum-tools/Cargo.toml:22`: `thrum-gen-runtime.workspace = true`.
- `crates/thrum-tools/src/tools_gen.rs:1`: a doc comment naming the runtime.
- `crates/thrum-tools/src/tools_gen.rs:11`: `use thrum_gen_runtime::{execute, CommandRequest, Session as GenSession};`.

Three more `thrum-gen-*` crates depend on the runtime (`thrum-gen-cli`, `thrum-gen-mesh`, `thrum-gen-studio`). They are excluded here by the rule in the brief.

**(a) What the `gen` tool family calls.** `tools_gen.rs` holds one runtime session per Thrum session.

- Session calls: `GenSession::new("thrum")` (line 24), then `species_dirs` set to `<root>/assets/gen/species` (line 25) and `art_dirs` set to `<root>/assets/gen/art` (line 26). `dispatch` builds a `CommandRequest { id: Value::Null, command, params }` (line 47) and calls `execute(state.runtime(root), request)` (line 48). The `gen.reset` tool drops the session (line 346, `s.generator.reset()`).
- Command names sent. Each tool sends one command name, except `gen.command`, which sends the caller's name:
  - `schema` (line 254, `gen.schema`)
  - the name given by the caller (line 261, `gen.command`)
  - `generate` (line 268, `gen.generate`)
  - `inspect` (line 275, `gen.inspect`)
  - `explain` (line 282, `gen.explain`)
  - `timeline` (line 289, `gen.timeline`)
  - `compare` (line 296, `gen.compare`)
  - `replay` (line 303, `gen.replay`)
  - `rewind` (line 310, `gen.rewind`)
  - `branch` (line 317, `gen.branch`)
  - `advance` (line 324, `gen.advance`)
  - `event.apply` (line 331, `gen.event_append`)
  - `species.list` (line 338, `gen.species_list`)

  Paths are resolved in `resolve_paths` before the call: `creature`, `a`, `b` and `input` against the root, and `out` and `out_dir` against the output directory. `mem:` and `live:` handles pass through.

**(b) What Thrum reaches only through runtime commands.** The `gen` tools get everything from other gen crates as JSON results of runtime commands. `thrum-tools` names no other gen crate's API for these tools. The only direct use of another gen crate in `thrum-tools` is `thrum_gen_core::TextureImage` at `crates/thrum-tools/src/view.rs:62`, a type used to convert baked textures for rendering. `thrum-tools/Cargo.toml` also declares `thrum-gen` (line 19) and `thrum-gen-bridge` (line 20), but no `thrum_gen::` or `thrum_gen_bridge` path appears in `thrum-tools/src`.

Confirmed by that grep and by a search of `thrum-tools/src` for `execute` and `CommandRequest`: `thrum-gen-runtime` is the only gen crate `thrum-tools` depends on to run commands.
