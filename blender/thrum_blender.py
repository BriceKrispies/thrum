"""Thrum Blender library.

Shared by the Blender add-on (``blender/thrum_addon``), the headless scripts
(``blender/scripts``) and Blender MCP's ``execute_blender_code``:

    import sys; sys.path.insert(0, r"<repo>/blender"); import thrum_blender

Every public function returns a JSON-serialisable dict with at least ``ok``,
``errors`` and ``warnings``. Exceptions are caught and reported in that dict.

Conventions (see docs/blender.md): Thrum and the GLB are right-handed, +Y up,
+Z forward, metres. Blender's glTF importer and exporter do the Y-up/Z-up
conversion; this module never adds a second one. A Blender-space point maps to
glTF as (x, y, z) -> (x, z, -y) and back as (x, y, z) -> (x, -z, y).

Nothing here runs a server. The only network use is ``notify_thrum``, a POST to
a loopback address.
"""

from __future__ import annotations

import contextlib
import functools
import json
import math
import os
import re
import shutil
import tempfile
import traceback
import urllib.error
import urllib.parse
import urllib.request

try:  # bpy only exists inside Blender; the module still imports for tooling
    import bpy
    from mathutils import Matrix, Vector
except ImportError:  # pragma: no cover
    bpy = None
    Matrix = None
    Vector = None


RPC_URL = "http://127.0.0.1:7878/rpc"
LOOPBACK_HOSTS = ("127.0.0.1", "localhost")
SAMPLE_RATE = 30
ASSET_PROP = "thrum_asset_id"
SIDECAR_PROP = "thrum_sidecar"
SOURCE_PROP = "thrum_source_glb"
ROOT_PROP = "thrum"
BAKED_SUFFIX = "_baked"
DEFAULT_CONVENTIONS = {
    "up": "+Y",
    "forward": "+Z",
    "handedness": "right",
    "units": "metres",
    "bone_axis": "+Y",
}
RAISE_PREFIXES = ("head", "ear", "snout", "jaw", "eye")
VIEWS = ("front", "side", "rear", "three_quarter", "top")
ENGINE_ORDER = ("BLENDER_EEVEE_NEXT", "BLENDER_EEVEE", "BLENDER_WORKBENCH")
EDIT_KINDS = ("scale_ears", "fatten_tail", "raise_head", "recolor", "none")
_SNAPSHOT_COLLECTIONS = (
    "objects",
    "meshes",
    "armatures",
    "actions",
    "materials",
    "images",
    "cameras",
    "lights",
    "worlds",
    "collections",
)


# ---------------------------------------------------------------------------
# result and safety helpers


def _new(ok, **fields):
    out = {"ok": bool(ok), "errors": [], "warnings": []}
    out.update(fields)
    return out


def _fail(message, **fields):
    out = _new(False, **fields)
    out["errors"].append(message)
    return out


def _safe(fn):
    """Turn any exception raised by a public function into a failed result."""

    @functools.wraps(fn)
    def wrapper(*args, **kwargs):
        if bpy is None:
            return _fail("thrum_blender must run inside Blender (bpy is not importable)")
        try:
            return fn(*args, **kwargs)
        except Exception as exc:  # reported, never raised to the caller
            return _fail(f"{type(exc).__name__}: {exc}", traceback=traceback.format_exc())

    return wrapper


def _to_py(value, depth=0):
    """Convert Blender custom-property values to plain JSON types."""
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if depth > 8:
        return str(value)
    if isinstance(value, bytes):
        return value.decode("utf-8", "replace")
    if hasattr(value, "to_dict"):
        return _to_py(value.to_dict(), depth + 1)
    if isinstance(value, dict):
        return {str(k): _to_py(v, depth + 1) for k, v in value.items()}
    if hasattr(value, "to_list"):
        return _to_py(value.to_list(), depth + 1)
    try:
        return [_to_py(v, depth + 1) for v in value]
    except TypeError:
        return str(value)


def _props(idblock):
    return {k: _to_py(idblock[k]) for k in idblock.keys() if not k.startswith("_")}


def _vec(v):
    return [float(x) for x in v]


def _root_extras(obj):
    """The ``thrum`` custom property of the asset root (a dict, or JSON text)."""
    if obj is None:
        return {}
    value = obj.get(ROOT_PROP)
    if isinstance(value, str):
        try:
            value = json.loads(value)
        except ValueError:
            return {}
    if value is None:
        return {}
    value = _to_py(value)
    return value if isinstance(value, dict) else {}


def _read_json(path):
    try:
        with open(path, "r", encoding="utf-8") as fh:
            data = json.load(fh)
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def _sidecar_next_to(glb):
    base = glb[:-4] if glb.lower().endswith(".glb") else os.path.splitext(glb)[0]
    candidate = base + ".thrum.json"
    return candidate if os.path.isfile(candidate) else None


def _safe_name(text):
    return re.sub(r"[^A-Za-z0-9_.-]", "_", str(text))


def _base_name(name):
    """Strip Blender's ``.001`` duplicate suffix."""
    return re.sub(r"\.\d{3}$", "", name)


def _pointers(collection):
    return {x.as_pointer() for x in collection}


def _fps():
    r = bpy.context.scene.render
    return float(r.fps) / float(r.fps_base) if r.fps_base else float(r.fps)


# ---------------------------------------------------------------------------
# operator and introspection helpers


def _op_properties(op, class_name=None):
    try:
        return op.get_rna_type().properties
    except Exception:
        pass
    if class_name:
        try:
            return getattr(bpy.types, class_name).bl_rna.properties
        except Exception:
            pass
    return None


# wanted key -> [(alternative property name in another Blender version, converter)]
_GLTF_ALIASES = {
    "export_vertex_color": [("export_colors", lambda v: v not in ("NONE", None, False))],
    "export_colors": [("export_vertex_color", lambda v: "ACTIVE" if v else "NONE")],
    "import_scene_extras": [("import_extras", lambda v: v)],
    "import_extras": [("import_scene_extras", lambda v: v)],
}


def gltf_op_kwargs(op, wanted, class_name=None):
    """Filter ``wanted`` down to the options this glTF operator really has.

    Known renames are mapped (``export_colors`` <-> ``export_vertex_color``).
    Unknown keys and enum values outside the operator's items are dropped with a
    warning, never an exception. Returns a result dict whose ``kwargs`` key holds
    the operator keyword arguments.
    """
    props = _op_properties(op, class_name)
    if props is None:
        return _new(False, errors=["could not introspect the glTF operator properties"], kwargs={})
    kwargs = {}
    warnings = []
    for key, value in wanted.items():
        target, val = key, value
        if key not in props:
            found = False
            for alt, convert in _GLTF_ALIASES.get(key, []):
                if alt in props:
                    target, val = alt, convert(value)
                    found = True
                    break
            if not found:
                warnings.append(f"dropped {key}: this Blender version has no such glTF option")
                continue
        prop = props[target]
        if getattr(prop, "type", None) == "ENUM":
            items = set(prop.enum_items.keys())
            # Dynamic enums report no static items; keep the value in that case.
            if items and val not in items:
                warnings.append(f"dropped {key}={val!r}: {target} accepts {sorted(items)}")
                continue
        kwargs[target] = val
    return _new(True, kwargs=kwargs, warnings=warnings)


