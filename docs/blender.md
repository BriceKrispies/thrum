# Blender integration

This document covers the Blender side of Thrum: the shared library, the add-on, the
headless scripts, the refresh notification and the Blender MCP workflow.

## Verification status

Nothing in this integration has been verified by running it. The code was written
without a Blender process at hand. Every script, the add-on and the library
functions are to be verified by the coordinator against real Blender 4.5.10 and
5.2.3 before anyone relies on them. Until then, treat every operator name, option
name and Python API call as an assumption, including the ones listed in the
"Assumptions to check" section at the end.

## Conventions

- **Axes.** Thrum and the GLB are right-handed, +Y up, +Z forward. The creature
  faces +Z in glTF. Blender is Z-up, so the creature faces -Y in Blender's view.
  Blender's glTF importer and exporter perform the conversion. Thrum code never adds
  a second conversion.
- **Point mapping.** A glTF point (x, y, z) appears in Blender as (x, -z, y), and a
  Blender point (x, y, z) is written to glTF as (x, z, -y).
- **Units.** Metres. Scene FPS should be 30, because Thrum samples clips at 30 per
  second. The library warns when the scene uses another rate.
- **Bones.** A bone points along its local +Y. Bone 0 is the root.
- **Naming.** The asset id lives in the custom property `thrum_asset_id` on the
  armature, the mesh and the asset root empty. The GLB root node is named after the
  asset and carries `extras.thrum = {asset_id, format_version, parts, ...}`. Bone
  nodes are named like `hips`, `spine`, `leg_front.l.upper`, each with
  `extras.thrum = {length, role, side, part}`.
- **Clips.** Each baked clip is one glTF animation (`idle`, `walk`, ...), LINEAR
  interpolation, 30 samples per second.
- **Import properties.** On import the library sets `thrum_asset_id`,
  `thrum_sidecar` (the sidecar path, empty when none) and `thrum_source_glb` (the GLB
  path) on the armature, the meshes and the root.

### What the GLB carries and what the sidecar carries

The GLB holds geometry, skin weights, baked animation, morph targets, vertex
colours (linear RGB), the `_THRUM_KIND` and `_THRUM_PART` attributes, and the
bone extras listed above.

The sidecar `<name>.thrum.json` holds everything else: the full procedural
definition (`def`), the rig metadata (`skeleton`), `part_names`, `conventions`,
`clips`, `not_in_glb` and `source`. Blender never edits `def`, `skeleton`,
`conventions`, `part_names` or `not_in_glb`. On export the library rewrites
`glb_file`, `source` (set to `"blender"`), `clips` and a `blender` object with the
Blender version, the exported object names and the counts. Unknown fields are kept
as they are.

### What cannot round-trip

- **Procedural eyes and decals** arrive in Blender as baked vertex colours. The
  shader-driven iris, pupil and eyelids, and the painted strokes, are not in the
  GLB, and they are not recreated on export.
- **Edited Blender geometry** cannot be converted back into procedural parameters.
  When a Blender-edited asset is imported into Thrum, it overrides the mesh and rig
  as an imported asset. The sidecar `def` is kept as provenance but does not
  regenerate that geometry.
- **Joint limits, behaviour, personality, motor programs, perception limits and
  collision proxies** are not in the GLB. They stay in the sidecar.

## The shared library: `blender/thrum_blender.py`

Import it from any Blender Python context:

```python
import sys
sys.path.insert(0, r"C:\dev\thrum\blender")
import thrum_blender as tb
```

Every public function returns a JSON-serialisable dict with `ok`, `errors` and
`warnings`. Exceptions are caught and reported in that dict.

