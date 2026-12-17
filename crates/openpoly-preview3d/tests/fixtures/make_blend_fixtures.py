# Generates the .blend test fixtures for openpoly-preview3d.
#
#   blender --background --factory-startup --python make_blend_fixtures.py -- <out_dir>
#
# Writes into <out_dir>:
#   uv_tex.blend       plane with a UV map, two materials (a Principled BSDF
#                      with an image texture on Base Color and one with a
#                      normal map), uncompressed
#   uv_tex_zstd.blend  the same scene saved with "Compress" (Zstandard)
#   checker.png        the 4x4 texture both materials reference (relative path)
#   packed.blend       one cube whose texture is packed into the file, zstd
import bpy
import os
import sys

out = os.path.abspath(sys.argv[sys.argv.index("--") + 1] if "--" in sys.argv else ".")
os.makedirs(out, exist_ok=True)

bpy.ops.wm.read_factory_settings(use_empty=True)

# 4x4 checker image saved next to the .blend.
img = bpy.data.images.new("checker", 4, 4)
px = []
for y in range(4):
    for x in range(4):
        on = (x + y) % 2 == 0
        px += [1.0, 0.0, 0.0, 1.0] if on else [0.0, 0.0, 1.0, 1.0]
img.pixels = px
png = os.path.join(out, "checker.png")
img.filepath_raw = png
img.file_format = "PNG"
img.save()


def principled(name, image, socket):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    nt = m.node_tree
    bsdf = nt.nodes["Principled BSDF"]
    bsdf.inputs["Base Color"].default_value = (0.2, 0.4, 0.6, 1.0)
    tex = nt.nodes.new("ShaderNodeTexImage")
    tex.image = image
    if socket == "Normal":
        nm = nt.nodes.new("ShaderNodeNormalMap")
        nt.links.new(tex.outputs["Color"], nm.inputs["Color"])
        nt.links.new(nm.outputs["Normal"], bsdf.inputs["Normal"])
    else:
        nt.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
    return m


# Plane of 2 quads: face 0 uses material 0 (colour map), face 1 material 1.
mesh = bpy.data.meshes.new("Strip")
mesh.from_pydata([(0, 0, 0), (1, 0, 0), (2, 0, 0), (0, 1, 0), (1, 1, 0), (2, 1, 0)], [], [(0, 1, 4, 3), (1, 2, 5, 4)])
uv = mesh.uv_layers.new(name="UVMap")
for poly in mesh.polygons:
    for li in poly.loop_indices:
        co = mesh.vertices[mesh.loops[li].vertex_index].co
        uv.data[li].uv = (co.x / 2.0, co.y)
mesh.materials.append(principled("ColorMat", img, "Base Color"))
mesh.materials.append(principled("NormalMat", img, "Normal"))
mesh.polygons[1].material_index = 1
ob = bpy.data.objects.new("Strip", mesh)
bpy.context.scene.collection.objects.link(ob)

# Store the image path relative to the .blend ("//checker.png").
img.filepath = "//checker.png"
bpy.ops.wm.save_as_mainfile(filepath=os.path.join(out, "uv_tex.blend"), compress=False, relative_remap=True)
bpy.ops.wm.save_as_mainfile(filepath=os.path.join(out, "uv_tex_zstd.blend"), compress=True, relative_remap=True)

# Packed texture on a cube, compressed.
bpy.ops.wm.read_factory_settings(use_empty=True)
img2 = bpy.data.images.load(png)
img2.pack()
img2.filepath = "//missing_on_disk.png"
bpy.ops.mesh.primitive_cube_add()
cube = bpy.context.active_object
cube.data.materials.append(principled("Packed", img2, "Base Color"))
bpy.ops.wm.save_as_mainfile(filepath=os.path.join(out, "packed.blend"), compress=True)
print("FIXTURES", out)
