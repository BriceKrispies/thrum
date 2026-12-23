# CLI, studio and the demonstration mind

Three crates sit on top of the generator's command layer. None of them holds creature logic of its own.

| Crate | Builds | What it is |
|---|---|---|
| `crates/thrum-gen-cli` | the binary `thrum-gen` | A command-line front end. Its subcommands are generated from the command registry of `thrum-gen-runtime`. |
| `crates/thrum-gen-studio` | the binary `thrum-gen-studio` | An interactive desktop editor and inspector for creatures, built on egui and wgpu. |
| `crates/thrum-gen-mind-demo` | a library | A small, deterministic creature mind that reads percepts and writes intentions. It is used by the runtime's performance commands. |

## The command-line binary

`crates/thrum-gen-cli/Cargo.toml` declares the binary `thrum-gen` with `src/main.rs` as its source. The crate has one feature, `tracy`, which passes through to `thrum-gen-core`.

`main.rs` says that the binary contains no creature logic. It builds a clap command tree from `thrum_gen_runtime::registry()`, parses the arguments, and runs the chosen command through the same `execute` function that the long-running service uses. The clap root command is declared with the name `ontogen`, so its usage and help text print `ontogen`; the installed binary is `thrum-gen`.

### Output contract

The header comment of `main.rs` states the contract:

* Standard output carries JSON only: the command's `result` object by default, or with `--json` the full response envelope (`id`, `ok`, `command`, `result` or `error`, `meta`).
* `--compact` prints JSON on one line.
* Human-readable diagnostics go to standard error. Without `--json`, a failed command also prints its error as one line of JSON (`{"error": {...}}`) after the readable line.

| Exit status | Meaning |
|---|---|
| 0 | Success |
| 1 | The command failed |
| 2 | Usage error: unknown command, or missing arguments |
| 3 | The command succeeded, but its result reports a failed check (`valid`, `passed` or `verified` is false) |

`thrum-gen serve` returns 0 when the stream ends normally and 1 on an I/O error.

### Subcommand structure

`build_cli` adds two global flags, `--json` and `--compact`, and one subcommand per top-level group of the registry. Each dotted command name becomes nested subcommands, one level per dot: `event.apply` is `thrum-gen event apply`, and `deform.revise.preview` is `thrum-gen deform revise preview`. A command that also has sub-commands keeps its own arguments and conflicts with them only when a subcommand is given (`args_conflicts_with_subcommands`).

Each parameter of a command becomes a long flag whose name has underscores replaced by hyphens (`texture_size` is `--texture-size`). The flag's value kind comes from the parameter's type:

| Parameter type | Flag form |
|---|---|
| `Bool` | `--flag` means true; `--flag false` is also accepted. The values are `true`, `false`, `yes`, `no`, `1`, `0`. |
| `U64` | `--flag N` |
| `F64` | `--flag NUMBER` |
| `Path` | `--flag PATH` |
| `Json` | `--flag JSON` |
| `List` | `--flag A,B,...` or a JSON array |
| `Numbers` | `--flag X,Y,...` or a JSON array |
| `Str` | `--flag VALUE` |
| `Enum` | `--flag VALUE`, with the allowed values listed in the help |

Only numeric parameters accept a value that starts with `-` (for example `--yaw -30`). Each parameter's help shows its default when it has one, and the command's `returns` description is printed as `Result:` in its help. A name that does not match a dotted command is also tried with underscores read as dots.

`serve` is defined by `main.rs` itself, not by the registry. It runs newline-delimited JSON requests over standard input and output, and takes two options:

| Flag | Meaning |
|---|---|
| `--transport stdio` | The transport. `stdio` is the only accepted value, and it is the default. |
| `--species-dir PATH` | An extra directory searched for species definitions. It is added in front of the session's list. |

### Top-level groups

The registry is declared in `crates/thrum-gen-runtime/src/commands/mod.rs` (`registry()`). A grep for `CommandSpec::new(` across `crates/thrum-gen-runtime/src` in this session finds 188 command declarations, and `demo` is a further command built as a struct literal in `src/demo.rs`. The top-level groups, with the number of commands under each (a group name with no count is a single command), are:

