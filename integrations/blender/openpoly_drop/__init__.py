# SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
"""OpenPoly drop importer for Blender 4.2+.

OpenPoly drags an asset's real files (CF_HDROP). Blender passes dropped
files to registered FileHandlers; this add-on imports them as:
  * models (.glb/.gltf/.fbx/.obj/.blend/.usd*) -> objects in the scene
  * PBR texture maps -> one Principled BSDF material (assigned to the
    selected objects)
  * .hdr/.exr (single file) -> world environment
"""

import os
import re

import bpy

bl_info = {
    "name": "OpenPoly Drop Importer",
    "author": "OpenPoly contributors",
    "version": (1, 0, 0),
    "blender": (4, 2, 0),
    "location": "Drag assets from OpenPoly into the 3D Viewport",
    "category": "Import-Export",
}

MODEL_EXT = {".glb", ".gltf", ".fbx", ".obj", ".blend", ".usd", ".usda", ".usdc", ".usdz", ".stl", ".ply"}
IMAGE_EXT = {".png", ".jpg", ".jpeg", ".tif", ".tiff", ".tga", ".bmp", ".webp", ".exr", ".hdr"}
HDRI_EXT = {".hdr", ".exr"}

# Map role -> name tokens (lower case, matched as whole tokens).
ROLES = [
    ("arm", ["arm"]),
    ("normal", ["normal", "nrm", "nor", "normalgl", "normaldx", "nor_gl", "nor_dx"]),
    ("roughness", ["roughness", "rough", "rgh"]),
    ("gloss", ["gloss", "glossiness"]),
    ("metal", ["metalness", "metallic", "metal", "mtl"]),
    ("ao", ["ao", "ambientocclusion", "occlusion"]),
    ("displacement", ["displacement", "disp", "height", "bump"]),
    ("opacity", ["opacity", "alpha", "mask"]),
    ("emission", ["emission", "emissive"]),
    ("color", ["color", "colour", "basecolor", "base_color", "albedo", "diffuse", "diff", "col"]),
]
PREVIEW_TOKENS = {"preview", "thumb", "thumbnail", "render", "sphere", "cube", "flat"}


def tokens(path):
    stem = os.path.splitext(os.path.basename(path))[0].lower()
    return [t for t in re.split(r"[_\-\s.]+", stem) if t]


def classify_map(path):
    toks = tokens(path)
    if any(t in PREVIEW_TOKENS for t in toks):
        return None
    joined = "_".join(toks)
    for role, names in ROLES:
        for n in names:
            if n in toks or ("_" in n and n in joined):
                return role
    return None


def asset_name(paths):
    # Keep the file's own case (BrickWall002, not brickwall002).
    stem = os.path.splitext(os.path.basename(paths[0]))[0]
    toks = [t for t in re.split(r"[_\-\s.]+", stem) if t]
    out = []
    for t in toks:
        t_low = t.lower()
        if classify_map("x_" + t_low + ".png") or re.fullmatch(r"\d+k(-\w+)?|jpg|png|exr", t_low):
            break
        out.append(t)
    return "_".join(out) or stem


def split_drop(paths):
    models = [p for p in paths if os.path.splitext(p)[1].lower() in MODEL_EXT]
    images = [p for p in paths if os.path.splitext(p)[1].lower() in IMAGE_EXT]
    maps = {}
    for p in images:
        role = classify_map(p)
        if role and role not in maps:
            maps[role] = p
    hdris = [p for p in images if os.path.splitext(p)[1].lower() in HDRI_EXT and not classify_map(p)]
    return models, maps, hdris