def _enable_gltf_addon():
    try:
        import addon_utils
    except ImportError:
        return
    for module in ("io_scene_gltf2", "bl_ext.blender_org.io_scene_gltf2"):
        try:
            addon_utils.enable(module, default_set=True)
        except Exception:
            continue


def _gltf_op(direction):
    group = "import_scene" if direction == "import" else "export_scene"
    op = getattr(getattr(bpy.ops, group, None), "gltf", None)
    if op is None:
        _enable_gltf_addon()
        op = getattr(getattr(bpy.ops, group, None), "gltf", None)
    return op


# ---------------------------------------------------------------------------
# action helpers


def _action_fcurves(act):
    try:
        return list(act.fcurves)
    except Exception:
        pass
    found = []
    for layer in getattr(act, "layers", []):
        for strip in getattr(layer, "strips", []):
            for bag in getattr(strip, "channelbags", []):
                found.extend(bag.fcurves)
    return found


def _armature_actions(arm):
    """Actions with at least one pose-bone fcurve (the armature's clips)."""
    out = []
    for act in bpy.data.actions:
        if any(fc.data_path.startswith("pose.bones") for fc in _action_fcurves(act)):
            out.append(act)
    return sorted(out, key=lambda a: a.name)


def _needs_bake(arm):
    if any(len(pb.constraints) for pb in arm.pose.bones):
        return True
    ad = arm.animation_data
    return bool(ad and ad.drivers)


@contextlib.contextmanager
def _mode(obj, mode):
    """Make ``obj`` active and switch it to ``mode``; restore object mode after."""
    view_layer = bpy.context.view_layer
    prev_active = view_layer.objects.active
    view_layer.objects.active = obj
    obj.select_set(True)
    if obj.mode != mode:
        bpy.ops.object.mode_set(mode=mode)
    try:
        yield
    finally:
        if obj.mode != "OBJECT":
            bpy.ops.object.mode_set(mode="OBJECT")
        view_layer.objects.active = prev_active


def _selection_state():
    view_layer = bpy.context.view_layer
    active = view_layer.objects.active
    return {
        "selected": [o.name for o in view_layer.objects if o.select_get()],
        "active": active.name if active else None,
    }


def _restore_selection(state):
    view_layer = bpy.context.view_layer
    for o in view_layer.objects:
        o.select_set(False)
    for name in state["selected"]:
        obj = bpy.data.objects.get(name)
        if obj is not None:
            obj.select_set(True)
    view_layer.objects.active = bpy.data.objects.get(state["active"]) if state["active"] else None


def _select_objects(objs):
    view_layer = bpy.context.view_layer
    for o in view_layer.objects:
        o.select_set(False)
    for o in objs:
        o.select_set(True)
    view_layer.objects.active = objs[0] if objs else None


@contextlib.contextmanager
def _in_scene(scene):
    if scene is None or scene == bpy.context.scene:
        yield
        return
    with bpy.context.temp_override(scene=scene):
        yield


# ---------------------------------------------------------------------------
# scene and asset lookup


@_safe
def clear_scene():
    """Remove every object and every data block that the scene and its contents use.

    Does not call ``read_factory_settings``, so it is safe inside an interactive
    session. The default ``Render Result`` and ``Viewer Node`` images are kept.
    """
    removed = {}
    for obj in list(bpy.data.objects):
        bpy.data.objects.remove(obj, do_unlink=True)
    for coll_name in ("meshes", "armatures", "actions", "materials", "images", "cameras", "lights", "curves", "collections"):
        coll = getattr(bpy.data, coll_name)
        count = 0
        for item in list(coll):
            if coll_name == "images" and item.name in ("Render Result", "Viewer Node"):
                continue
            try:
                coll.remove(item, do_unlink=True)
                count += 1
            except Exception:
                continue
        removed[coll_name] = count
    return _new(True, removed=removed)


def _is_helper(obj):
    """Importer bone-shape helpers are meshes with no vertex groups and no armature."""
    if obj.type != "MESH":
        return False
    has_armature = any(m.type == "ARMATURE" for m in obj.modifiers)
    return not has_armature and len(obj.vertex_groups) == 0 and obj.name.lower().startswith("icosphere")


def _asset_members(asset_id):
    return [o for o in bpy.data.objects if str(o.get(ASSET_PROP, "")) == asset_id and not _is_helper(o)]


@_safe
def find_asset(asset_id=None):
    """Locate the armature, meshes and root of a Thrum asset.

    With ``asset_id=None`` the asset is the one the active object belongs to.
    """
    if asset_id is None:
        obj = bpy.context.view_layer.objects.active
        while obj is not None and not obj.get(ASSET_PROP):
            obj = obj.parent
        if obj is None:
            return _fail("no active Thrum asset: select an imported object or pass asset_id")
        asset_id = str(obj[ASSET_PROP])
    asset_id = str(asset_id)
    members = _asset_members(asset_id)
    arms = [o for o in members if o.type == "ARMATURE"]
    meshes = [o for o in members if o.type == "MESH"]
    roots = [o for o in members if o.type == "EMPTY"]
    res = _new(
        bool(arms) and bool(meshes),
        asset_id=asset_id,
        armature=arms[0].name if arms else None,
        meshes=[m.name for m in meshes],
        root=roots[0].name if roots else None,
    )
    if not arms:
        res["errors"].append(f"no armature carries {ASSET_PROP} = {asset_id}")
    if not meshes:
        res["errors"].append(f"no mesh carries {ASSET_PROP} = {asset_id}")
    return res


@_safe
def list_asset_actions(asset_id=None):
    """Actions that drive the asset's armature, with frame ranges."""
    found = find_asset(asset_id)
    if not found["ok"]:
        return found
    arm = bpy.data.objects[found["armature"]]
    actions = [
        {
            "name": a.name,
            "frame_range": [float(a.frame_range[0]), float(a.frame_range[1])],
            "baked": a.name.endswith(BAKED_SUFFIX),
        }
        for a in _armature_actions(arm)
    ]
    return _new(True, asset_id=found["asset_id"], actions=actions)


