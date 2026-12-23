"""Import a Thrum GLB and export only the chosen actions (baked when constraints or drivers need it).

    blender --background --factory-startup --python blender/scripts/export_actions.py -- \
        --glb IN.glb --out OUT.glb --report R.json [--sidecar S] [--actions idle,walk]

Without --actions every armature action except *_baked ones is exported.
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
    chosen = None
    if args.actions is not None:
        chosen = [name.strip() for name in args.actions.split(",") if name.strip()]
    exported = tb.export_thrum(
        args.out,
        asset_id=imported["asset_id"],
        selected_actions=chosen,
        bake=True,
        notify=False,
    )
    return {
        "ok": bool(exported.get("ok")),
        "errors": list(exported.get("errors", [])),
        "warnings": list(imported.get("warnings", [])) + list(exported.get("warnings", [])),
        "asset_id": imported["asset_id"],
        "requested_actions": chosen,
        "clips": exported.get("clips", []),
        "baked_actions": exported.get("baked_actions", []),
        "glb": exported.get("glb"),
        "sidecar": exported.get("sidecar"),
        "export": exported,
    }


def main():
    parser = argparse.ArgumentParser(description="Bake and export selected Thrum actions")
    parser.add_argument("--glb", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--report", required=True)
    parser.add_argument("--sidecar", default=None)
    parser.add_argument("--actions", default=None, help="comma-separated action names")
    args = parser.parse_args(_headless.script_argv())
    _headless.main_guard(args.report, lambda: body(args))


main()