| Function | Purpose |
|---|---|
| `gltf_op_kwargs(op, wanted, class_name=None)` | Filters `wanted` to the options the glTF operator has in this Blender version. Maps renames (`export_colors` / `export_vertex_color`) and drops enum values outside the operator's items. Returns `{ok, kwargs, warnings, errors}`. |
| `clear_scene()` | Removes all objects and the meshes, armatures, actions, materials, images, cameras, lights, curves and collections. Does not reset factory settings. |
| `import_thrum(glb_path, sidecar_path=None, scene=None)` | Imports the GLB, resolves the asset id, tags objects, makes vertex colours visible. Returns object names, counts, action names and the asset id. |
| `describe_scene()` | Meshes (vertices, polygons, vertex groups, colour and custom attributes, materials, modifiers and their targets, custom properties), armatures (bones with parent, head and tail in armature space), actions with frame ranges and fcurve counts, units and FPS. |
| `find_asset(asset_id=None)` | Finds the armature, meshes and root for an asset id, or for the active object's asset. |
| `list_asset_actions(asset_id=None)` | Lists the armature's actions with frame ranges. |
| `export_thrum(glb_path, asset_id=None, selected_actions=None, bake=True, notify=True)` | Exports the asset as GLB, writes the sidecar next to it, and notifies Thrum. |
| `bake_action(action_name, asset_id=None, frame_step=1)` | Bakes one action to plain keys on a new action `<name>_baked`. The original action and the armature's active action are restored. |
| `notify_thrum(glb_path, asset_id, sidecar_path=None, url=..., timeout=2.0)` | Sends `blender.asset_updated` to the local Thrum server. Loopback hosts only. |
| `roundtrip_check(asset_id=None, work_dir=None)` | Exports, re-imports into a temporary scene, compares, and removes the temporary data. |
| `apply_edit(kind, amount=1.0, asset_id=None)` | Applies `scale_ears`, `fatten_tail`, `raise_head`, `recolor` or `none`. Edits stay in memory until exported. |
| `render_views(out_dir, asset_id=None, resolution=768, views=(...), engine=None, transparent=True, ortho=True)` | Renders `front`, `side`, `rear`, `three_quarter` and `top` to PNG with transparent film, and writes `views.json`. |
| `capture_viewport(path, asset_id=None)` | Saves an OpenGL capture of an open 3D viewport. Returns `ok: False` in background mode. |
| `notify_from_result(result, url=..., timeout=2.0)` | Sends the notification for an `export_thrum` result. |

### Export details

- Only the asset's armature, meshes and root empty are selected. The root empty
  must go out so its `thrum` extras, and so the asset id, survive the export.
- Animation is written from temporary NLA strips, one per chosen action. Each NLA
  track is named after its action, so the glTF clip keeps the action's name. The
  user's actions are not renamed or unlinked. Existing NLA tracks are muted during
  the export and restored afterwards. The strips and tracks are removed again.
- With `selected_actions=None` every armature action is exported, except names
  ending in `_baked`. With a list, only those actions are exported.
- With `bake=True` and an armature that has bone constraints or drivers, each chosen
  action is baked first to `<name>_baked`, and the baked action is exported under
  the original name.
- Options set: GLB format, Y-up export, skins on, four influences at most
  (`export_all_influences=False`), custom properties on, vertex colours from the
  active attribute, morph targets with normals, no modifier application, no cameras
  or lights, animation sampled every frame with forced sampling.
- The root empty's `thrum` property is updated with the asset id before export.

### Round-trip check

`roundtrip_check` compares the original and the re-imported asset on:

- vertex count and polygon count,
- bounding box (within 1e-4),
- bone names and parents,
- vertex group names,
- per-group total weight (relative 1e-3),
- clip names and lengths (one frame tolerance),
- asset id.

Blender splits vertices along UV and normal seams, and the exporter keeps at most
four influences per vertex, so a Blender-authored mesh can fail the vertex-count or
weight-total checks even though nothing is wrong. Those failures are reported, not
hidden.

## Add-on: `blender/thrum_addon/`

### Installing

Either:

1. Preferences > Add-ons > Install from Disk, and pick `blender/thrum_addon/__init__.py`
   or a zip of the `thrum_addon` folder; or
2. copy the `thrum_addon` folder into Blender's add-ons directory.

The add-on looks for `thrum_blender.py` in its parent folder (`blender/`) first and
then in its own folder, so a bundled copy also works. Enable "Thrum" in the add-on
list. The add-on is `bl_info` version `0.1.0` and declares `"blender": (4, 2, 0)`.

Preferences (Thrum):

- **Thrum RPC URL**: default `http://127.0.0.1:7878/rpc`. Any other host is refused.
- **Default export directory**: where GLBs go when no path is chosen.

### The sidebar

View3D > Sidebar > Thrum.