@_safe
def describe_scene():
    """Summarise every mesh, armature, action, unit setting and the frame rate."""
    scene = bpy.context.scene
    meshes, armatures, objects = [], [], []
    for obj in bpy.data.objects:
        objects.append({"name": obj.name, "type": obj.type, "parent": obj.parent.name if obj.parent else None})
        if obj.type == "MESH":
            me = obj.data
            modifiers = []
            for mod in obj.modifiers:
                entry = {"name": mod.name, "type": mod.type}
                if mod.type == "ARMATURE":
                    entry["target"] = mod.object.name if mod.object else None
                modifiers.append(entry)
            meshes.append(
                {
                    "name": obj.name,
                    "vertices": len(me.vertices),
                    "polygons": len(me.polygons),
                    "vertex_groups": [vg.name for vg in obj.vertex_groups],
                    "colour_attributes": [a.name for a in me.color_attributes],
                    "attributes": [a.name for a in me.attributes if not a.name.startswith(".")],
                    "materials": [s.material.name for s in obj.material_slots if s.material],
                    "modifiers": modifiers,
                    "custom_properties": _props(obj),
                }
            )
        elif obj.type == "ARMATURE":
            bones = [
                {
                    "name": b.name,
                    "parent": b.parent.name if b.parent else None,
                    "head": _vec(b.head_local),
                    "tail": _vec(b.tail_local),
                }
                for b in obj.data.bones
            ]
            armatures.append({"name": obj.name, "bones": bones, "custom_properties": _props(obj)})
    actions = [
        {
            "name": a.name,
            "frame_range": [float(a.frame_range[0]), float(a.frame_range[1])],
            "fcurves": len(_action_fcurves(a)),
        }
        for a in bpy.data.actions
    ]
    units = scene.unit_settings
    return _new(
        True,
        objects=objects,
        meshes=meshes,
        armatures=armatures,
        actions=actions,
        units={"system": units.system, "scale_length": float(units.scale_length), "length_unit": units.length_unit},
        fps=_fps(),
        frame_range=[int(scene.frame_start), int(scene.frame_end)],
    )


# ---------------------------------------------------------------------------
# import


def _ensure_colour_material(obj):
    """Give the mesh a material whose Base Color reads the active colour attribute.

    Skipped when the imported material already reads a vertex colour or attribute.
    Returns the material name, or None when nothing was changed.
    """
    me = obj.data
    if len(me.color_attributes) == 0:
        return None
    active = me.color_attributes.active_color or me.color_attributes[0]
    mat = obj.active_material
    if mat is not None and mat.use_nodes and mat.node_tree is not None:
        if any(n.type in ("VERTEX_COLOR", "ATTRIBUTE") for n in mat.node_tree.nodes):
            return None
    mat = bpy.data.materials.new(f"thrum_colour_{_safe_name(obj.name)}")
    mat.use_nodes = True
    tree = mat.node_tree
    bsdf = next((n for n in tree.nodes if n.type == "BSDF_PRINCIPLED"), None)
    if bsdf is None:
        bsdf = tree.nodes.new("ShaderNodeBsdfPrincipled")
    colour = tree.nodes.new("ShaderNodeVertexColor")
    colour.layer_name = active.name
    tree.links.new(colour.outputs["Color"], bsdf.inputs["Base Color"])
    if me.materials:
        me.materials[0] = mat
    else:
        me.materials.append(mat)
    return mat.name


@_safe
def import_thrum(glb_path, sidecar_path=None, scene=None):
    """Import a Thrum GLB and tag the resulting objects with the asset id.

    The asset id comes from the root's ``thrum`` custom property, else from the
    sidecar, else from the file stem. Armature, meshes and root get
    ``thrum_asset_id``; the armature, meshes and root also get ``thrum_sidecar``
    and ``thrum_source_glb``.
    """
    glb = os.path.abspath(glb_path)
    if not os.path.isfile(glb):
        return _fail(f"GLB not found: {glb}")
    # Thrum clips are sampled at 30 per second; keep the scene in step with them.
    try:
        bpy.context.scene.render.fps = 30
        bpy.context.scene.render.fps_base = 1.0
    except Exception:
        pass
    res = _new(
        True,
        glb=glb,
        sidecar=None,
        asset_id=None,
        asset_id_source=None,
        armature=None,
        meshes=[],
        root=None,
        objects_created=[],
        vertices=0,
        faces=0,
        bones=0,
        vertex_groups=0,
        actions=[],
        colour_materials=[],
    )
    if sidecar_path:
        side = os.path.abspath(sidecar_path)
        if os.path.isfile(side):
            res["sidecar"] = side
        else:
            res["warnings"].append(f"sidecar not found: {side}")
    else:
        res["sidecar"] = _sidecar_next_to(glb)

    op = _gltf_op("import")
    if op is None:
        return _fail("the glTF importer (io_scene_gltf2) is not available in this Blender")
    wanted = {
        "filepath": glb,
        "import_shading": "SMOOTH",
        "bone_heuristic": "BLENDER",
        "guess_original_bind_pose": False,
        # Without this the importer adds an icosphere helper mesh as a bone shape.
        "disable_bone_shape": True,
        "import_pack_images": True,
        "import_scene_extras": True,
    }
    kw = gltf_op_kwargs(op, wanted, "IMPORT_SCENE_OT_gltf")
    res["warnings"].extend(kw["warnings"])
    before_objects = _pointers(bpy.data.objects)
    before_actions = _pointers(bpy.data.actions)
    with _in_scene(scene):
        result = op(**kw["kwargs"])
    if "FINISHED" not in result:
        res["ok"] = False
        res["errors"].append(f"glTF import returned {sorted(result)}")
        return res

    new_objs = [o for o in bpy.data.objects if o.as_pointer() not in before_objects]
    res["objects_created"] = sorted(o.name for o in new_objs)
    arms = [o for o in new_objs if o.type == "ARMATURE"]
    meshes = sorted((o for o in new_objs if o.type == "MESH"), key=lambda o: o.name)
    empties = [o for o in new_objs if o.type == "EMPTY"]
    root = next((o for o in empties if ROOT_PROP in o.keys()), None)
    if root is None:
        root = next((o for o in empties if o.parent is None), None)
    arm = next((a for a in arms if any(m.parent is a for m in meshes)), arms[0] if arms else None)

    aid, source = None, None
    if root is not None:
        if root.get(ASSET_PROP):
            aid, source = str(root[ASSET_PROP]), "root property"
        else:
            extras_id = _root_extras(root).get("asset_id")
            if extras_id:
                aid, source = str(extras_id), "root thrum extras"
    if aid is None and res["sidecar"]:
        side = _read_json(res["sidecar"])
        if side and side.get("asset_id"):
            aid, source = str(side["asset_id"]), "sidecar"
    if aid is None:
        stem = os.path.splitext(os.path.basename(glb))[0]
        if stem.endswith(".blender"):
            stem = stem[: -len(".blender")]
        aid, source = stem, "file stem"
        res["warnings"].append(f"no asset id in the GLB or sidecar; using the file stem {stem!r}")

    for obj in ([arm] if arm else []) + meshes + ([root] if root else []):
        obj[ASSET_PROP] = aid
        obj[SIDECAR_PROP] = res["sidecar"] or ""
        obj[SOURCE_PROP] = glb

    for m in meshes:
        name = _ensure_colour_material(m)
        if name:
            res["colour_materials"].append(name)

    res["armature"] = arm.name if arm else None
    res["meshes"] = [m.name for m in meshes]
    res["root"] = root.name if root else None
    res["asset_id"] = aid
    res["asset_id_source"] = source
    res["vertices"] = sum(len(m.data.vertices) for m in meshes)
    res["faces"] = sum(len(m.data.polygons) for m in meshes)
    res["bones"] = len(arm.data.bones) if arm else 0
    res["vertex_groups"] = max((len(m.vertex_groups) for m in meshes), default=0)
    res["actions"] = sorted(a.name for a in bpy.data.actions if a.as_pointer() not in before_actions)
    if arm is None:
        res["ok"] = False
        res["errors"].append("the import produced no armature")
    if not meshes:
        res["ok"] = False
        res["errors"].append("the import produced no mesh")
    if res["vertex_groups"] == 0:
        res["warnings"].append("the mesh has no vertex groups")
    return res


