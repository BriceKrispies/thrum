"""Thrum add-on for Blender: import, export and check Thrum creature assets.

Install by pointing Blender at this folder (Preferences > Add-ons > Install from
disk, or copy the folder into the add-ons directory). The add-on finds
``thrum_blender.py`` in the parent folder (``<repo>/blender``) and, failing that,
in this folder. Every operator is a thin wrapper over that library and stores its
last result as JSON in ``scene["thrum_last_result"]``.
"""

import json
import os
import sys
import urllib.parse

import bpy
from bpy.props import BoolProperty, CollectionProperty, EnumProperty, IntProperty, StringProperty
from bpy.types import AddonPreferences, Operator, Panel, PropertyGroup
from bpy_extras.io_utils import ExportHelper, ImportHelper

bl_info = {
    "name": "Thrum",
    "author": "Thrum project",
    "version": (0, 1, 0),
    "blender": (4, 2, 0),
    "location": "View3D > Sidebar > Thrum",
    "description": "Import, edit and export Thrum creature assets (GLB + sidecar)",
    "category": "Import-Export",
}

ADDON_DIR = os.path.dirname(os.path.abspath(__file__))
DEFAULT_RPC_URL = "http://127.0.0.1:7878/rpc"
LAST_RESULT_KEY = "thrum_last_result"

_lib_module = None


def _lib():
    """Import ``thrum_blender`` from ``<repo>/blender`` or from this folder."""
    global _lib_module
    if _lib_module is None:
        for folder in (os.path.dirname(ADDON_DIR), ADDON_DIR):
            if os.path.isfile(os.path.join(folder, "thrum_blender.py")) and folder not in sys.path:
                sys.path.insert(0, folder)
        import thrum_blender

        _lib_module = thrum_blender
    return _lib_module


def _prefs(context):
    addon = context.preferences.addons.get(__name__)
    return addon.preferences if addon else None


def _rpc_url(context):
    prefs = _prefs(context)
    return prefs.rpc_url if prefs and prefs.rpc_url else DEFAULT_RPC_URL


def _store(context, result):
    try:
        context.scene[LAST_RESULT_KEY] = json.dumps(result, default=str)
    except Exception:
        pass


def _report(operator, result, success_text):
    if result.get("ok"):
        operator.report({"INFO"}, success_text)
    else:
        first = result.get("errors") or ["failed"]
        operator.report({"ERROR"}, "; ".join(str(e) for e in first)[:300])
    for warning in result.get("warnings", [])[:5]:
        operator.report({"WARNING"}, str(warning)[:300])


def _last_result(context):
    raw = context.scene.get(LAST_RESULT_KEY)
    if not raw:
        return None
    try:
        return json.loads(raw)
    except ValueError:
        return None


def _default_export_path(context, asset_id, name_suffix="blender.glb"):
    prefs = _prefs(context)
    folder = bpy.path.abspath(prefs.export_dir) if prefs and prefs.export_dir else ""
    if not folder:
        found = _lib().find_asset(None)
        if found.get("ok"):
            arm = bpy.data.objects.get(found.get("armature") or "")
            source = arm.get("thrum_source_glb") if arm else None
            if source:
                folder = os.path.dirname(source)
    if not folder:
        folder = bpy.path.abspath("//") or os.path.expanduser("~")
    return os.path.join(folder, f"{asset_id}.{name_suffix}")


class THRUM_Preferences(AddonPreferences):
    bl_idname = __name__

    rpc_url: StringProperty(
        name="Thrum RPC URL",
        description="JSON-RPC endpoint of the local Thrum server (loopback only)",
        default=DEFAULT_RPC_URL,
    )
    export_dir: StringProperty(
        name="Default export directory",
        description="Where exported GLB files go when no path is chosen",
        subtype="DIR_PATH",
        default="",
    )

    def draw(self, context):
        layout = self.layout
        layout.prop(self, "rpc_url")
        host = urllib.parse.urlsplit(self.rpc_url).hostname or ""
        if host not in ("127.0.0.1", "localhost"):
            layout.label(text="The RPC URL must point at 127.0.0.1 or localhost.", icon="ERROR")
        layout.prop(self, "export_dir")


