"""Runs inside Blender (see kit.py): make the file to start a character of one's own from."""
import json, sys
from pathlib import Path
import bpy
import numpy as np

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from parts import unpack

body, src, out = sys.argv[sys.argv.index("--") + 1:]
src = Path(src)
HOW_TO = f"""YOUR OWN CHARACTER
==================

Everything in the collection CHARACTER goes into the game; nothing else does. It starts out holding a
finished character, so that you can change one thing at a time, or delete it all and bring your own.

  1. Model, sculpt, paint, import: whatever ends up in CHARACTER. Any number of objects.
     Keep to the pose and size you see: arms out, feet on the floor, facing you in front view.
  2. Try the moves: select Rig, open the Action Editor and pick one ("sword_combo", "jog").
     The rest pose is under Rig > Data > Rest Position.
  3. Save under a name of its own, and from C:\\dev\\thrum run

         python scripts/characters/own.py path\\to\\yours.blend

     Reload the yard on your phone, tap People, and it is among the looks.

What you need not worry about
  - Attaching to the skeleton. An object without weights gets them from the bare body in REFERENCE,
    point by nearest point. Paint your own where that is not good enough (skirts, big shoulders).
  - Modifiers: they are applied on the way out. Your file is never changed.
  - Scale and rotation of objects: they are applied too.

What to keep in mind
  - One material, one set of images: Principled BSDF with an image, or a plain colour, in Base Color.
    Roughness, Metallic and a Normal Map are used if they are there.
  - Do not move the bones. Hands, boots, shoulders and heads can be any size around the same joints.
  - Phones: stay under some 40,000 triangles in all.
"""

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.render.fps = 30
scene["thrum_body"] = body
bpy.ops.import_scene.gltf(filepath=str(src / f"{body}_rig.glb"), bone_heuristic="TEMPERANCE")
rig = next(o for o in scene.objects if o.type == "ARMATURE")
for o in [o for o in scene.objects if o.type == "MESH"]:
    bpy.data.objects.remove(o)
for c in [c for c in bpy.data.collections if c.name.startswith("glTF")]:
    bpy.data.collections.remove(c)
rig.name = "Rig"
rig.show_in_front = True
rig.data.display_type = "STICK"
for a in bpy.data.actions:
    a.use_fake_user = True
for t in list(rig.animation_data.nla_tracks):
    rig.animation_data.nla_tracks.remove(t)
rig.animation_data.action = None
for b in rig.pose.bones:
    b.matrix_basis.identity()


def collection(name, color):
    c = bpy.data.collections.new(name)
    c.color_tag = color
    scene.collection.children.link(c)
    return c


skeleton, mine, reference = collection("SKELETON", "COLOR_05"), collection("CHARACTER", "COLOR_04"), collection("REFERENCE", "COLOR_01")
for c in list(rig.users_collection):
    c.objects.unlink(rig)
skeleton.objects.link(rig)

parts, bones, covers = unpack((src / f"{body}_parts.bin").read_bytes())
images = json.loads((src / "manifest.json").read_text())["materials"]
TINT = {"hair_1": (0.45, 0.29, 0.18), "hair_2": (0.45, 0.29, 0.18)}


def material(name):
    if name in bpy.data.materials:
        return bpy.data.materials[name]
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    n, link = m.node_tree.nodes, m.node_tree.links.new
    bsdf = next(x for x in n if x.type == "BSDF_PRINCIPLED")

    def image(file, y, data=False):
        t = n.new("ShaderNodeTexImage")
        t.image = bpy.data.images.load(str(src / file), check_existing=True)
        if data:
            t.image.colorspace_settings.name = "Non-Color"
        t.image.pack()
        t.location = (-700, y)
        return t

    color = image(images[name]["color"][0], 300)
    if name in TINT:
        # Hair is painted in greys and tinted: do that to the picture itself, to paint on from there.
        i = color.image
        px = np.array(i.pixels[:], np.float32).reshape(-1, 4)
        px[:, :3] *= TINT[name]
        i.pixels = px.ravel()
        i.pack()
    link(color.outputs["Color"], bsdf.inputs["Base Color"])
    orm = image(images[name]["orm"], 0, True)
    split = n.new("ShaderNodeSeparateColor")
    split.location = (-350, 0)
    link(orm.outputs["Color"], split.inputs["Color"])
    link(split.outputs["Green"], bsdf.inputs["Roughness"])
    link(split.outputs["Blue"], bsdf.inputs["Metallic"])
    if images[name]["normal"]:
        bump = n.new("ShaderNodeNormalMap")
        bump.location = (-350, -300)
        link(image(images[name]["normal"], -300, True).outputs["Color"], bump.inputs["Color"])
        link(bump.outputs["Normal"], bsdf.inputs["Normal"])
    return m