# ---------------------------------------------------------------------------
# export


def _asset_counts(arm, meshes):
    return {
        "vertices": sum(len(m.data.vertices) for m in meshes),
        "faces": sum(len(m.data.polygons) for m in meshes),
        "bones": len(arm.data.bones),
        "vertex_groups": max((len(m.vertex_groups) for m in meshes), default=0),
    }


def _write_sidecar(glb, aid, prior, clips, counts, object_names):
    if prior is None:
        data = {
            "format_version": 1,
            "asset_id": aid,
            "conventions": dict(DEFAULT_CONVENTIONS),
            "def": None,
            "skeleton": None,
            "part_names": [],
            "clips": [],
            "not_in_glb": [],
            "source": "blender",
        }
    else:
        data = dict(prior)
    data["asset_id"] = aid
    data["glb_file"] = os.path.basename(glb)
    data["source"] = "blender"
    data["clips"] = clips
    data["blender"] = {
        "version": bpy.app.version_string,
        "exported_objects": object_names,
        "counts": counts,
    }
    path = os.path.splitext(glb)[0] + ".thrum.json"
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(data, fh, indent=2)
        fh.write("\n")
    return path


@_safe
def bake_action(action_name, asset_id=None, frame_step=1):
    """Bake one action on the asset's armature to plain keyframes on ``<name>_baked``.

    The original action stays as it was. The armature's active action is restored
    afterwards. An existing ``<name>_baked`` action is replaced, since it is a
    derived artifact of this function.
    """
    found = find_asset(asset_id)
    if not found["ok"]:
        return found
    arm = bpy.data.objects[found["armature"]]
    act = bpy.data.actions.get(action_name)
    if act is None:
        return _fail(f"no action named {action_name!r}", asset_id=found["asset_id"])
    target = f"{action_name}{BAKED_SUFFIX}"
    stale = bpy.data.actions.get(target)
    if stale is not None and stale is not act and stale.name.endswith(BAKED_SUFFIX):
        bpy.data.actions.remove(stale)
    ad = arm.animation_data or arm.animation_data_create()
    prev = ad.action
    start = int(round(act.frame_range[0]))
    end = int(round(act.frame_range[1]))
    step = max(1, int(frame_step))
    res = _new(
        True,
        asset_id=found["asset_id"],
        action=action_name,
        baked_action=None,
        frame_range=[start, end],
        step=step,
    )
    try:
        ad.action = act
        before = _pointers(bpy.data.actions)
        with _mode(arm, "POSE"):
            bpy.ops.nla.bake(
                frame_start=start,
                frame_end=end,
                step=step,
                only_selected=False,
                visual_keying=True,
                clear_constraints=False,
                clear_parents=False,
                use_current_action=False,
                clean_curves=False,
                bake_types={"POSE"},
            )
        new_act = ad.action
        if new_act is None or new_act == act or new_act.as_pointer() in before:
            return _fail("the bake did not create a new action", **{k: v for k, v in res.items() if k not in ("ok", "errors", "warnings")})
    except Exception as exc:
        return _fail(f"bake failed: {type(exc).__name__}: {exc}", action=action_name)
    finally:
        ad.action = prev
    new_act.name = target
    res["baked_action"] = new_act.name
    res["fcurves"] = len(_action_fcurves(new_act))
    return res


