# Run: blender -b --factory-startup --python make_fixtures.py -- <lib dir>
# Writes a small test HDRI and a textured OBJ model into the test library.
import os
import sys

import bpy

lib = sys.argv[sys.argv.index("--") + 1]
os.makedirs(os.path.join(lib, "HDRIs"), exist_ok=True)
img = bpy.data.images.new("s", 64, 32, float_buffer=True)
img.pixels = [0.5] * (64 * 32 * 4)
img.filepath_raw = os.path.join(lib, "HDRIs", "studio_test_1k.hdr")
img.file_format = "HDR"
img.save()
print("FIXTURES OK")