`adapter`, `advance`, `anatomy`, `animation` (2), `art` (2), `articulation` (2), `branch`, `breed`, `cache`, `capture`, `commands`, `compare`, `critique`, `deform` (14), `design` (8), `eval` (9), `event`, `explain`, `export`, `generate`, `graph` (22), `import`, `inspect`, `library` (2), `live` (4), `locate`, `mesh` (3), `migrate`, `motion` (45), `perform` (4), `personality`, `pose` (4), `profile` (3), `provenance`, `qc`, `react`, `reference` (6), `regress`, `relate` (9), `render` (5), `repertoire` (4), `replay`, `revise` (5), `rewind`, `schema`, `session` (2), `species` (2), `stage` (2), `timeline`, `validate`, `view`, and `demo`.

Those are 51 groups from the registry names, plus `demo`, plus `serve` from `main.rs`. The list is the registry's output, so it follows the code; `thrum-gen schema` describes every command in full, as the long help says.

## The studio

`crates/thrum-gen-studio` builds the binary `thrum-gen-studio`. Its dependencies are `thrum-gen-core`, `thrum-gen-runtime`, `thrum-gen-render`, `winit`, `egui`, `egui-wgpu`, `egui-winit` and `wgpu`, and like the CLI it has a `tracy` feature. The studio is a window onto the libraries: every change goes through the runtime (`thrum_gen_runtime::run` or a `Session` method), and every picture comes from `thrum_gen_render`.

### Command-line options

The options are parsed by hand in `src/args.rs`. Both `--flag value` and `--flag=value` are accepted.

| Option | Meaning |
|---|---|
| `--species <name\|path>` | The species to generate from: a name, or the path to a species `.json` file |
| `--seed <n>` | The genesis seed for `--species` |
| `--creature <file>` | Open a creature document |
| `--live <species.json>` | Open a live creature bound to a species file, with hot reload |
| `--events <file>` | An event file watched together with `--live` |
| `--shaders <dir>` | Watch a directory of WGSL shaders |
| `--width <px>`, `--height <px>` | The initial window size |
| `--state <file>` | The editor-state file. The default is `.ontogen-cache/studio-state.json`. |
| `--screenshot <png>` | Capture the whole window to a PNG and exit with status 0 |
| `--exit-after <frames>` | The frames to draw before `--screenshot` captures. The default is 3. |
| `--supervise` | Run as a supervisor that starts the studio again on a restart request |
| `--help` | Print the help text |

An unknown option is `cli.unknown_flag`, a missing value is `cli.missing_value`, and a number that does not parse is `cli.invalid_value`. All three exit with status 2.

### Supervised restart

The studio can be run under `--supervise` (`src/supervisor.rs`). The supervisor copies the executable to a shadow file, runs the copy as the child, and starts it again when it asks for a restart. Restart is exit status 75 (`RESTART_STATUS`, which is `EX_TEMPFAIL`), requested by the Restart button or F5. The decision (`decide`) is:

* 75 always restarts.
* 0 always ends, because the window was closed on purpose.
* Any other status ends, unless the executable file changed since the child started, in which case the new build is tried.

The supervisor marks its copy with the environment variable `ONTOGEN_STUDIO_ORIGINAL`, which holds the path of the original executable. Stale copies named `thrum-gen-studio-supervisor-*` are removed when a supervisor starts. If the copy fails, the supervisor runs in place and rebuilds need the studio closed.

### Window layout and panels

`src/ui/mod.rs` lays out the window. The toolbar is across the top, a bottom panel below the viewport, a left and a right side panel (each in its own scroll area), and the 3D viewport fills the centre.

The toolbar has the **Restart (F5)** button, a line with the creature's id, tick and stage, the adapter name and frames per second, the last logged failure, and a warning when a hot reload was rejected. The F5 key itself is handled in the same module.

The left side panel (`src/ui/left.rs`) has seven sections. The default open state is shown in brackets.

| Section | Contents |
|---|---|
| Seed and species [open] | The species name or a species path, the seed, and the fields for opening a live creature (species file, events file, shaders directory) |
| Creature overview [open] | The summary of the current creature |
| Anatomical graph [open] | A tree of anatomy nodes; selecting one shows its segments, joints and anchors |
| Genetic traits | The traits with their values, ranges and categories |
| Developmental state | The temporary, persistent and permanent state of development |
| Mesh and rig debug | The pass and quality choices for the mesh, the mesh statistics, findings and the cache |
| Material | The material's marks |

