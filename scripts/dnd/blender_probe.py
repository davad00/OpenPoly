# Startup script for the live drop test in an interactive Blender:
#   blender --window-geometry 900 0 466 720 --python blender_probe.py -- <state.json>
# Enables the OpenPoly add-on and writes the scene state to <state.json> every second,
# so the test script can check what an OS drop imported.
import json
import sys

import addon_utils
import bpy

OUT = sys.argv[sys.argv.index("--") + 1]
for mod in ("bl_ext.user_default.openpoly_drop", "openpoly_drop"):
    try:
        addon_utils.enable(mod, default_set=True)
        if "openpoly.import_drop" in dir(bpy.ops.openpoly) or hasattr(bpy.ops.openpoly, "import_drop"):
            break
    except Exception:
        pass


LOG = OUT + ".log"
try:
    import importlib

    _mod = importlib.import_module("bl_ext.user_default.openpoly_drop")
    _orig = _mod.OPX_OT_import_drop.execute

    def _logged(self, context):
        with open(LOG, "a") as f:
            f.write(f"execute directory={self.directory!r} filepath={self.filepath!r} "
                    f"files={[x.name for x in self.files]!r}\n")
        r = _orig(self, context)
        with open(LOG, "a") as f:
            f.write(f"result={r!r}\n")
        return r

    _mod.OPX_OT_import_drop.execute = _logged
except Exception as e:  # noqa: BLE001
    with open(LOG, "a") as f:
        f.write(f"wrap failed: {e!r}\n")


def state():
    w = bpy.context.scene.world
    env = None
    if w and w.node_tree:
        env = [n.image.filepath for n in w.node_tree.nodes if n.type == "TEX_ENVIRONMENT" and n.image]
    data = {
        "addon": hasattr(bpy.ops.openpoly, "import_drop"),
        "objects": sorted(o.name for o in bpy.data.objects),
        "materials": {
            m.name: sorted(n.image.name for n in m.node_tree.nodes if n.type == "TEX_IMAGE" and n.image)
            for m in bpy.data.materials if m.node_tree
        },
        "cube_materials": [s.material.name for s in bpy.data.objects["Cube"].material_slots if s.material]
        if "Cube" in bpy.data.objects else [],
        "world": w.name if w else None,
        "world_env": env,
    }
    with open(OUT, "w") as f:
        json.dump(data, f, indent=1)
    return 1.0


bpy.app.timers.register(state, first_interval=1.0, persistent=True)
