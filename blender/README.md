# Thrum Blender integration

Full documentation: [docs/blender.md](../docs/blender.md). Nothing here has been verified
against a running Blender yet; see the "Verification status" section there.

## Layout

```
blender/
  thrum_blender.py          shared library (bpy); import it from add-on, scripts or MCP
  thrum_addon/__init__.py   Blender add-on: View3D > Sidebar > Thrum
  scripts/
    _headless.py            argument and report plumbing shared by the scripts
    import_validate.py      import a GLB and validate the armature, mesh and asset id
    roundtrip.py            import, optional scripted edit, round-trip check, export
    render_views.py         render front, side, rear, three-quarter and top views
    export_actions.py       bake and export selected actions
  README.md                 this file
```

Run a script with `blender --background --factory-startup --python <script> -- <args>`.
Each writes a JSON report and prints `THRUM_REPORT <path>`.