@_safe
def export_thrum(glb_path, asset_id=None, selected_actions=None, bake=True, notify=True):
    """Export the asset's armature and meshes as a GLB, plus an updated sidecar.

    Only the asset's objects (and the root empty, which carries the asset id) are
    selected. Animation is written from temporary NLA strips, one per chosen
    action, with the NLA track named after the action, so exactly the chosen
    clips go out and the user's actions are not touched. Existing NLA tracks are
    muted during the export and restored afterwards. When the armature has
    constraints or drivers and ``bake`` is set, each chosen action is first baked
    to ``<name>_baked`` and the baked action is what gets exported.

    ``selected_actions=None`` exports every armature action except ``*_baked``.
    """
    found = find_asset(asset_id)
    if not found["ok"]:
        return found
    aid = found["asset_id"]
    arm = bpy.data.objects[found["armature"]]
    mesh_objs = [bpy.data.objects[n] for n in found["meshes"]]
    root = bpy.data.objects.get(found["root"]) if found["root"] else None
    glb = os.path.abspath(glb_path)
    os.makedirs(os.path.dirname(glb), exist_ok=True)
    res = _new(
        True,
        asset_id=aid,
        glb=glb,
        sidecar=None,
        clips=[],
        baked_actions=[],
        exported_objects=[],
        export_mode="none",
        counts={},
        notify=None,
    )

    if selected_actions is None:
        chosen = [a for a in _armature_actions(arm) if not a.name.endswith(BAKED_SUFFIX)]
        if not chosen:
            res["warnings"].append("no armature actions found; exporting the rest pose only")
    else:
        chosen = []
        for name in selected_actions:
            act = bpy.data.actions.get(name)
            if act is None:
                res["errors"].append(f"no action named {name!r}")
            else:
                chosen.append(act)
        if res["errors"]:
            res["ok"] = False
            return res

    needs_bake = bool(bake) and _needs_bake(arm)
    sources = []
    for act in chosen:
        source = act
        if needs_bake:
            baked = bake_action(act.name, asset_id=aid)
            if baked["ok"]:
                source = bpy.data.actions[baked["baked_action"]]
                res["baked_actions"].append(source.name)
            else:
                res["warnings"].append(
                    f"could not bake {act.name}; exporting its keyframes as they are: {'; '.join(baked['errors'])}"
                )
        sources.append((act.name, source))

    if root is not None:
        extras = _root_extras(root)
        extras["asset_id"] = aid
        extras.setdefault("format_version", 1)
        root[ROOT_PROP] = extras

    objs = [arm] + mesh_objs + ([root] if root else [])
    state = _selection_state()
    created_ad = arm.animation_data is None
    ad = arm.animation_data or arm.animation_data_create()
    prev_action = ad.action
    prev_mutes = [(t, t.mute) for t in ad.nla_tracks]
    temp_tracks = []
    export_anims = bool(sources)
    try:
        if export_anims:
            for track, _ in prev_mutes:
                track.mute = True
            ad.action = None
            for clip_name, act in sources:
                track = ad.nla_tracks.new()
                track.name = clip_name
                track.strips.new(act.name, int(round(act.frame_range[0])), act)
                temp_tracks.append(track)
        _select_objects(objs)
        op = _gltf_op("export")
        if op is None:
            raise RuntimeError("the glTF exporter (io_scene_gltf2) is not available in this Blender")
        wanted = {
            "filepath": glb,
            "export_format": "GLB",
            "use_selection": True,
            "export_yup": True,
            "export_skins": True,
            "export_all_influences": False,
            "export_extras": True,
            "export_vertex_color": "ACTIVE",
            "export_active_vertex_color_when_no_material": True,
            "export_morph": True,
            "export_morph_normal": True,
            "export_apply": False,
            "export_cameras": False,
            "export_lights": False,
            "export_animations": export_anims,
            "export_animation_mode": "NLA_TRACKS",
            "export_nla_strips": True,
            "export_force_sampling": True,
            "export_frame_range": False,
            "export_frame_step": 1,
            "export_anim_single_armature": True,
        }
        kw = gltf_op_kwargs(op, wanted, "EXPORT_SCENE_OT_gltf")
        res["warnings"].extend(kw["warnings"])
        if kw["errors"]:
            raise RuntimeError("; ".join(kw["errors"]))
        result = op(**kw["kwargs"])
        if "FINISHED" not in result:
            raise RuntimeError(f"glTF export returned {sorted(result)}")
    except Exception as exc:
        res["ok"] = False
        res["errors"].append(f"export failed: {type(exc).__name__}: {exc}")
        res["traceback"] = traceback.format_exc()
        return res
    finally:
        for track in temp_tracks:
            try:
                ad.nla_tracks.remove(track)
            except Exception:
                pass
        for track, mute in prev_mutes:
            track.mute = mute
        ad.action = prev_action
        if created_ad and len(ad.nla_tracks) == 0 and ad.action is None:
            arm.animation_data_clear()
        _restore_selection(state)

    fps = _fps()
    if abs(fps - SAMPLE_RATE) > 1e-6:
        res["warnings"].append(f"scene fps is {fps:g}; Thrum clips are sampled at {SAMPLE_RATE} per second")
    clips = []
    for clip_name, act in sources:
        start, end = act.frame_range
        frames = int(round(end - start)) + 1
        clips.append({"name": clip_name, "frames": frames, "duration": (frames - 1) / fps if fps else 0.0})
    counts = _asset_counts(arm, mesh_objs)
    res["clips"] = clips
    res["exported_objects"] = [o.name for o in objs]
    res["counts"] = counts
    res["export_mode"] = "NLA_TRACKS" if export_anims else "none"

    prior = None
    prior_path = arm.get(SIDECAR_PROP) or (root.get(SIDECAR_PROP) if root else None)
    if prior_path and os.path.isfile(prior_path):
        prior = _read_json(prior_path)
    elif prior_path:
        res["warnings"].append(f"sidecar recorded on the asset is missing: {prior_path}")
    if prior is None:
        res["warnings"].append(
            "no existing sidecar: wrote a minimal one without def or skeleton; Thrum needs the original sidecar to load this GLB"
        )
    res["sidecar"] = _write_sidecar(glb, aid, prior, clips, counts, res["exported_objects"])

    if notify:
        note = notify_thrum(glb, aid, res["sidecar"])
        res["notify"] = note
        if not note["ok"]:
            res["warnings"].append("refresh notification not delivered: " + "; ".join(note["warnings"] + note["errors"]))
    return res


# ---------------------------------------------------------------------------
# notification


@_safe
def notify_thrum(glb_path, asset_id, sidecar_path=None, url=RPC_URL, timeout=2.0):
    """POST a ``blender.asset_updated`` JSON-RPC notification to Thrum.

    Only loopback hosts are accepted. Connection failures are reported in the
    result and never raised.
    """
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme != "http" or (parsed.hostname or "") not in LOOPBACK_HOSTS:
        return _fail(f"refusing a non-loopback RPC URL: {url}", reached=False)
    payload = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "blender.asset_updated",
        "params": {
            "path": os.path.abspath(glb_path),
            "asset_id": str(asset_id),
            "sidecar": os.path.abspath(sidecar_path) if sidecar_path else None,
        },
    }
    body = json.dumps(payload).encode("utf-8")
    request = urllib.request.Request(url, data=body, headers={"Content-Type": "application/json"}, method="POST")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=float(timeout)) as response:
            text = response.read(4096).decode("utf-8", "replace")
            return _new(True, reached=True, status=response.status, response=text)
    except urllib.error.HTTPError as exc:
        return _new(False, reached=True, status=exc.code, warnings=[f"Thrum answered HTTP {exc.code}"])
    except (urllib.error.URLError, OSError, ValueError) as exc:
        return _new(False, reached=False, warnings=[f"Thrum is not reachable at {url}: {exc}"])


# ---------------------------------------------------------------------------
# round trip


def _measure(arm, meshes):
    lo = [math.inf, math.inf, math.inf]
    hi = [-math.inf, -math.inf, -math.inf]
    vertices = 0
    faces = 0
    groups = {}
    for m in meshes:
        vertices += len(m.data.vertices)
        faces += len(m.data.polygons)
        for v in m.data.vertices:
            for k in range(3):
                lo[k] = min(lo[k], v.co[k])
                hi[k] = max(hi[k], v.co[k])
        names = {vg.index: vg.name for vg in m.vertex_groups}
        for name in names.values():
            groups.setdefault(name, 0.0)
        for v in m.data.vertices:
            for g in v.groups:
                name = names.get(g.group)
                if name is not None:
                    groups[name] += g.weight
    if vertices == 0:
        lo, hi = [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]
    parents = {b.name: (b.parent.name if b.parent else None) for b in arm.data.bones}
    return {"vertices": vertices, "faces": faces, "bbox": [lo, hi], "bones": parents, "groups": groups}


def _data_snapshot():
    return {c: _pointers(getattr(bpy.data, c)) for c in _SNAPSHOT_COLLECTIONS}


def _cleanup_roundtrip(scene, snapshot):
    if scene is not None:
        for obj in list(scene.objects):
            try:
                bpy.data.objects.remove(obj, do_unlink=True)
            except Exception:
                pass
        try:
            bpy.data.scenes.remove(scene)
        except Exception:
            pass
    for coll_name in ("objects", "meshes", "armatures", "actions", "materials", "images", "cameras", "lights"):
        coll = getattr(bpy.data, coll_name)
        for item in list(coll):
            if item.as_pointer() not in snapshot[coll_name]:
                try:
                    coll.remove(item, do_unlink=True)
                except Exception:
                    pass