def import_model(path):
    ext = os.path.splitext(path)[1].lower()
    before = set(bpy.data.objects)
    if ext in {".glb", ".gltf"}:
        bpy.ops.import_scene.gltf(filepath=path)
    elif ext == ".fbx":
        bpy.ops.import_scene.fbx(filepath=path)
    elif ext == ".obj":
        bpy.ops.wm.obj_import(filepath=path)
    elif ext in {".usd", ".usda", ".usdc", ".usdz"}:
        bpy.ops.wm.usd_import(filepath=path)
    elif ext == ".stl":
        bpy.ops.wm.stl_import(filepath=path)
    elif ext == ".ply":
        bpy.ops.wm.ply_import(filepath=path)
    elif ext == ".blend":
        with bpy.data.libraries.load(path, link=False) as (src, dst):
            dst.objects = list(src.objects)
        coll = bpy.context.scene.collection
        for ob in dst.objects:
            if ob is not None and ob.name not in coll.objects:
                coll.objects.link(ob)
    return [o for o in bpy.data.objects if o not in before]


def _tex(nodes, path, x, y, non_color):
    n = nodes.new("ShaderNodeTexImage")
    n.image = bpy.data.images.load(path, check_existing=True)
    if non_color:
        n.image.colorspace_settings.name = "Non-Color"
    n.location = (x, y)
    return n


def build_material(name, maps):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    nt = mat.node_tree
    nodes, links = nt.nodes, nt.links
    bsdf = nodes.get("Principled BSDF")
    out = nodes.get("Material Output")
    coord = nodes.new("ShaderNodeTexCoord")
    coord.location = (-1200, 0)
    mapping = nodes.new("ShaderNodeMapping")
    mapping.location = (-1000, 0)
    links.new(coord.outputs["UV"], mapping.inputs["Vector"])
    y = 400

    def tex(role, non_color=True):
        nonlocal y
        n = _tex(nodes, maps[role], -700, y, non_color)
        n.label = role
        links.new(mapping.outputs["Vector"], n.inputs["Vector"])
        y -= 300
        return n

    if "color" in maps:
        c = tex("color", non_color=False)
        if "ao" in maps:
            ao = tex("ao")
            mix = nodes.new("ShaderNodeMix")
            mix.data_type = "RGBA"
            mix.blend_type = "MULTIPLY"
            mix.inputs["Factor"].default_value = 1.0
            mix.location = (-350, 400)
            links.new(c.outputs["Color"], mix.inputs[6])
            links.new(ao.outputs["Color"], mix.inputs[7])
            links.new(mix.outputs[2], bsdf.inputs["Base Color"])
        else:
            links.new(c.outputs["Color"], bsdf.inputs["Base Color"])
    if "arm" in maps:
        arm = tex("arm")
        sep = nodes.new("ShaderNodeSeparateColor")
        sep.location = (-350, 0)
        links.new(arm.outputs["Color"], sep.inputs["Color"])
        links.new(sep.outputs["Green"], bsdf.inputs["Roughness"])
        links.new(sep.outputs["Blue"], bsdf.inputs["Metallic"])
    if "roughness" in maps:
        links.new(tex("roughness").outputs["Color"], bsdf.inputs["Roughness"])
    elif "gloss" in maps:
        inv = nodes.new("ShaderNodeInvert")
        inv.location = (-350, -100)
        links.new(tex("gloss").outputs["Color"], inv.inputs["Color"])
        links.new(inv.outputs["Color"], bsdf.inputs["Roughness"])
    if "metal" in maps:
        links.new(tex("metal").outputs["Color"], bsdf.inputs["Metallic"])
    if "opacity" in maps:
        links.new(tex("opacity").outputs["Color"], bsdf.inputs["Alpha"])
    if "emission" in maps:
        e = tex("emission", non_color=False)
        links.new(e.outputs["Color"], bsdf.inputs["Emission Color"])
        bsdf.inputs["Emission Strength"].default_value = 1.0
    if "normal" in maps:
        n = tex("normal")
        nm = nodes.new("ShaderNodeNormalMap")
        nm.location = (-350, -400)
        links.new(n.outputs["Color"], nm.inputs["Color"])
        links.new(nm.outputs["Normal"], bsdf.inputs["Normal"])
        if any(t in ("dx", "normaldx") for t in tokens(maps["normal"])):
            nm.label = "DirectX normal (green flipped)"
    if "displacement" in maps:
        d = tex("displacement")
        disp = nodes.new("ShaderNodeDisplacement")
        disp.location = (-350, -700)
        disp.inputs["Scale"].default_value = 0.05
        links.new(d.outputs["Color"], disp.inputs["Height"])
        links.new(disp.outputs["Displacement"], out.inputs["Displacement"])
    return mat