- **Import Thrum asset** (`thrum.import_asset`): a file browser for `.glb`. The
  sidecar `<stem>.thrum.json` next to it is picked up automatically.
- **Export Thrum asset** (`thrum.export_asset`): exports the active asset to
  `<asset_id>.blender.glb` in the asset's source folder, or the chosen path. Options:
  bake constrained actions, notify Thrum.
- **Refresh action list** (`thrum.refresh_actions`) and the checkbox list: tick the
  actions to export.
- **Export selected actions** (`thrum.export_selected_actions`): exports the ticked
  actions, or all actions when none are ticked.
- **Round-trip check** (`thrum.roundtrip_check`): runs the round-trip check on the
  active asset and reports which checks differ.
- **Notify Thrum** (`thrum.notify`): sends the refresh notification for the last
  export stored in the scene.
- **Render standard views** (`thrum.capture_views`): renders the five views into a
  folder.
- **Capture viewport** (`thrum.capture_viewport`): saves a capture of the open 3D
  viewport.

Every operator stores its result as JSON in `scene["thrum_last_result"]`, and the
panel shows whether the last one succeeded.

## Headless scripts: `blender/scripts/`

Each script takes arguments after `--`, writes a JSON report, prints
`THRUM_REPORT <path>`, and exits 0 when the report's `ok` is true and 1 otherwise.
Blender's own argument parsing is not involved beyond `--`.

Blender 4.5.10 on this machine:

```
C:\path\to\blender-4.5\blender.exe
```

Example command lines (paths are placeholders for your files):

```bat
set BLENDER="C:\path\to\blender-4.5\blender.exe"
set REPO=C:\dev\thrum

%BLENDER% --background --factory-startup --python %REPO%\blender\scripts\import_validate.py -- ^
  --glb %REPO%\creatures\out\wolf.glb --sidecar %REPO%\creatures\out\wolf.thrum.json ^
  --report %REPO%\target\blender\wolf_validate.json

%BLENDER% --background --factory-startup --python %REPO%\blender\scripts\roundtrip.py -- ^
  --glb %REPO%\creatures\out\wolf.glb --out %REPO%\target\blender\wolf_rt.glb ^
  --report %REPO%\target\blender\wolf_roundtrip.json --edit raise_head --amount 1.0

%BLENDER% --background --factory-startup --python %REPO%\blender\scripts\render_views.py -- ^
  --glb %REPO%\creatures\out\wolf.glb --out %REPO%\target\blender\views ^
  --report %REPO%\target\blender\wolf_views.json --resolution 768

%BLENDER% --background --factory-startup --python %REPO%\blender\scripts\export_actions.py -- ^
  --glb %REPO%\creatures\out\wolf.glb --out %REPO%\target\blender\wolf_walk.glb ^
  --report %REPO%\target\blender\wolf_export.json --actions idle,walk
```

For Blender 5.2.3 substitute its `blender.exe`. Bash equivalents use forward slashes
and `\` line continuation.

`render_views.py` also takes `--engine` (for example `BLENDER_WORKBENCH`) and
`--persp`.

## Refresh notification

After an export, the library sends one JSON-RPC 2.0 request to Thrum:

```json
{"jsonrpc":"2.0","id":1,"method":"blender.asset_updated",
 "params":{"path":"<absolute glb path>","asset_id":"<id>","sidecar":"<absolute sidecar path or null>"}}
```

POST, `Content-Type: application/json`, to `http://127.0.0.1:7878/rpc` by default.
Only `127.0.0.1` and `localhost` are accepted as hosts. Connection failures are a
soft failure: the export still succeeds, and the warning appears in the result. Thrum
does not have to be running.

## Blender MCP