def add(part, where, name, keep=None):
    v, t = part["v"], part["t"]
    if part["lined"]:  # the inside of the cloth is made again on the way out
        v, t = v[:len(v) // 2], t[:len(t) // 2]
    if keep is not None:
        t = t[keep[t].any(1)]
    # Join what was split along seams of the texture, so that it can be sculpted in one piece.
    spots, first, spot = np.unique(np.round(v["pos"], 5), axis=0, return_index=True, return_inverse=True)
    spot = spot.ravel()
    faces = spot[t]
    good = (faces[:, 0] != faces[:, 1]) & (faces[:, 1] != faces[:, 2]) & (faces[:, 0] != faces[:, 2])
    faces, t = faces[good], t[good]
    used = np.unique(faces)
    number = np.full(len(spots), -1)
    number[used] = np.arange(len(used))
    p = v["pos"][first[used]]
    me = bpy.data.meshes.new(name)
    me.from_pydata(np.c_[p[:, 0], -p[:, 2], p[:, 1]].tolist(), [], number[faces].tolist())
    corners = t.ravel()
    uv = me.uv_layers.new(name="UVMap")
    st = v["uv"][corners].astype(np.float32)
    st[:, 1] = 1 - st[:, 1]
    uv.data.foreach_set("uv", st.ravel())
    n = v["normal"][corners]
    me.polygons.foreach_set("use_smooth", [True] * len(me.polygons))
    me.normals_split_custom_set(np.c_[n[:, 0], -n[:, 2], n[:, 1]].tolist())
    me.materials.append(material(part["material"]))
    o = bpy.data.objects.new(name, me)
    where.objects.link(o)
    groups = {}
    for i, k in enumerate(first[used]):
        for j, w in zip(v["joints"][k], v["weights"][k]):
            if w > 1e-3:
                g = groups.setdefault(int(j), None) or o.vertex_groups.new(name=bones[j])
                groups[int(j)] = g
                g.add([i], float(w), "ADD")
    o.parent = rig
    o.modifiers.new("Rig", "ARMATURE").object = rig
    return o


named = {}
for p in parts:
    named.setdefault(p["id"], p)
worn = ["ranger_body", "ranger_arms", "ranger_legs", "ranger_feet", "ranger_belts", "ranger_bracers"]
bits = sum(1 << covers.index(w) for w in worn if w in covers)
skin = named["skin"]
add(skin, mine, "Head and hands", keep=(skin["cover"] & bits) == 0)
for id in ["eyes", "brows", "hair_simpleparted" if body == "male" else "hair_buns", *worn]:
    add(named[id], mine, id.replace("ranger_", "").replace("hair_simpleparted", "hair").replace("hair_buns", "hair").capitalize())
bare = add(skin, reference, "Bare body")
bare.hide_render = True
reference.hide_viewport = False
bpy.context.view_layer.layer_collection.children["REFERENCE"].hide_viewport = True

text = bpy.data.texts.new("READ ME FIRST")
text.write(HOW_TO)
bpy.data.orphans_purge(do_recursive=False)
Path(out).parent.mkdir(parents=True, exist_ok=True)
bpy.ops.wm.save_as_mainfile(filepath=out, compress=True)
print(f"KIT {out}: {len(bpy.data.actions)} moves, {len(rig.data.bones)} bones, {len(mine.objects)} objects")
