# Run: blender --background --factory-startup --python drop_test.py -- <fixture_dir>
# Generates its own fixtures, then calls the add-on's drop operator with the
# same file lists OpenPoly puts in its drag payload.
import os
import sys

import bpy

here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(here))
import openpoly_drop as opx  # noqa: E402

out = sys.argv[sys.argv.index("--") + 1]
os.makedirs(out, exist_ok=True)
opx.register()


def img(name, w=8, h=8, hdr=False):
    p = os.path.join(out, name)
    im = bpy.data.images.new(name, w, h, float_buffer=hdr)
    im.filepath_raw = p
    im.file_format = "HDR" if hdr else "PNG"
    im.save()
    bpy.data.images.remove(im)
    return p


def drop(paths):
    d = os.path.dirname(paths[0])
    return bpy.ops.openpoly.import_drop(
        directory=d, files=[{"name": os.path.basename(p)} for p in paths])


fails = []
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_cube_add()
mat_files = [img(f"Bricks059_1K-PNG_{r}.png") for r in ("Color", "NormalGL", "Roughness", "AmbientOcclusion", "Displacement")]
mat_files.append(img("Bricks059.png"))  # preview, must be ignored
assert drop(mat_files) == {"FINISHED"}
m = bpy.data.materials.get("Bricks059")
if not m:
    fails.append("material not created: %s" % [x.name for x in bpy.data.materials])
else:
    kinds = sorted(n.bl_idname for n in m.node_tree.nodes)
    texs = [n for n in m.node_tree.nodes if n.bl_idname == "ShaderNodeTexImage"]
    if len(texs) != 5:
        fails.append("expected 5 texture nodes, got %d" % len(texs))
    for k in ("ShaderNodeNormalMap", "ShaderNodeDisplacement", "ShaderNodeMix"):
        if k not in kinds:
            fails.append("missing " + k)
    if bpy.context.active_object.data.materials[0] != m:
        fails.append("material not assigned to selection")
    print("MATERIAL OK nodes:", kinds)

hdr = img("studio_small_09_1k.hdr", 16, 8, hdr=True)
assert drop([hdr]) == {"FINISHED"}
w = bpy.context.scene.world
if not any(n.bl_idname == "ShaderNodeTexEnvironment" for n in w.node_tree.nodes):
    fails.append("world has no environment texture")
print("WORLD OK", w.name)

# Model: export a cube as glTF then drop it.
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_monkey_add()
glb = os.path.join(out, "Suzanne.glb")
bpy.ops.export_scene.gltf(filepath=glb)
obj = os.path.join(out, "Suzanne.obj")
bpy.ops.wm.obj_export(filepath=obj)
bpy.ops.wm.read_factory_settings(use_empty=True)
assert drop([glb]) == {"FINISHED"}
if not [o for o in bpy.data.objects if o.type == "MESH"]:
    fails.append("glb import produced no mesh")
n = len(bpy.data.objects)
assert drop([obj]) == {"FINISHED"}
if len(bpy.data.objects) <= n:
    fails.append("obj import produced no object")
print("MODELS OK", [o.name for o in bpy.data.objects])

print("RESULT", "FAIL " + "; ".join(fails) if fails else "PASS")
sys.exit(1 if fails else 0)