@_safe
def roundtrip_check(asset_id=None, work_dir=None):
    """Export the asset, re-import the GLB into a temporary scene and compare.

    Compares vertex and polygon counts, the bounding box (1e-4), bone names and
    parents, vertex group names, per-group total weight (relative 1e-3), the
    exported clip names and lengths, and the asset id. The temporary scene and
    the data it created are removed afterwards. Blender splits vertices along
    UV and normal seams, so the vertex count of a Blender-authored mesh can
    differ from the GLB count; that shows up as a failed check, not as an error.
    """
    found = find_asset(asset_id)
    if not found["ok"]:
        return found
    aid = found["asset_id"]
    arm = bpy.data.objects[found["armature"]]
    meshes = [bpy.data.objects[n] for n in found["meshes"]]
    original = _measure(arm, meshes)
    own_dir = work_dir is None
    tmp = tempfile.mkdtemp(prefix="thrum_rt_") if own_dir else os.path.abspath(work_dir)
    os.makedirs(tmp, exist_ok=True)
    glb = os.path.join(tmp, f"{_safe_name(aid)}.roundtrip.glb")
    res = _new(True, asset_id=aid, glb=glb, checks={})
    scene = None
    snapshot = None
    try:
        exported = export_thrum(glb, asset_id=aid, bake=True, notify=False)
        res["warnings"].extend(exported["warnings"])
        if not exported["ok"]:
            res["ok"] = False
            res["errors"].extend(exported["errors"])
            return res
        snapshot = _data_snapshot()
        # Import into the current scene: the glTF importer links to the active
        # collection, so a temporary scene override is not reliable. Everything
        # the import creates is removed again in the cleanup below.
        imported = import_thrum(glb, sidecar_path=exported["sidecar"], scene=None)
        res["warnings"].extend(imported["warnings"])
        if not imported["ok"]:
            res["ok"] = False
            res["errors"].extend(imported["errors"])
            return res
        rt_arm = bpy.data.objects[imported["armature"]]
        rt_meshes = [bpy.data.objects[n] for n in imported["meshes"]]
        copy = _measure(rt_arm, rt_meshes)
        checks = {}

        def add(name, passed, orig_value, rt_value, detail=""):
            checks[name] = {"ok": bool(passed), "original": orig_value, "roundtrip": rt_value, "detail": detail}

        add("vertices", original["vertices"] == copy["vertices"], original["vertices"], copy["vertices"])
        add("polygons", original["faces"] == copy["faces"], original["faces"], copy["faces"])
        bbox_ok = all(
            abs(a - b) <= 1e-4
            for ends_a, ends_b in zip(original["bbox"], copy["bbox"])
            for a, b in zip(ends_a, ends_b)
        )
        add("bounding_box", bbox_ok, original["bbox"], copy["bbox"])
        add("bones", original["bones"] == copy["bones"], original["bones"], copy["bones"])
        add(
            "vertex_groups",
            sorted(original["groups"]) == sorted(copy["groups"]),
            sorted(original["groups"]),
            sorted(copy["groups"]),
        )
        weights_ok = set(original["groups"]) == set(copy["groups"])
        weight_detail = ""
        if weights_ok:
            for name, total in original["groups"].items():
                other = copy["groups"][name]
                if abs(total - other) > 1e-3 * max(abs(total), abs(other), 1e-9):
                    weights_ok = False
                    weight_detail = f"group {name}: {total:.6f} vs {other:.6f}"
                    break
        add("group_weight_totals", weights_ok, None, None, weight_detail)
        expected_clips = sorted((c["name"], c["frames"]) for c in exported["clips"])
        found_clips = sorted(
            (_base_name(a.name), int(round(a.frame_range[1] - a.frame_range[0])) + 1)
            for a in (bpy.data.actions[n] for n in imported["actions"])
        )
        clip_names_ok = [n for n, _ in expected_clips] == [n for n, _ in found_clips]
        clip_frames_ok = clip_names_ok and all(
            abs(e[1] - f[1]) <= 1 for e, f in zip(expected_clips, found_clips)
        )
        add("clip_names", clip_names_ok, [n for n, _ in expected_clips], [n for n, _ in found_clips])
        add("clip_frames", clip_frames_ok, [f for _, f in expected_clips], [f for _, f in found_clips], "tolerance one frame")
        add("asset_id", imported["asset_id"] == aid, aid, imported["asset_id"])
        res["checks"] = checks
        failed = [name for name, c in checks.items() if not c["ok"]]
        res["ok"] = not failed
        res["errors"].extend(f"{name} differs after round trip" for name in failed)
    except Exception as exc:
        res["ok"] = False
        res["errors"].append(f"round trip failed: {type(exc).__name__}: {exc}")
        res["traceback"] = traceback.format_exc()
    finally:
        if snapshot is not None:
            _cleanup_roundtrip(scene, snapshot)
        if own_dir:
            shutil.rmtree(tmp, ignore_errors=True)
    return res


# ---------------------------------------------------------------------------
# scripted edits


def _group_weights(mesh, prefixes):
    """Map each vertex-group name matching ``prefixes`` to {vertex index: weight}."""
    names = {vg.index: vg.name for vg in mesh.vertex_groups if vg.name.lower().startswith(prefixes)}
    out = {}
    for v in mesh.data.vertices:
        for g in v.groups:
            if g.group in names and g.weight > 1e-6:
                out.setdefault(names[g.group], {})[v.index] = g.weight
    return out


def _scale_groups(mesh, prefixes, delta):
    """Scale vertices about each group's weighted centroid by ``1 + delta * weight``."""
    verts = mesh.data.vertices
    touched = set()
    for wmap in _group_weights(mesh, prefixes).values():
        total = sum(wmap.values())
        if total <= 0:
            continue
        centre = Vector((0.0, 0.0, 0.0))
        for i, w in wmap.items():
            centre += verts[i].co * w
        centre /= total
        for i, w in wmap.items():
            scale = 1.0 + delta * w
            verts[i].co = centre + (verts[i].co - centre) * scale
            touched.add(i)
    mesh.data.update()
    return len(touched)


def _raise_head(mesh, arm, amount):
    dz = 0.02 * amount
    best = {}
    for wmap in _group_weights(mesh, RAISE_PREFIXES).values():
        for i, w in wmap.items():
            best[i] = max(best.get(i, 0.0), w)
    verts = mesh.data.vertices
    for i, w in best.items():
        verts[i].co.z += dz * w
    mesh.data.update()
    moved = 0
    if arm is not None and dz != 0.0:
        with _mode(arm, "EDIT"):
            for eb in arm.data.edit_bones:
                if eb.name.lower().startswith(RAISE_PREFIXES):
                    eb.head.z += dz
                    eb.tail.z += dz
                    moved += 1
    return len(best), moved


