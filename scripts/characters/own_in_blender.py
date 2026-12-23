"""Runs inside Blender (see own.py): take the CHARACTER collection out of a file, which is not changed."""
import json, sys
from pathlib import Path
import bpy
import numpy as np
from mathutils.kdtree import KDTree

out = Path(sys.argv[sys.argv.index("--") + 1])
notes, meshes, materials = [], [], {}


def stop(why):
    (out / "report.json").write_text(json.dumps({"error": why}))
    sys.exit(0)


mine = bpy.data.collections.get("CHARACTER")
if not mine or not any(o.type == "MESH" for o in mine.all_objects):
    stop("there is no mesh in a collection called CHARACTER")
rig = next((o for o in bpy.data.objects if o.type == "ARMATURE" and "Head" in o.data.bones and "pelvis" in o.data.bones), None)
if not rig:
    stop("the skeleton is gone: start from the kit's file (scripts/characters/kit.py)")
rig.data.pose_position = "REST"
view = bpy.context.view_layer
bones = {b.name for b in rig.data.bones}


def weights_of(o, me):
    """Per vertex its (bone, weight) pairs, from the object's vertex groups."""
    names = {g.index: g.name for g in o.vertex_groups if g.name in bones}
    return [sorted(((names[g.group], g.weight) for g in v.groups if g.group in names and g.weight > 1e-4), key=lambda x: -x[1])[:4] for v in me.vertices]


bare = bpy.data.objects.get("Bare body")
near = None


def borrowed(p):
    """The weights of the bare body around a point."""
    global near
    if near is None:
        if not bare:
            stop("an object has no weights, and the Bare body they would be taken from is gone")
        tree = KDTree(len(bare.data.vertices))
        for v in bare.data.vertices:
            tree.insert(bare.matrix_world @ v.co, v.index)
        tree.balance()
        near = tree, weights_of(bare, bare.data)
    sums = {}
    for _, i, d in near[0].find_n(p, 5):
        for b, w in near[1][i]:
            sums[b] = sums.get(b, 0) + w / (d + 0.004)
    return sorted(sums.items(), key=lambda x: -x[1])[:4]


def upstream(socket):
    """The image a socket is fed from, if any, and whether it comes as one channel of it."""
    split, seen = False, set()
    while socket.links:
        n = socket.links[0].from_node
        if n in seen:
            break
        seen.add(n)
        if n.type == "TEX_IMAGE":
            return n.image, split
        split |= n.type in ("SEPARATE_COLOR", "SEPRGB")
        socket = next((s for s in n.inputs if s.links), None)
        if socket is None:
            break
    return None, split


def save(image, name):
    file = out / f"{name}.png"
    copy = image.copy()
    copy.filepath_raw, copy.file_format = str(file), "PNG"
    copy.save()
    bpy.data.images.remove(copy)
    return file.name


def describe(m):
    if m.name in materials:
        return
    d = materials[m.name] = {"color": [0.6, 0.6, 0.6], "roughness": 0.7, "metal": 0.0}
    b = next((n for n in m.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None) if m.use_nodes else None
    if not b:
        notes.append(f"material {m.name} has no Principled BSDF: it becomes plain")
        d["color"] = list(m.diffuse_color[:3])
        return
    k = len(materials)
    image, _ = upstream(b.inputs["Base Color"])
    if image and image.has_data | bool(image.packed_file) | bool(image.filepath):
        d["color_image"] = save(image, f"color{k}")
    elif b.inputs["Base Color"].links:
        notes.append(f"material {m.name}: only an image or a plain colour can go in Base Color; bake it to an image first")
    d["color"] = list(b.inputs["Base Color"].default_value[:3])
    d["roughness"], d["metal"] = b.inputs["Roughness"].default_value, b.inputs["Metallic"].default_value
    for key, socket in (("roughness_image", "Roughness"), ("metal_image", "Metallic"), ("normal_image", "Normal")):
        image, split = upstream(b.inputs[socket])
        if image:
            d[key] = save(image, f"{key[:-6]}{k}")
            d[key + "_packed"] = split


for o in sorted((o for o in mine.all_objects if o.type == "MESH"), key=lambda o: o.name):
    for m in o.modifiers:
        if m.type == "ARMATURE":
            m.show_viewport = False
    view.update()
    now = o.evaluated_get(bpy.context.evaluated_depsgraph_get())
    me = bpy.data.meshes.new_from_object(now, preserve_all_data_layers=True, depsgraph=bpy.context.evaluated_depsgraph_get())
    me.transform(o.matrix_world)
    if o.matrix_world.determinant() < 0:
        me.flip_normals()
    if not me.polygons:
        continue
    me.calc_loop_triangles()
    at = np.array([v.co[:] for v in me.vertices])
    pairs = weights_of(o, me)
    missing = [i for i, w in enumerate(pairs) if not w]
    for i in missing:
        pairs[i] = borrowed(me.vertices[i].co)
    if missing:
        notes.append(f"{o.name}: weights taken from the bare body" + ("" if len(missing) == len(pairs) else f" for {len(missing)} of {len(pairs)} points"))
    layer = me.uv_layers.active
    if not layer:
        notes.append(f"{o.name} has no UV map: images cannot be laid on it")
    uv = np.zeros((len(me.loops), 2), np.float32)
    if layer:
        flat = np.zeros(len(me.loops) * 2, np.float32)
        layer.data.foreach_get("uv", flat)
        uv = flat.reshape(-1, 2)
    normal = np.array([n.vector[:] for n in me.corner_normals])
    loops = np.array([t.loops[:] for t in me.loop_triangles])
    owner = np.array([t.material_index for t in me.loop_triangles])
    vert = np.array([l.vertex_index for l in me.loops])
    # An edge with a face on one side only: cloth, whose inside shows.
    sides = {}
    for f in me.polygons:
        for e in f.edge_keys:
            sides[e] = sides.get(e, 0) + 1
    open_ = sum(1 for n in sides.values() if n == 1) > 0
    slots = [m for m in me.materials] or [None]
    for k, m in enumerate(slots):
        mine_ = loops[owner == k]
        if not len(mine_):
            continue
        if m is None:
            m = bpy.data.materials.get("plain") or bpy.data.materials.new("plain")
        describe(m)
        c = mine_.ravel()
        key = np.c_[vert[c], np.round(uv[c] * 16384), np.round(normal[c] * 512)].astype(np.int64)
        _, first, number = np.unique(key, axis=0, return_index=True, return_inverse=True)
        c = c[first]
        name = f"m{len(meshes)}"
        w = [pairs[i] for i in vert[c]]
        joints = sorted({b for x in w for b, _ in x})
        J, W = np.zeros((len(c), 4), int), np.zeros((len(c), 4))
        for i, x in enumerate(w):
            for q, (b, s) in enumerate(x):
                J[i, q], W[i, q] = joints.index(b), s
        swap = lambda a: np.c_[a[:, 0], a[:, 2], -a[:, 1]]
        np.savez(out / f"{name}.npz", p=swap(at[vert[c]]), n=swap(normal[c]), uv=np.c_[uv[c][:, 0], 1 - uv[c][:, 1]], j=J, w=W / W.sum(1, keepdims=True), t=number.reshape(-1, 3))
        meshes.append({"file": f"{name}.npz", "object": o.name, "material": m.name, "joints": joints, "open": open_, "triangles": len(mine_)})

(out / "report.json").write_text(json.dumps({"body": bpy.context.scene.get("thrum_body", "male"), "meshes": meshes, "materials": materials, "notes": notes}))
