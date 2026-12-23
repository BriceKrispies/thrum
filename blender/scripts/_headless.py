"""Shared plumbing for the headless Thrum scripts.

Each script is run as::

    blender --background --factory-startup --python <script> -- <args>

and calls ``main_guard`` with a body function. The body returns a report dict;
``main_guard`` writes it as JSON, prints ``THRUM_REPORT <path>`` and exits 0 when
``report["ok"]`` is true, 1 otherwise. Exceptions are caught into the report.
"""

import json
import os
import sys
import traceback

SCRIPTS_DIR = os.path.dirname(os.path.abspath(__file__))
BLENDER_DIR = os.path.dirname(SCRIPTS_DIR)


def library():
    """Import ``thrum_blender`` from the repository's ``blender`` folder."""
    if BLENDER_DIR not in sys.path:
        sys.path.insert(0, BLENDER_DIR)
    import thrum_blender

    return thrum_blender


def script_argv():
    """The arguments after ``--`` (Blender's own arguments come before it)."""
    argv = sys.argv
    return argv[argv.index("--") + 1 :] if "--" in argv else []


def main_guard(report_path, body):
    report = {"ok": False, "errors": [], "warnings": []}
    try:
        result = body()
        if isinstance(result, dict):
            report = result
        report.setdefault("errors", [])
        report.setdefault("warnings", [])
    except SystemExit:
        raise
    except BaseException as exc:  # reported, then the exit code reflects it
        report["ok"] = False
        report["errors"].append(f"{type(exc).__name__}: {exc}")
        report["traceback"] = traceback.format_exc()
    out = os.path.abspath(report_path)
    os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
    with open(out, "w", encoding="utf-8") as fh:
        json.dump(report, fh, indent=2, default=str)
        fh.write("\n")
    print(f"THRUM_REPORT {out}", flush=True)
    sys.exit(0 if report.get("ok") else 1)


def texture_counts():
    """Image and material counts of the current scene, reported and never failed on.

    A GLB exported with baked textures brings image textures in with its materials. The
    counts show what the import carried; a GLB without textures reports zeros.
    """
    import bpy

    textured = []
    for mat in bpy.data.materials:
        tree = mat.node_tree
        if tree is None:
            continue
        if any(node.type == "TEX_IMAGE" and getattr(node, "image", None) is not None for node in tree.nodes):
            textured.append(mat.name)
    return {
        "image_count": len(bpy.data.images),
        "image_names": [image.name for image in bpy.data.images],
        "material_count": len(bpy.data.materials),
        "textured_material_count": len(textured),
        "textured_materials": textured,
    }