@_safe
def apply_edit(kind, amount=1.0, asset_id=None):
    """Apply one small, reproducible in-memory edit to the asset.

    ``scale_ears`` / ``fatten_tail`` scale vertices about each group's weighted
    centroid by ``1 + 0.25 * amount * weight``. ``raise_head`` lifts vertices
    weighted to head-like groups by ``0.02 * amount`` in Blender Z and moves the
    matching edit bones the same distance. ``recolor`` multiplies the active colour
    attribute by a tint. ``none`` changes nothing. Nothing is saved; call
    ``export_thrum`` afterwards.
    """
    if kind not in EDIT_KINDS:
        return _fail(f"unknown edit {kind!r}; choose one of {EDIT_KINDS}")
    found = find_asset(asset_id)
    if not found["ok"]:
        return found
    arm = bpy.data.objects[found["armature"]]
    meshes = [bpy.data.objects[n] for n in found["meshes"]]
    mesh = next((m for m in meshes if any(mod.type == "ARMATURE" for mod in m.modifiers)), meshes[0])
    amount = float(amount)
    res = _new(True, kind=kind, amount=amount, asset_id=found["asset_id"], affected_vertices=0, affected_bones=0)
    if kind == "none":
        return res
    if kind == "scale_ears":
        res["affected_vertices"] = _scale_groups(mesh, ("ear",), 0.25 * amount)
    elif kind == "fatten_tail":
        res["affected_vertices"] = _scale_groups(mesh, ("tail",), 0.25 * amount)
    elif kind == "raise_head":
        res["affected_vertices"], res["affected_bones"] = _raise_head(mesh, arm, amount)
    elif kind == "recolor":
        attr = mesh.data.color_attributes.active_color
        if attr is None:
            return _fail("the mesh has no active colour attribute to recolour", asset_id=found["asset_id"])
        tint = (
            1.0,
            min(1.0, max(0.0, 1.0 - 0.35 * amount)),
            min(1.0, max(0.0, 1.0 - 0.6 * amount)),
        )
        elements = 0
        for d in attr.data:
            c = d.color
            d.color = (c[0] * tint[0], c[1] * tint[1], c[2] * tint[2], c[3])
            elements += 1
        mesh.data.update()
        res["affected_vertices"] = len(mesh.data.vertices)
        res["colour_elements"] = elements
        res["tint"] = list(tint)
    return res


# ---------------------------------------------------------------------------
# rendering


def _world_bbox(objs):
    points = []
    for o in objs:
        for v in o.data.vertices:
            points.append(o.matrix_world @ v.co)
    if not points:
        raise ValueError("no mesh vertices to frame")
    lo = Vector((min(p.x for p in points), min(p.y for p in points), min(p.z for p in points)))
    hi = Vector((max(p.x for p in points), max(p.y for p in points), max(p.z for p in points)))
    return lo, hi


def _blender_to_gltf(v):
    return [float(v[0]), float(v[2]), float(-v[1])]


def _bbox_to_gltf(lo, hi):
    corners = [
        _blender_to_gltf((x, y, z))
        for x in (lo[0], hi[0])
        for y in (lo[1], hi[1])
        for z in (lo[2], hi[2])
    ]
    mins = [min(c[k] for c in corners) for k in range(3)]
    maxs = [max(c[k] for c in corners) for k in range(3)]
    return {"min": mins, "max": maxs}


_B2G = None


def _quat_to_gltf(q):
    """Blender rotation quaternion (wxyz) -> glTF rotation (xyzw)."""
    global _B2G
    if _B2G is None:
        _B2G = Matrix(((1.0, 0.0, 0.0), (0.0, 0.0, 1.0), (0.0, -1.0, 0.0)))
    rot = (_B2G @ q.to_matrix() @ _B2G.transposed()).to_quaternion()
    return [float(rot.x), float(rot.y), float(rot.z), float(rot.w)]


def _view_direction(view):
    """Direction from the creature centre to the camera, in Blender coordinates.

    The creature faces -Y in Blender (glTF +Z), so the front camera sits on -Y.
    """
    if view == "front":
        return Vector((0.0, -1.0, 0.0))
    if view == "side":
        return Vector((1.0, 0.0, 0.0))
    if view == "rear":
        return Vector((0.0, 1.0, 0.0))
    if view == "three_quarter":
        yaw, pitch = 0.65, 0.3
        return Vector(
            (
                math.cos(pitch) * math.sin(yaw),
                -math.cos(pitch) * math.cos(yaw),
                math.sin(pitch),
            )
        )
    return Vector((0.0, 0.0, 1.0))  # top


def _pick_engine(requested):
    items = bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items.keys()
    if requested:
        if requested not in items:
            return None, f"render engine {requested!r} is not available; have {sorted(items)}"
        return requested, None
    for candidate in ENGINE_ORDER:
        if candidate in items:
            return candidate, None
    return None, "no render engine is available"


def _make_camera(scene, view, centre, radius, ortho):
    data = bpy.data.cameras.new(f"thrum_cam_{view}")
    if ortho:
        data.type = "ORTHO"
        data.ortho_scale = 2.4 * radius
        distance = 4.0 * radius
    else:
        data.type = "PERSP"
        data.angle = 0.6
        distance = radius / math.tan(data.angle / 2.0) * 1.15
    data.clip_start = 0.01
    data.clip_end = distance + 4.0 * radius + 1.0
    obj = bpy.data.objects.new(f"thrum_cam_{view}", data)
    scene.collection.objects.link(obj)
    direction = _view_direction(view).normalized()
    location = centre + direction * distance
    view_dir = (centre - location).normalized()
    obj.location = location
    obj.rotation_mode = "QUATERNION"
    obj.rotation_quaternion = view_dir.to_track_quat("-Z", "Y")
    return obj, data, distance


