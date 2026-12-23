"""An example of a character of one's own, made from the kit's by script instead of by hand:

    blender --background out/kit/character_male.blend --python scripts/characters/example_brute.py -- out/kit/brute.blend
    python scripts/characters/own.py out/kit/brute.blend --like smith

It swells the hands, forearms, boots and shoulders around the same bones, which is as far as proportions
can go without touching the skeleton, repaints the clothes, and adds shoulder plates that come with
no weights and no picture, as something freshly sculpted would.
"""
import math, sys
import bpy
import numpy as np
from mathutils import Matrix, Vector

rig = bpy.data.objects["Rig"]
bone = {b.name: b for b in rig.data.bones}
at = lambda n: np.array(bone[n].head_local[:])
FINGERS = ("thumb", "index", "middle", "ring", "pinky")


def swell(o):
    """Move every point away from its bones, by how much it hangs on each."""
    names = {g.index: g.name for g in o.vertex_groups}
    for v in o.data.vertices:
        p = np.array(v.co[:])
        move = np.zeros(3)
        for g in v.groups:
            n = names[g.group]
            side = n[-2:]
            part = n[:-2] if side in ("_l", "_r") else n
            if part == "hand" or part.startswith(FINGERS):
                move += g.weight * (p - at("hand" + side)) * 0.42
            elif part in ("lowerarm", "upperarm"):
                a, b = (at("lowerarm" + side), at("hand" + side)) if part == "lowerarm" else (at("upperarm" + side), at("lowerarm" + side))
                u = np.clip((p - a) @ (b - a) / ((b - a) @ (b - a)), 0, 1)
                fat = 0.2 + 0.3 * u if part == "lowerarm" else 0.34 - 0.14 * u
                move += g.weight * (p - (a + (b - a) * u)) * fat
            elif part in ("calf", "foot", "ball"):
                a = at("foot" + side)
                low = np.clip(1 - (p[2] - a[2]) / 0.34, 0, 1)
                move += g.weight * np.array([p[0] - a[0], (p[1] - a[1]) * 0.8, max(p[2] - 0.02, 0) * 0.12]) * (0.12 + 0.3 * low)
            elif part in ("spine_02", "spine_03", "clavicle"):
                high = np.clip((p[2] - at("spine_02")[2]) / 0.3, 0, 1)
                move += g.weight * np.array([p[0] * 0.2, p[1] * 0.16, 0]) * (0.4 + 0.6 * high)
            elif part in ("Head", "neck_01"):
                move += g.weight * (p - at("neck_01")) * -0.06
        v.co = Vector(p + move)
    o.data.update()


mine = bpy.data.collections["CHARACTER"]
for o in mine.objects:
    swell(o)

# Repaint: turn the green of the clothes to a worn red.
image = next(n.image for n in bpy.data.materials["ranger"].node_tree.nodes if n.type == "TEX_IMAGE" and n.image.colorspace_settings.name == "sRGB")
px = np.array(image.pixels[:], np.float32).reshape(-1, 4)
r, g, b = px[:, 0].copy(), px[:, 1].copy(), px[:, 2].copy()
green = np.clip((g - np.maximum(r, b)) * 6, 0, 1)
for k, c in enumerate((g * 1.05, g * 0.2 + r * 0.1, g * 0.17 + b * 0.1)):
    px[:, k] = px[:, k] * (1 - green) + c * green
image.pixels = px.ravel()
image.pack()

steel = bpy.data.materials.new("steel")
steel.use_nodes = True
s = next(n for n in steel.node_tree.nodes if n.type == "BSDF_PRINCIPLED")
s.inputs["Base Color"].default_value, s.inputs["Metallic"].default_value, s.inputs["Roughness"].default_value = (0.36, 0.35, 0.38, 1), 0.9, 0.4
for side in (1, -1):
    shoulder = at("upperarm_l" if side > 0 else "upperarm_r")
    for k in range(3):  # three plates, one over the other
        bpy.ops.mesh.primitive_uv_sphere_add(segments=16, ring_count=8, radius=0.13 - 0.012 * k)
        o = bpy.context.object
        o.name = f"Plate {'left' if side > 0 else 'right'} {k + 1}"
        for v in o.data.vertices:
            v.co.z = max(v.co.z, -0.012) * 0.72
        o.matrix_world = Matrix.Translation(shoulder + np.array([side * (0.02 + 0.05 * k), 0, 0.06 - 0.022 * k])) @ Matrix.Rotation(side * math.radians(18 + 17 * k), 4, "Y") @ Matrix.Diagonal((1.0, 1.12, 1.0, 1.0))
        o.data.materials.append(steel)
        for c in list(o.users_collection):
            c.objects.unlink(o)
        mine.objects.link(o)

bpy.ops.wm.save_as_mainfile(filepath=str(sys.argv[sys.argv.index("--") + 1]), compress=True)