The right side panel (`src/ui/right.rs`) has six sections:

| Section | Contents |
|---|---|
| Event timeline [open] | The events in order. Choosing a tick shows a rewound copy of the creature, without changing the creature itself. Each event shows its parameters and the changes it made. |
| Event creation and editing | Fields for each event type (for example ticks, duration, injury, behaviour, colour), the event JSON as an editable text, and a branch label |
| Animation [open] | The clip, the time and the turn; expression and emotion for the expression clip; the gait |
| Camera and lighting [open] | Field of view, the lighting preset and the background. The viewport hint says left-drag orbits, right or middle drag pans, the wheel zooms, and double-click frames the creature. Ctrl with left-drag moves the look-at target. |
| Comparison | Choose another branch, or none, to show two creatures side by side |
| Export | Write a GLB file, a package directory or a package ZIP. Each button calls the runtime's `export` command with `format` set to `glb`, `dir` or `bundle`. |

The bottom panel (`src/ui/bottom.rs`) has three tabs:

| Tab | Contents |
|---|---|
| Variation gallery (default) | Thumbnails of generated variants over a seed range, with the species and the count |
| Validation and diagnostics | The command log, newest first, with each failure's command, code, subjects, hint and diagnostics |
| Hot reload | The files being watched, the reloads, their compatibility, and what each reload changed or invalidated |

The viewport (`src/ui/viewport.rs`) paints the offscreen 3D render as an egui texture. `host.rs` passes the texture id in each frame (`UiIo::viewport_texture`), and the render itself comes from `thrum_gen_render` through `gfx.rs`.

### What the studio calls

The studio does not compute creature state itself. Its actions call runtime commands through the runtime `Session`: for example `generate` and `advance` to build each gallery thumbnail (`src/state.rs`, `render_thumb`, around line 908), and `export` for the export panel (`src/state.rs:601-604`). The `render` command reproduces the current view for images (`render_params`, `src/state.rs:608`).

Screenshots: with `--screenshot`, the studio draws `--exit-after` frames, writes the whole window as a PNG, and exits with status 0. Errors writing the file are reported on standard error.

## The demonstration mind

`crates/thrum-gen-mind-demo` is the demonstration mind described in its crate header. It is small and fully deterministic. It reads `Percept` values (scene facts and performer events) and writes `Intention` values, from `thrum-gen-intent`. Its only workspace dependency is `thrum-gen-intent` (with `serde`), so it cannot name a capability, a channel, a clip, a beat, a bone or a duration.

### Drives and parameters

The mind has three drives, each between 0 and 1: curiosity, fear and fatigue. Personality enters only as the mind's own parameters, `MindConfig`:

| Field | Meaning |
|---|---|
| `boldness` | Lowers the initial fear (`fear = 0.4 * (1 - boldness)`) and raises the fear that a movement adds, when it is low |
| `curiosity` | Raises curiosity when the object appears |
| `calm` | Speeds the decay of fear |
| `object` | The name of the scene object the mind watches |

Out-of-range parameters are clamped, and non-finite ones count as 0.5. `MindConfig` rejects unknown fields when it is deserialised.

### Modes

`Mode` is one of `Watch`, `Investigate`, `Alarmed` and `Settled`. A step runs in three parts: facts about the object, then decay of the drives, then the mode rules, which react first to what the body reported (`PerformerEvent::Finished` and `Unserved`), then to an alarm, then to curiosity.

* A movement of the watched object raises fear. If fear is at least 0.3 and the mind is in `Watch` or `Investigate`, it enters `Alarmed` and emits a chain `startle`, then `retreat` (preempts hard), then `look`, then `rest`. The ids are `m1` to `m4` in emission order.
* In `Watch`, once the object has been seen and curiosity exceeds fear by at least 0.2, it enters `Investigate` and emits `investigate`, followed by `look`.
* When the investigation's `look` finishes, the mind emits `rest` and enters `Settled`.

### Scripted scene

