"""Runs inside Blender (see animals.py): one animated FBX to GLB."""
import sys
import bpy

src, out = sys.argv[sys.argv.index("--") + 1:]
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.context.scene.render.fps = 24
bpy.ops.import_scene.fbx(filepath=src)
for o in [o for o in bpy.context.scene.objects if o.type not in ("MESH", "ARMATURE")]:
    bpy.data.objects.remove(o)
for m in bpy.data.materials:  # old exports are see-through by accident
    if m.use_nodes:
        for n in m.node_tree.nodes:
            if n.type == "BSDF_PRINCIPLED":
                n.inputs["Alpha"].default_value = 1.0
bpy.ops.export_scene.gltf(filepath=out, export_format="GLB", export_animations=True, export_animation_mode="ACTIONS", export_force_sampling=True, export_yup=True)
print("CLIPS", [a.name for a in bpy.data.actions])
