# Agent loop: one iteration without the GUI

This document walks through one complete iteration of the observe-modify-validate loop using only the headless tools: Inspect, Modify, Simulate, Render, Compare, Diagnose and Refine. Every tool id and parameter name below appears in [api.md](api.md), which is generated from the tool registry. Run the examples from the repository root.

## Two ways to run calls

* In-process. `thrum run <file>` creates one session, runs every call in the file in order, and then exits. Everything inside one file shares state, so a whole iteration can be one script. A separate `thrum call` creates a fresh session each time, so state does not carry over between calls.
* Against a running Thrum. Start `thrum serve` (or the studio) and pass `--url http://127.0.0.1:7878/rpc` to `call` or `run`. Calls then reach the same live session, which is the one a studio window shows.

The script below uses the first form. Save it as `iteration.json` in the repository root and run:

```
target\debug\thrum.exe run iteration.json
```

The script loads `tansy` itself, so the global `--load` option is not needed. To run the same script against a server instead, add `--url http://127.0.0.1:7878/rpc` before `run`.

## The script

A script is a JSON array of `{"method": ..., "params": ...}` objects. Each call's result is printed as `{"call": i, "method": ..., "result": ...}`. A call that fails stops the script with exit status 1, unless the call sets `"allow_failure": true`, in which case its error is printed as `expected_failure` and the script continues.

```json
[
  {"method": "creature.create", "params": {"path": "creatures/tansy.json", "watch": false}},

  {"method": "creature.inspect", "params": {"creature": "tansy"}},
  {"method": "creature.params", "params": {"creature": "tansy", "prefix": "ear."}},

  {"method": "sim.reset", "params": {"keep_creatures": true}},
  {"method": "sim.inject", "params": {"stimulus": {"type": "object_appear", "object": {"id": "ball", "kind": "ball", "pos": [0.5, 0.0, 1.7], "radius": 0.06}}}},
  {"method": "sim.step", "params": {"seconds": 6}},
  {"method": "sim.store_run", "params": {"label": "before"}},

  {"method": "creature.set_param", "params": {"creature": "tansy", "path": "ear.length", "value": 0.12}},
  {"method": "creature.set_param", "params": {"creature": "tansy", "path": "ear.length", "value": 5.0}, "allow_failure": true},
  {"method": "creature.modify_part", "params": {"creature": "tansy", "op": "add", "part": {"id": "torso2", "kind": "torso"}}, "allow_failure": true},

  {"method": "sim.reset", "params": {"keep_creatures": true}},
  {"method": "sim.inject", "params": {"stimulus": {"type": "object_appear", "object": {"id": "ball", "kind": "ball", "pos": [0.5, 0.0, 1.7], "radius": 0.06}}}},
  {"method": "sim.step", "params": {"seconds": 6}},
  {"method": "sim.store_run", "params": {"label": "after"}},
  {"method": "sim.compare_runs", "params": {"a": "before", "b": "after", "creature": "tansy"}},

  {"method": "render.views", "params": {"creature": "tansy", "dir": "iter1/views"}},

  {"method": "diag.validation", "params": {"limit": 10}},
  {"method": "revision.rejected", "params": {"creature": "tansy"}},
  {"method": "sim.trace", "params": {"creature": "tansy", "kinds": ["intent.", "attention."], "limit": 30}},
  {"method": "creature.state", "params": {"creature": "tansy"}},
  {"method": "revision.list", "params": {"creature": "tansy"}}
]
```

Each stage of the loop is visible in the script:

| Stage | Calls | What it establishes |
|---|---|---|
| Inspect | `creature.inspect`, `creature.params` | Anatomy, bounds and current values. `creature.params` with `prefix` lists only the ear parameters. |
| Simulate (baseline) | `sim.reset`, `sim.inject`, `sim.step`, `sim.store_run` | A six-second run with a ball appearing 1.7 m ahead. The behaviour history is stored as `before`. |
| Modify | `creature.set_param`, `creature.modify_part` | A bounded parameter change (`ear.length` to 0.12 m), then two edits that must be refused: an out-of-bounds value, and a structural change that adds a second torso. |
| Simulate (after) | `sim.reset`, `sim.inject`, `sim.step`, `sim.store_run` | The same stimulus on the modified creature, stored as `after`. `sim.reset` keeps the creature and its live definition, and starts the history again from tick 0. |
| Compare | `sim.compare_runs` | Differences in intent timelines and behaviour between `before` and `after`. |
| Render | `render.views` | Five named views and a labelled `contact.png` in `out/iter1/views`. Open the images and inspect them. |
| Diagnose | `diag.validation`, `revision.rejected`, `sim.trace`, `creature.state`, `revision.list` | Refused edits, the causal trace of the run, the live mind and motor state, and the revision history. |
| Refine | (next iteration) | Choose the next change from the evidence. If the change made things worse, `revision.undo` returns the previous revision. |

`sim.reset` leaves the simulation paused (`sim.status` reports `"running": false`). The `sim.step` calls advance it regardless, so the script does not need `sim.start`.

Relative output paths such as `iter1/views` resolve under the session's output directory (`out` by default, set with `--out`).

## The same call over JSON-RPC

The server started by `thrum serve` or the studio accepts one call per HTTP request. The request body is a JSON-RPC 2.0 object:

```
POST http://127.0.0.1:7878/rpc
Content-Type: application/json

{"jsonrpc": "2.0", "id": 1, "method": "creature.set_param", "params": {"creature": "tansy", "path": "ear.length", "value": 0.12}}
```

A successful call returns the tool's structured result in `result`:

```json
{"jsonrpc": "2.0", "id": 1, "result": {
  "revision": "<content id>",
  "seq": 4,
  "changed": ["def.morphology"],
  "rebuilt": [["blueprint", 1.8], ["surface", 40.2], ["skeleton", 0.6], ["skin_weights", 12.9], ["paint", 3.1], ["look", 0.2], ["gpu_mesh", 0.0], ["motor_rig", 0.9]],
  "untouched": ["def.personality"],
  "warnings": [],
  "total_ms": 61.4,
  "unchanged": false
}}
```

The `rebuilt` timings above are illustrative. The field names and the shape of `rebuilt` (name and milliseconds pairs) are those of the `ApplyReport` type in `crates/thrum-sim/src/creature.rs`.

A batch is a JSON array of calls sent in one request. Calls without an `id` are executed and not answered.

## Results and errors

Every tool result is structured JSON. A failure is an error object:

```json
{"jsonrpc": "2.0", "id": 2, "error": {
  "code": -32000,
  "message": "edit rejected; the previous revision keeps running: exactly one torso is required, found 2",
  "data": {"errors": ["exactly one torso is required, found 2"], "issues": []}
}}
```

| Code | Meaning |
|---|---|
| `-32601` | Unknown tool id. Use `tools.list` or `thrum tools` to see the catalogue. |
| `-32602` | Invalid parameters: a missing required field, a wrong type, or a value the tool refuses before doing anything. |
| `-32000` | Tool failure. Edit rejections carry `data.errors` and `data.issues` (the anatomy issues found while building). |
| `-32603` | The session is shutting down, or it did not reply within 600 seconds. |
| `-32700`, `-32600` | Malformed JSON, or a request without a `method`. |

With the CLI, a successful `call` prints the result as pretty JSON. A failure prints `{"error": {...}}` to standard error and exits with status 1.

## Rejected edits and where to find them

There are two kinds of refused edit, and they are recorded differently.