def set_world(path):
    scene = bpy.context.scene
    world = scene.world or bpy.data.worlds.new("World")
    scene.world = world
    world.use_nodes = True
    nt = world.node_tree
    nt.nodes.clear()
    env = nt.nodes.new("ShaderNodeTexEnvironment")
    env.image = bpy.data.images.load(path, check_existing=True)
    env.location = (-300, 0)
    bg = nt.nodes.new("ShaderNodeBackground")
    out = nt.nodes.new("ShaderNodeOutputWorld")
    out.location = (250, 0)
    nt.links.new(env.outputs["Color"], bg.inputs["Color"])
    nt.links.new(bg.outputs["Background"], out.inputs["Surface"])
    world.name = os.path.splitext(os.path.basename(path))[0]
    return world


def import_paths(paths):
    """Import one dropped asset. Returns a summary dict (used by tests)."""
    paths = [os.path.abspath(p) for p in paths if os.path.isfile(p)]
    models, maps, hdris = split_drop(paths)
    result = {"objects": [], "material": None, "world": None}
    for m in models:
        result["objects"] += import_model(m)
    if maps:
        name = asset_name([maps[k] for k in maps])
        mat = build_material(name, maps)
        result["material"] = mat
        targets = result["objects"] or list(bpy.context.selected_objects)
        targets = [o for o in targets if o.type == "MESH"]
        # A dropped model keeps its own materials when it has them.
        for ob in targets:
            if result["objects"] and ob.data.materials:
                continue
            ob.data.materials.clear()
            ob.data.materials.append(mat)
    elif hdris and not models:
        result["world"] = set_world(hdris[0])
    return result


class OPX_OT_import_drop(bpy.types.Operator):
    """Import the asset dragged from OpenPoly (model, PBR material or HDRI world)"""
    bl_idname = "openpoly.import_drop"
    bl_label = "Import OpenPoly Asset"
    bl_options = {"REGISTER", "UNDO"}

    directory: bpy.props.StringProperty(subtype="DIR_PATH", options={"SKIP_SAVE", "HIDDEN"})
    files: bpy.props.CollectionProperty(type=bpy.types.OperatorFileListElement, options={"SKIP_SAVE", "HIDDEN"})
    filepath: bpy.props.StringProperty(subtype="FILE_PATH", options={"SKIP_SAVE", "HIDDEN"})

    def execute(self, context):
        paths = [os.path.join(self.directory, f.name) for f in self.files if f.name]
        if not paths and self.filepath:
            paths = [self.filepath]
        r = import_paths(paths)
        parts = []
        if r["objects"]:
            parts.append(f"{len(r['objects'])} object(s)")
        if r["material"]:
            parts.append(f"material {r['material'].name}")
        if r["world"]:
            parts.append(f"world {r['world'].name}")
        if not parts:
            self.report({"WARNING"}, "Nothing importable in the drop")
            return {"CANCELLED"}
        self.report({"INFO"}, "OpenPoly: imported " + ", ".join(parts))
        return {"FINISHED"}

    def invoke(self, context, event):
        return self.execute(context)


class OPX_FH_drop(bpy.types.FileHandler):
    bl_idname = "OPX_FH_drop"
    bl_label = "OpenPoly asset"
    bl_import_operator = "openpoly.import_drop"
    bl_file_extensions = ";".join(sorted(MODEL_EXT | IMAGE_EXT))

    @classmethod
    def poll_drop(cls, context):
        return context.area is not None and context.area.type == "VIEW_3D"


classes = (OPX_OT_import_drop, OPX_FH_drop)


def register():
    for c in classes:
        bpy.utils.register_class(c)


def unregister():
    for c in reversed(classes):
        bpy.utils.unregister_class(c)
