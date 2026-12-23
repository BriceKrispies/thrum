# Thrum status

What works, what was verified by actually running it, and what is incomplete. Open work
is tracked in Workgraph under the tag `thrum` (programme task WG-4734); this file only
records the state at the last verification.

Verification machine: Windows 10, NVIDIA GeForce GTX 1080 Ti, driver 566.36, wgpu 30 on
the Vulkan backend (requested explicitly; any other backend is refused). Blender 4.5.10
and 5.2.3.

## Verified by running

| Area | Evidence |
|---|---|
| Workspace builds; `cargo test --workspace` passes (2 jobs) | 15 test targets, including property tests for geometry and graphs |
| Vulkan rendering, headless and windowed | adapter report printed at startup; `diag.adapter` |
| Two creatures from structured definitions | `creatures/tansy.json` (quadruped), `creatures/quill.json` (biped); `examples/creatures/*.png` |
| Procedural locomotion, gaze, breathing, blinking, secondary motion | `examples/creatures/tansy_walk.png`, motion tests in `crates/thrum-motor/tests` |
| Perception, internal state, intent selection, causal trace | `sim.trace`; mind tests; demo steps 5-7 |
| Personality changes the reaction to the same stimulus | demo steps 8-10: deterministic replay with overrides, measured difference |
| Deterministic replay with state-hash checkpoints | demo step 9; `crates/thrum-sim/tests/determinism.rs` |
| Live edits: transactional, revisioned, dependency-aware | demo steps 8, 11; a colour edit rebuilds paint only, a personality edit rebuilds nothing geometric |
| Hot reload from files, with rejection of invalid edits | creature colour / personality / morphology edits, an out-of-range value, a cyclic behaviour graph, a broken shader and a valid shader, against a running session |
| JSON-RPC over HTTP, WebSocket event stream, CLI on one registry | 87 tools (`docs/api.md`); demo driven over HTTP; WebSocket handshake and trace events observed |
| Reference comparison and bounded fitting | demo steps 14-15: fit moved ear, tail and torso lengths towards a known target, score 0.63 to 0.88 |
| GLB export, Blender import, scripted Blender edit, re-export, reimport, creature still walks | demo steps 16-20 with Blender 4.5.10 and 5.2.3 |
| Evaluation harness | `thrum eval`: 10 of 10 scenarios pass and are deterministic; baselines stored |
| Studio | launched; `--screenshot` capture inspected (`examples/studio.png`); the 20-step demo passes when driving the studio over JSON-RPC |

Measured on the verification machine, debug profile with optimised dependencies
(`examples/bench.json`): simulation 15 microseconds per tick for one creature; headless
render including readback 1.4 ms at 640x640, 4.6 ms at 1920x1080; full creature rebuild
125 ms; colour edit 5 ms; personality edit 0.4 ms. Hot reload from file save to live:
about 70 to 90 ms for colour, personality and shader edits, about 205 ms for a
morphology edit (includes the 60 ms debounce).

## Incomplete or weak

- **Motion and appearance quality is the main gap.** A first review found the creature
  stiff, the legs unconvincing and the eyes misbehaving. The eye defect (irises rotating
  out of view) is fixed; limbs were restructured and the trunk now moves with the gait.
  It has not been reviewed again by a person. Automated scores do not settle this.
- Movement is kinematic (springs, IK, planted feet), not physically simulated. Balance
  and centre-of-mass figures are estimates.
- Naive surface nets can leave non-manifold edges where two surfaces share a coarse
  cell; triangles are oriented individually so shading stays correct.
- Reference fitting separates camera misalignment from geometry mismatch only by a
  similarity-transform heuristic; a single view leaves depth unconstrained.
- Animation clips imported from a GLB are reported but not played back in Thrum.
- Creatures have no textures or morph targets of their own (the glTF layer supports
  morph targets; texture hot reload has nothing to act on).
- `crates/thrum-rig/tests` holds one property test; the rig is otherwise covered through
  the morph, motor and sim tests.

## Not verified

- **Blender MCP.** It is not configured in this machine's Claude Code (`blender.status`
  reports `configured: false`), so the MCP-driven workflow in `docs/blender.md` is
  documented but was not exercised. The same library functions were exercised through
  headless Blender.
- The Blender add-on's panel and operators were not exercised interactively; only the
  shared library behind them, through `import_validate.py`, `roundtrip.py` and
  `render_views.py`. `export_actions.py` was not run.
- `render_views.py` runs and renders the imported creature framed, coloured and on a
  transparent background, but its output has not yet been loaded back as a reference set
  and evaluated.
- Studio controls beyond what the screenshot and the JSON-RPC demo cover (slider
  dragging, click-to-place stimuli, the reference comparison window, timeline
  interaction) were not exercised by hand.
- `thrum dev` (build-and-relaunch with state restoration) compiles; snapshot save and
  restore are tested, the relaunch loop itself was not run.