`SceneScript` gives the facts of a demonstration scene: the object appears at step 0 (`appeared`). In `Moves`, the object moves at step `SceneScript::MOVE_STEP` (60) (`moved`). In `Still`, it never moves, so an investigation runs to its end.

### Where it is used

The runtime's performance commands use the mind: `crates/thrum-gen-runtime/src/commands/perform_wire.rs:13` imports `Mind`, `MindConfig` and `SceneScript`, and `perform_demo.rs:22` and `perform_cmds.rs:594` use `SceneScript`.

## Source files

Command-line binary:

* `crates/thrum-gen-cli/src/main.rs`: the clap tree, the output contract, `serve`, and exit status.
* `crates/thrum-gen-cli/Cargo.toml`: the `thrum-gen` binary and the `tracy` feature.
* `crates/thrum-gen-runtime/src/commands/mod.rs`: `registry()` and the command declarations, which the CLI turns into subcommands.

Studio:

* `crates/thrum-gen-studio/src/main.rs`: entry point, options, supervisor handoff.
* `crates/thrum-gen-studio/src/args.rs`: options and help text.
* `crates/thrum-gen-studio/src/supervisor.rs`: supervised restart and the shadow copies.
* `crates/thrum-gen-studio/src/host.rs`: the window and event loop, and the screenshot path.
* `crates/thrum-gen-studio/src/state.rs`: the application state and the calls into the runtime.
* `crates/thrum-gen-studio/src/editor_state.rs`: the editor state file.
* `crates/thrum-gen-studio/src/eventform.rs`: the event editor's form.
* `crates/thrum-gen-studio/src/camera.rs`: the viewport camera controls.
* `crates/thrum-gen-studio/src/gfx.rs`: the GPU surface and the viewport texture, via `thrum_gen_render`.
* `crates/thrum-gen-studio/src/scrub.rs`: scrubbing through the timeline.
* `crates/thrum-gen-studio/src/png.rs`: writing the screenshot.
* `crates/thrum-gen-studio/src/ui/mod.rs`, `left.rs`, `right.rs`, `bottom.rs`, `viewport.rs`, `widgets.rs`: the panels.

Demonstration mind:

* `crates/thrum-gen-mind-demo/src/lib.rs`: `MindConfig`, `Mode`, `MindState`, `SceneScript`, `Mind`.

## Wired into Thrum

Searched with `grep -rn "thrum_gen_cli\|thrum-gen-cli\|thrum_gen_studio\|thrum-gen-studio\|thrum_gen_mind_demo\|thrum-gen-mind-demo" crates --include=*.rs --include=*.toml` from the repository root, with every hit under `crates/thrum-gen-*` removed. The only hits outside those crates are the workspace declarations in the root `Cargo.toml` (`thrum-gen-cli` at line 62, `thrum-gen-mind-demo` at line 68, `thrum-gen-studio` at line 75), which declare the members and depend on nothing.

(a) Thrum code outside `crates/thrum-gen-*` that calls into the crates:

* `thrum-gen-cli`: none. No crate depends on it, and no Thrum code runs the `thrum-gen` binary.
* `thrum-gen-studio`: none. No crate depends on it.
* `thrum-gen-mind-demo`: none directly. It is a dependency of `thrum-gen-runtime` (`crates/thrum-gen-runtime/Cargo.toml:29`), and the runtime's `perform` commands use it (see "Where it is used" above). Thrum reaches those commands only through `crates/thrum-tools/src/tools_gen.rs`, whose `gen.command` tool and typed `gen.*` tools run any runtime command through `execute` (`tools_gen.rs:37-48`, `:256-262`).

(b) Vendored but unused by any crate outside `crates/thrum-gen-*`:

* `thrum-gen-cli`: yes. Nothing outside the `thrum-gen-*` crates depends on it, so Thrum does not use the `thrum-gen` binary.
* `thrum-gen-studio`: yes. Nothing outside the `thrum-gen-*` crates depends on it. The studio is not part of Thrum's own tools.
* `thrum-gen-mind-demo`: yes, no crate outside `thrum-gen-*` names it. Its only dependent is `thrum-gen-runtime`, which Thrum reaches only through the `gen.*` tools described in (a).