[Blender MCP](https://github.com/ahujasid/mcp-for-blender) is a community project. It
has two parts: a Blender add-on that opens a socket server inside Blender, and an MCP
server, launched with `uvx blender-mcp`, that lets an agent send Python to that
server. Thrum does not implement its own Blender control protocol. Blender MCP is the
channel the agent uses to drive Blender, and it runs the Thrum library through
`execute_blender_code`.

### Checking whether Claude Code already has it

```bat
claude mcp list
```

### Adding it

```bat
claude mcp add blender -- uvx blender-mcp
```

Then install the Blender MCP add-on in Blender (from the project's own instructions),
enable it, and start its socket server from its sidebar panel. The exact control name
depends on the add-on version. The MCP server connects to that socket on localhost.

### Calling the Thrum library from the agent

Through `execute_blender_code`, put the repository's `blender` folder on the path
and import the library:

```python
import sys
sys.path.insert(0, r"C:\dev\thrum\blender")
import thrum_blender as tb
tb.describe_scene()
```

Example snippets for the Blender half of the workflow:

```python
# inspect
import sys; sys.path.insert(0, r"C:\dev\thrum\blender"); import thrum_blender as tb
tb.import_thrum(r"C:\dev\thrum\creatures\out\wolf.glb")
tb.describe_scene()

# edit
tb.apply_edit("scale_ears", amount=1.0)

# render reference views
tb.render_views(r"C:\dev\thrum\target\blender\wolf_views", resolution=768)

# export and notify
tb.export_thrum(r"C:\dev\thrum\target\blender\wolf.blender.glb", notify=True)
```

### Security

Blender MCP executes arbitrary Python inside Blender. Keep its socket bound to
localhost, never expose it to other machines or to untrusted clients, and close it
when not in use. Thrum's own notification endpoint accepts only loopback requests,
and the library refuses to POST anywhere else.

## The eight-step agent workflow

1. **Generate in Thrum.** Create or update the creature with the `thrum` CLI
   (see docs/api.md for the exact command).
2. **Export the GLB.** Thrum writes `<name>.glb` and `<name>.thrum.json`
   (see docs/api.md for the exact command).
3. **Inspect in Blender through Blender MCP.** Run the `import_thrum` and
   `describe_scene` snippet above.
4. **Modify in Blender.** Apply edits with `apply_edit`, or make changes by hand.
5. **Render reference views.** Run `render_views` and look at the PNG files and
   `views.json`.
6. **Export from Blender.** Run `export_thrum` (or the `export_actions.py` script for
   a subset of clips).
7. **Import into Thrum.** Run the Thrum import command (see docs/api.md).
8. **Evaluate and compare, then iterate.** Compare the Thrum render with the Blender
   views, and repeat from step 1 with the parameters adjusted. Thrum's `blender.asset_updated`
   notification tells the server that the GLB changed.

## Assumptions to check

These are the Blender API and option details the code relies on, none verified:

- The glTF operator property names used by `gltf_op_kwargs` exist as listed in the
  code: `export_vertex_color` (4.x and later) or `export_colors` (older), and
  `export_animation_mode` with `NLA_TRACKS`. The filter drops anything missing and
  reports it as a warning. Check the warnings in the report.
- `op.get_rna_type()` works on `bpy.ops.export_scene.gltf` and
  `bpy.ops.import_scene.gltf`. If not, the class fallback
  `EXPORT_SCENE_OT_gltf` / `IMPORT_SCENE_OT_gltf` is used.
- The importer's "import extras" option is `import_scene_extras`, and the root node's
  `thrum` extras arrive as a custom property named `thrum`, which is a dict-like
  ID property. If they arrive as text instead, `_root_extras` parses the JSON.
- The NLA export path (`NLA_TRACKS`, with the track name used as the animation
  name) is the least-certain part. The exporter may name animations after the
  strip rather than the track, and it may export muted tracks.
- `bpy.context.temp_override(scene=...)` is used to import into a temporary scene
  for the round-trip check. The importer may link objects to the window's view
  layer instead.
- `bpy.ops.nla.bake` with `use_current_action=False`, `bake_types={'POSE'}` and
  `clean_curves` should still exist in 5.x. Blender 5 uses slotted actions, and the
  `fcurves` access falls back to layers and channel bags.
- Background rendering: EEVEE may need a GPU context. The render falls back to
  Workbench and records that as a warning. `temp_override(window=..., area=...,
  region=...)` for `bpy.ops.render.opengl` is used only in an interactive session.
- `ShaderNodeVertexColor` with `layer_name` is used for the colour material.
- `addon_utils.enable("io_scene_gltf2")` is the fallback when the glTF add-on is
  missing. In 4.2 and later the add-on may live under the extensions namespace
  (`bl_ext.blender_org.io_scene_gltf2`); both names are tried.