1. Out of bounds for a single parameter. `creature.set_param` with `"value": 5.0` for `ear.length` is refused while the candidate is being built. The call returns `-32000` with the bounds message in `data.errors`. The refusal is written to the validation log, which `diag.validation` returns. No candidate is stored, so it does not appear in `revision.rejected`.
2. Failed validation of a candidate. The `creature.modify_part` call above adds a second torso. The candidate is validated and rejected. It is kept in the creature's rejected list, which `revision.rejected` returns, and it is also logged to `diag.validation`.

`revision.rejected` returns the kept candidates, most recent last, each with `seq`, `message`, `author`, `errors` and the candidate definition. `diag.validation` returns `failures` (sequence, tick, source and errors, for edits, files and shaders) and `anatomy_issues` for every creature, including warnings. The rejected list holds the 32 most recent candidates.

The live creature keeps its previous revision after any rejection. `revision.list` shows the head marked.

## Verifying determinism

A recording captures the starting state, every stimulus and every definition edit, with state-hash checkpoints every 30 ticks. Replaying it without overrides must reproduce the same hashes.

```json
[
  {"method": "sim.reset", "params": {"keep_creatures": true}},
  {"method": "sim.record_start"},
  {"method": "sim.inject", "params": {"stimulus": {"type": "object_appear", "object": {"id": "ball", "kind": "ball", "pos": [0.5, 0.0, 1.7], "radius": 0.06}}}},
  {"method": "sim.step", "params": {"seconds": 5}},
  {"method": "sim.record_stop", "params": {"name": "check"}},
  {"method": "sim.replay", "params": {"name": "check"}}
]
```

The result of `sim.replay` has `"reproduced": true` and a `report` whose `diverged_at` is `null` when the replay matched every checkpoint. `report.final_hash` is the hash of the replayed end state. `sim.status` reports the current state hash at any time.

`sim.replay` with `overrides` is an experiment, not a reproduction. It applies the changes to the starting state and reports `"reproduced": null`, with `diverged_at` showing where the run first differs:

```json
{"method": "sim.replay", "params": {"name": "check", "label": "cautious", "overrides": [{"creature": "tansy", "path": "personality.caution", "value": 0.9}]}}
```

A labelled replay is stored under its label, so `sim.compare_runs` can compare it with the original recording's stored run, which `sim.record_stop` stored under the recording name.

## Subscribing to the event stream

The WebSocket listens on the HTTP port plus one: `ws://127.0.0.1:7879/` for the default port. It needs a running server (`thrum serve`, or the studio).

On connection the server sends one `hello` message:

```json
{"type": "hello", "service": "thrum", "events": ["trace", "tool", "reload"]}
```

After that it sends one message per event:

* `{"type": "tool", "call": {"seq": 12, "tick": 480, "tool": "creature.set_param", "params": "...", "ok": true, "ms": 61.4, "summary": "..."}}` for every completed tool call, successful or not.
* `{"type": "trace", "event": {"tick": 512, "creature": "tansy", "stage": "intent", "kind": "intent.change", "summary": "...", "cause": "...", "data": {...}}}` for each causal trace event. `motor.step` and `motor.plant` are not sent; `sim.trace` returns them when asked.
* `{"type": "reload", "event": {...}}` for each hot-reload event, including rejected files.

Events are sent to every connected client. A client that disconnects is dropped at the next event.

## Other tools used in the loop

* `tools.list` (with `family`) and `thrum tools --family render` return parameter schemas for any tool.
* `render.frame` renders one PNG with any named camera (`front`, `side`, `rear`, `three_quarter`, `top`) or a full camera object, in any render mode (`lit`, `albedo`, `normals`, `parts`, `weights`, `silhouette`, `clay`) and with `overlays`.
* `render.sequence` advances the simulation for `seconds` while capturing frames and a contact sheet. Use it to check motion rather than poses.
* `reference.evaluate` compares the rest pose with a loaded reference set (`reference.load` with a file `path`). It needs a reference image set that you have made, and it does not change the creature.
* `eval.run` runs the built-in motion and behaviour scenarios and compares them with a stored baseline (`thrum eval` does the same from the command line).
