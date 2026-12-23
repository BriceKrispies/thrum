"""Import a Thrum GLB, optionally apply a scripted edit, check the round trip, export.

    blender --background --factory-startup --python blender/scripts/roundtrip.py -- \
        --glb IN.glb --out OUT.glb --report R.json [--sidecar S.thrum.json] \
        [--edit scale_ears|fatten_tail|raise_head|recolor|none] [--amount 1.0]

The round-trip check runs on the state after the optional edit. The export to
OUT.glb is written with notify disabled, so no Thrum server is contacted.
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
    textures = _headless.texture_counts()
    if not imported.get("ok"):
        return {
            "ok": False, "errors": imported["errors"], "warnings": imported["warnings"], "import": imported,
            "textures": textures, "image_count": textures["image_count"], "material_count": textures["material_count"],
        }
    asset_id = imported["asset_id"]
    before = tb.describe_scene()

    edit = None
    if args.edit:
        edit = tb.apply_edit(args.edit, amount=args.amount, asset_id=asset_id)
    after = tb.describe_scene()

    roundtrip = tb.roundtrip_check(asset_id=asset_id)
    export = tb.export_thrum(args.out, asset_id=asset_id, notify=False)

    errors = []
    warnings = list(imported.get("warnings", []))
    for name, part in (("edit", edit), ("roundtrip", roundtrip), ("export", export)):
        if part is None:
            continue
        warnings.extend(part.get("warnings", []))
        if not part.get("ok"):
            errors.extend(f"{name}: {e}" for e in part.get("errors", ["failed"]))

    return {
        "ok": not errors,
        "errors": errors,
        "warnings": warnings,
        "asset_id": asset_id,
        "textures": textures,
        "image_count": textures["image_count"],
        "material_count": textures["material_count"],
        "edit": edit,
        "roundtrip": roundtrip,
        "export": export,
        "describe_before": before,
        "describe_after": after,
    }


def main():
    parser = argparse.ArgumentParser(description="Round-trip a Thrum GLB through Blender")
    parser.add_argument("--glb", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--report", required=True)
    parser.add_argument("--sidecar", default=None)
    parser.add_argument("--edit", default=None, choices=["scale_ears", "fatten_tail", "raise_head", "recolor", "none"])
    parser.add_argument("--amount", type=float, default=1.0)
    args = parser.parse_args(_headless.script_argv())
    _headless.main_guard(args.report, lambda: body(args))


main()