class THRUM_ActionItem(PropertyGroup):
    name: StringProperty(name="Action")
    selected: BoolProperty(name="Export", default=False)


class THRUM_OT_import_asset(Operator, ImportHelper):
    """Import a Thrum GLB; the sidecar <name>.thrum.json is picked up automatically"""

    bl_idname = "thrum.import_asset"
    bl_label = "Import Thrum asset"
    bl_options = {"REGISTER", "UNDO"}

    filename_ext = ".glb"
    filter_glob: StringProperty(default="*.glb;*.gltf", options={"HIDDEN"})

    def execute(self, context):
        result = _lib().import_thrum(self.filepath)
        _store(context, result)
        _report(self, result, f"Imported Thrum asset {result.get('asset_id')}")
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class THRUM_OT_export_asset(Operator, ExportHelper):
    """Export the active Thrum asset to a GLB with an updated sidecar"""

    bl_idname = "thrum.export_asset"
    bl_label = "Export Thrum asset"
    bl_options = {"REGISTER"}

    filename_ext = ".glb"
    filter_glob: StringProperty(default="*.glb", options={"HIDDEN"})
    bake: BoolProperty(name="Bake constrained actions", default=True)
    notify: BoolProperty(name="Notify Thrum", default=True)

    def invoke(self, context, event):
        found = _lib().find_asset(None)
        if found.get("ok"):
            self.filepath = _default_export_path(context, found["asset_id"])
        return super().invoke(context, event)

    def execute(self, context):
        result = _lib().export_thrum(self.filepath, bake=self.bake, notify=self.notify)
        _store(context, result)
        _report(self, result, f"Exported {self.filepath}")
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class THRUM_OT_refresh_actions(Operator):
    """Reload the action list of the active Thrum asset"""

    bl_idname = "thrum.refresh_actions"
    bl_label = "Refresh action list"

    def execute(self, context):
        result = _lib().list_asset_actions(None)
        scene = context.scene
        scene.thrum_actions.clear()
        if result.get("ok"):
            for entry in result["actions"]:
                if entry["baked"]:
                    continue
                item = scene.thrum_actions.add()
                item.name = entry["name"]
        _store(context, result)
        _report(self, result, f"{len(scene.thrum_actions)} actions listed")
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class THRUM_OT_export_selected_actions(Operator):
    """Bake (when needed) and export only the ticked actions; all actions when none are ticked"""

    bl_idname = "thrum.export_selected_actions"
    bl_label = "Export selected actions"

    filepath: StringProperty(name="File", subtype="FILE_PATH", default="")
    notify: BoolProperty(name="Notify Thrum", default=True)

    def invoke(self, context, event):
        found = _lib().find_asset(None)
        if not self.filepath and found.get("ok"):
            self.filepath = _default_export_path(context, found["asset_id"], "selected.blender.glb")
        return self.execute(context)

    def execute(self, context):
        names = [item.name for item in context.scene.thrum_actions if item.selected]
        result = _lib().export_thrum(self.filepath, selected_actions=names or None, notify=self.notify)
        _store(context, result)
        _report(self, result, f"Exported {len(result.get('clips', []))} clips to {self.filepath}")
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class THRUM_OT_roundtrip_check(Operator):
    """Export the active asset, re-import it into a temporary scene and compare"""

    bl_idname = "thrum.roundtrip_check"
    bl_label = "Round-trip check"

    def execute(self, context):
        result = _lib().roundtrip_check(None)
        _store(context, result)
        failed = [name for name, c in result.get("checks", {}).items() if not c.get("ok")]
        if result.get("ok"):
            _report(self, result, "Round trip matches")
        else:
            self.report({"ERROR"}, "Round trip differs: " + (", ".join(failed) or result.get("errors", ["failed"])[0]))
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class THRUM_OT_notify(Operator):
    """Send the Thrum refresh notification for the last export"""

    bl_idname = "thrum.notify"
    bl_label = "Notify Thrum"

    def execute(self, context):
        last = _last_result(context)
        if not last or not last.get("glb"):
            self.report({"ERROR"}, "No export result stored; export first")
            return {"CANCELLED"}
        result = _lib().notify_thrum(last["glb"], last["asset_id"], last.get("sidecar"), url=_rpc_url(context))
        _store(context, result)
        _report(self, result, "Thrum notified")
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class THRUM_OT_capture_views(Operator):
    """Render the standard views of the active asset to a folder"""

    bl_idname = "thrum.capture_views"
    bl_label = "Render standard views"

    directory: StringProperty(name="Folder", subtype="DIR_PATH", default="")
    resolution: IntProperty(name="Resolution", default=768, min=64, max=4096)
    perspective: BoolProperty(name="Perspective camera", default=False)

    def invoke(self, context, event):
        prefs = _prefs(context)
        if not self.directory:
            base = bpy.path.abspath(prefs.export_dir) if prefs and prefs.export_dir else bpy.path.abspath("//")
            self.directory = os.path.join(base or os.path.expanduser("~"), "views")
        return context.window_manager.invoke_props_dialog(self)

    def execute(self, context):
        result = _lib().render_views(self.directory, resolution=self.resolution, ortho=not self.perspective)
        _store(context, result)
        _report(self, result, f"Rendered views to {self.directory}")
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class THRUM_OT_capture_viewport(Operator):
    """Save an OpenGL capture of the 3D viewport framed on the active asset"""

    bl_idname = "thrum.capture_viewport"
    bl_label = "Capture viewport"

    filepath: StringProperty(name="File", subtype="FILE_PATH", default="")

    def invoke(self, context, event):
        if not self.filepath:
            self.filepath = os.path.join(os.path.expanduser("~"), "thrum_viewport.png")
        return self.execute(context)

    def execute(self, context):
        result = _lib().capture_viewport(self.filepath)
        _store(context, result)
        _report(self, result, f"Captured {self.filepath}")
        return {"FINISHED"} if result.get("ok") else {"CANCELLED"}


