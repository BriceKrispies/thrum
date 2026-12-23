"""Import a Thrum GLB into an empty scene and validate the result.

    blender --background --factory-startup --python blender/scripts/import_validate.py -- \
        --glb X.glb --report R.json [--sidecar X.thrum.json]

Checks: exactly one armature, at least one mesh with an Armature modifier that
targets it, non-empty vertex groups, and a resolved asset id. Image and material
counts of textured GLBs are reported, not checked.
"""

import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import _headless  # noqa: E402


def body(args):
    import bpy

    tb = _headless.library()
    tb.clear_scene()
    imported = tb.import_thrum(args.glb, args.sidecar)
    described = tb.describe_scene()
    errors = list(imported.get("errors", []))
    warnings = list(imported.get("warnings", []))

    arms = [o for o in bpy.data.objects if o.type == "ARMATURE"]
    meshes = [
        o
        for o in bpy.data.objects
        if o.type == "MESH" and any(m.type == "ARMATURE" and m.object in arms for m in o.modifiers)
    ]
    if len(arms) != 1:
        errors.append(f"expected one armature, found {len(arms)}")
    if not meshes:
        errors.append("no mesh has an Armature modifier targeting the armature")
    groups = sum(len(m.vertex_groups) for m in meshes)
    if groups == 0:
        errors.append("the mesh has no vertex groups")
    if not imported.get("asset_id"):
        errors.append("the asset id did not resolve")
    if not imported.get("ok"):
        errors.append("the import itself failed")

    textures = _headless.texture_counts()

    return {
        "ok": not errors,
        "errors": errors,
        "warnings": warnings,
        "glb": os.path.abspath(args.glb),
        "textures": textures,
        "image_count": textures["image_count"],
        "material_count": textures["material_count"],
        "asset_id": imported.get("asset_id"),
        "asset_id_source": imported.get("asset_id_source"),
        "armatures": [a.name for a in arms],
        "meshes": [m.name for m in meshes],
        "vertex_groups": groups,
        "import": imported,
        "describe": described,
    }


def main():
    parser = argparse.ArgumentParser(description="Import and validate a Thrum GLB")
    parser.add_argument("--glb", required=True)
    parser.add_argument("--report", required=True)
    parser.add_argument("--sidecar", default=None)
    args = parser.parse_args(_headless.script_argv())
    _headless.main_guard(args.report, lambda: body(args))


main()
