"""Import a Thrum GLB and render the standard views to PNG files with views.json.

    blender --background --factory-startup --python blender/scripts/render_views.py -- \
        --glb X.glb --out DIR --report R.json [--sidecar S] [--resolution 768] \
        [--engine BLENDER_WORKBENCH] [--persp]
"""

import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import _headless  # noqa: E402


def body(args):
    tb = _headless.library()
    tb.clear_scene()
    imported = tb.import_thrum(args.glb, args.sidecar)
    if not imported.get("ok"):
        return {"ok": False, "errors": imported["errors"], "warnings": imported["warnings"], "import": imported}
    rendered = tb.render_views(
        args.out,
        asset_id=imported["asset_id"],
        resolution=args.resolution,
        engine=args.engine,
        transparent=True,
        ortho=not args.persp,
    )
    errors = list(rendered.get("errors", []))
    return {
        "ok": bool(rendered.get("ok")) and not errors,
        "errors": errors,
        "warnings": list(imported.get("warnings", [])) + list(rendered.get("warnings", [])),
        "asset_id": imported["asset_id"],
        "files": rendered.get("files", []),
        "views_json": rendered.get("views_json"),
        "engine": rendered.get("engine"),
        "render": rendered,
    }


def main():
    parser = argparse.ArgumentParser(description="Render Thrum reference views")
    parser.add_argument("--glb", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--report", required=True)
    parser.add_argument("--sidecar", default=None)
    parser.add_argument("--resolution", type=int, default=768)
    parser.add_argument("--engine", default=None)
    parser.add_argument("--persp", action="store_true", help="perspective cameras instead of orthographic")
    args = parser.parse_args(_headless.script_argv())
    _headless.main_guard(args.report, lambda: body(args))


main()