class VIEW3D_PT_thrum(Panel):
    bl_label = "Thrum"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "Thrum"

    def draw(self, context):
        layout = self.layout
        scene = context.scene
        found = _lib().find_asset(None) if context.view_layer.objects.active else {"ok": False}
        box = layout.box()
        if found.get("ok"):
            box.label(text=f"Asset: {found['asset_id']}", icon="ARMATURE_DATA")
        else:
            box.label(text="No Thrum asset active", icon="INFO")
        layout.operator("thrum.import_asset", icon="IMPORT")
        layout.operator("thrum.export_asset", icon="EXPORT")
        row = layout.row(align=True)
        row.operator("thrum.refresh_actions", icon="FILE_REFRESH")
        layout.label(text="Actions to export (none ticked = all):")
        for item in scene.thrum_actions:
            layout.prop(item, "selected", text=item.name)
        layout.operator("thrum.export_selected_actions", icon="ACTION")
        layout.separator()
        layout.operator("thrum.roundtrip_check", icon="CHECKMARK")
        layout.operator("thrum.notify", icon="URL")
        layout.operator("thrum.capture_views", icon="CAMERA_DATA")
        layout.operator("thrum.capture_viewport", icon="RESTRICT_RENDER_OFF")
        last = _last_result(context)
        if last is not None:
            status = "ok" if last.get("ok") else "failed"
            layout.label(text=f"Last result: {status}")


CLASSES = (
    THRUM_Preferences,
    THRUM_ActionItem,
    THRUM_OT_import_asset,
    THRUM_OT_export_asset,
    THRUM_OT_refresh_actions,
    THRUM_OT_export_selected_actions,
    THRUM_OT_roundtrip_check,
    THRUM_OT_notify,
    THRUM_OT_capture_views,
    THRUM_OT_capture_viewport,
    VIEW3D_PT_thrum,
)


def register():
    for cls in CLASSES:
        bpy.utils.register_class(cls)
    bpy.types.Scene.thrum_actions = CollectionProperty(type=THRUM_ActionItem)


def unregister():
    try:
        del bpy.types.Scene.thrum_actions
    except AttributeError:
        pass
    for cls in reversed(CLASSES):
        bpy.utils.unregister_class(cls)


if __name__ == "__main__":
    register()