@_safe
def render_views(out_dir, asset_id=None, resolution=768, views=VIEWS, engine=None, transparent=True, ortho=True):
    """Render the asset from the standard views to ``<out_dir>/<view>.png``.

    The alpha channel is the silhouette (transparent film). Writes ``views.json``
    with the camera transform, projection and bounding box, in Blender and in
    glTF coordinates. If the chosen engine fails in background mode, the render
    falls back to Workbench and the fallback is recorded as a warning.
    """
    views = tuple(views)
    unknown = [v for v in views if v not in VIEWS]
    if unknown:
        return _fail(f"unknown views: {unknown}")
    found = find_asset(asset_id)
    if not found["ok"]:
        return found
    meshes = [bpy.data.objects[n] for n in found["meshes"]]
    out = os.path.abspath(out_dir)
    os.makedirs(out, exist_ok=True)
    engine_name, note = _pick_engine(engine)
    if engine_name is None:
        return _fail(note, asset_id=found["asset_id"])
    res = _new(True, asset_id=found["asset_id"], out_dir=out, files=[], views_json=os.path.join(out, "views.json"), engine=engine_name)
    scene = bpy.context.scene
    render = scene.render
    saved = {
        "camera": scene.camera,
        "world": scene.world,
        "engine": render.engine,
        "filepath": render.filepath,
        "res_x": render.resolution_x,
        "res_y": render.resolution_y,
        "res_pct": render.resolution_percentage,
        "film": render.film_transparent,
        "format": render.image_settings.file_format,
        "color": render.image_settings.color_mode,
    }
    created = []
    world = bpy.data.worlds.new("thrum_render_world")
    created.append(("worlds", world))
    try:
        bpy.context.view_layer.update()
        lo, hi = _world_bbox(meshes)
        centre = (lo + hi) * 0.5
        radius = max((hi - lo).length * 0.5, 1e-3)
        render.resolution_x = int(resolution)
        render.resolution_y = int(resolution)
        render.resolution_percentage = 100
        render.film_transparent = bool(transparent)
        render.image_settings.file_format = "PNG"
        render.image_settings.color_mode = "RGBA" if transparent else "RGB"
        world.use_nodes = True
        background = world.node_tree.nodes.get("Background")
        if background is not None:
            background.inputs["Color"].default_value = (0.8, 0.8, 0.8, 1.0)
            background.inputs["Strength"].default_value = 1.0
        scene.world = world

        sun_data = bpy.data.lights.new("thrum_sun", "SUN")
        sun_data.energy = 3.0
        sun = bpy.data.objects.new("thrum_sun", sun_data)
        scene.collection.objects.link(sun)
        sun.rotation_mode = "QUATERNION"
        sun.rotation_quaternion = Vector((0.3, 0.5, -1.0)).to_track_quat("-Z", "Y")
        created.append(("objects", sun))
        created.append(("lights", sun_data))

        info = {}
        for view in views:
            cam, cam_data, distance = _make_camera(scene, view, centre, radius, bool(ortho))
            created.append(("objects", cam))
            created.append(("cameras", cam_data))
            scene.camera = cam
            path = os.path.join(out, f"{view}.png")
            render.filepath = path
            try:
                bpy.ops.render.render(write_still=True)
            except RuntimeError as exc:
                if engine_name == "BLENDER_WORKBENCH":
                    raise
                engine_name = "BLENDER_WORKBENCH"
                render.engine = engine_name
                res["engine"] = engine_name
                res["warnings"].append(f"render failed with the requested engine ({exc}); fell back to Workbench")
                bpy.ops.render.render(write_still=True)
            else:
                render.engine = engine_name
            loc_b = [float(x) for x in cam.location]
            quat_b = [float(x) for x in cam.rotation_quaternion]
            dir_b = [float(x) for x in ((centre - cam.location).normalized())]
            info[view] = {
                "file": f"{view}.png",
                "resolution": [int(resolution), int(resolution)],
                "projection": "ORTHO" if ortho else "PERSP",
                "ortho_scale": float(cam_data.ortho_scale) if ortho else None,
                "fov_radians": None if ortho else float(cam_data.angle),
                "distance": float(distance),
                "location": {"blender": loc_b, "gltf": _blender_to_gltf(loc_b)},
                "view_direction": {"blender": dir_b, "gltf": _blender_to_gltf(dir_b)},
                "rotation_quaternion": {
                    "blender_wxyz": quat_b,
                    "gltf_xyzw": _quat_to_gltf(cam.rotation_quaternion),
                },
            }
            res["files"].append(path)
            bpy.data.objects.remove(cam, do_unlink=True)
            bpy.data.cameras.remove(cam_data)
            created = [item for item in created if item[1] is not cam and item[1] is not cam_data]

        bbox_b = {"min": _vec(lo), "max": _vec(hi)}
        bbox_g = _bbox_to_gltf(lo, hi)
        with open(res["views_json"], "w", encoding="utf-8") as fh:
            json.dump(
                {
                    "asset_id": found["asset_id"],
                    "engine": engine_name,
                    "resolution": int(resolution),
                    "transparent": bool(transparent),
                    "projection": "ORTHO" if ortho else "PERSP",
                    "bbox": {"blender": bbox_b, "gltf": bbox_g},
                    "conversion": "gltf = (x, z, -y) of blender; blender = (x, -z, y) of gltf",
                    "views": info,
                },
                fh,
                indent=2,
            )
            fh.write("\n")
    except Exception as exc:
        res["ok"] = False
        res["errors"].append(f"render failed: {type(exc).__name__}: {exc}")
        res["traceback"] = traceback.format_exc()
    finally:
        scene.camera = saved["camera"]
        scene.world = saved["world"]
        render.engine = saved["engine"]
        render.filepath = saved["filepath"]
        render.resolution_x = saved["res_x"]
        render.resolution_y = saved["res_y"]
        render.resolution_percentage = saved["res_pct"]
        render.film_transparent = saved["film"]
        render.image_settings.file_format = saved["format"]
        render.image_settings.color_mode = saved["color"]
        for collection_name, item in created:
            coll = getattr(bpy.data, collection_name)
            try:
                if item.name in coll:
                    coll.remove(item, do_unlink=True)
            except Exception:
                pass
    return res


@_safe
def capture_viewport(path, asset_id=None):
    """Save an OpenGL capture of an open 3D viewport, framed on the asset.

    Needs an interactive window. In background mode it returns ``ok: False``;
    use ``render_views`` there.
    """
    if bpy.app.background:
        return _fail("capture_viewport needs an open 3D viewport; in background mode use render_views")
    found = find_asset(asset_id)
    if not found["ok"]:
        return found
    target = None
    for window in bpy.context.window_manager.windows:
        for area in window.screen.areas:
            if area.type == "VIEW_3D":
                region = next((r for r in area.regions if r.type == "WINDOW"), None)
                if region is not None:
                    target = (window, area, region)
                    break
        if target:
            break
    if target is None:
        return _fail("no 3D viewport is open")
    window, area, region = target
    objs = [bpy.data.objects[found["armature"]]] + [bpy.data.objects[n] for n in found["meshes"]]
    scene = bpy.context.scene
    out = os.path.abspath(path)
    os.makedirs(os.path.dirname(out), exist_ok=True)
    state = _selection_state()
    old_path = scene.render.filepath
    try:
        _select_objects(objs)
        with bpy.context.temp_override(window=window, area=area, region=region):
            bpy.ops.view3d.view_selected()
            scene.render.filepath = out
            bpy.ops.render.opengl(write_still=True)
    finally:
        scene.render.filepath = old_path
        _restore_selection(state)
    res = _new(True, path=out, asset_id=found["asset_id"])
    if not os.path.isfile(out):
        res["ok"] = False
        res["errors"].append(f"the viewport capture was not written to {out}")
    return res


# ---------------------------------------------------------------------------
# notification helper for callers that only have a result dict


def notify_from_result(result, url=RPC_URL, timeout=2.0):
    """Send the refresh notification for an ``export_thrum`` result dict."""
    if not result.get("ok"):
        return _fail("the export did not succeed; nothing to announce")
    return notify_thrum(result["glb"], result["asset_id"], result.get("sidecar"), url=url, timeout=timeout)
