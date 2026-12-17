# OpenPoly Blender add-on

`integrations/blender/openpoly_drop` is a Blender 4.2+ extension written for OpenPoly. It imports assets that you drag out of the app into the 3D Viewport. The app drags the asset's real files (CF_HDROP). Blender passes the dropped files to the add-on's `FileHandler`.

## Install
1. Zip the `openpoly_drop` folder, so that the zip contains `openpoly_drop/__init__.py` and `blender_manifest.toml`.
2. In Blender, open Edit > Preferences > Get Extensions, then use the drop-down menu > Install from Disk and pick the zip. You can also drop the zip onto the Blender window.

## Use
Drag an asset card from OpenPoly onto the 3D Viewport.
- **Model** (`.glb/.gltf/.fbx/.obj/.blend/.usd*/.stl/.ply`): imported into the scene. If the asset also has texture maps and the model has no materials, a material is built from the maps and assigned to it.
- **PBR material** (texture maps): one Principled BSDF node setup is built. It has Texture Coordinate > Mapping into each map. Colour is multiplied by AO. Normal maps go through a Normal Map node and height maps through a Displacement node. ARM maps are split with Separate Color (green to roughness, blue to metallic). Gloss maps are inverted into roughness. Non-colour maps are set to Non-Color. The material is assigned to the selected meshes. Preview images (`preview`, `render`, `sphere`, or an unsuffixed image) are skipped.
- **HDRI** (a single `.hdr`/`.exr` with no map suffix): set as the scene world with an Environment Texture.

When the dropped files also match one of Blender's own file handlers (images match "Drop Image to Empty", `.obj` matches "Import Wavefront OBJ"), Blender 4.5 opens a small chooser at the cursor. Pick **Import OpenPoly Asset**. An add-on cannot hide Blender's built-in handlers.

## Live OS drop (tested)

Release app, real cursor, Blender 4.5.0 with the add-on installed from the zip (`blender --command extension install-file -r user_default -e openpoly_drop.zip`). Scripts are in `scripts/dnd/`:

- `start_app.ps1` starts the app with `OPENPOLY_DATA_DIR` on a test dir and adds the test library over the local API. `make_fixtures.py` writes a test HDRI.
- `drag.ps1` drags with the real cursor (`SetCursorPos` + `mouse_event`) from an asset card to a screen point. `click.ps1` clicks.
- `start_blender.ps1` starts Blender with `blender_probe.py`, which writes the scene state to a JSON file every second and logs what the import operator received.
- `live_blender.ps1` runs the whole Blender drop. `capture_pair.ps1` grabs the app and Blender windows with PrintWindow.

The scripts move the real mouse, so run them only on a machine nobody is using.

Results (probe output):

- BrickWall002 (4 PNG maps) onto the viewport: operator received the 4 files. Material `BrickWall002` with 4 image nodes, assigned to the selected Cube.
- `studio_test_1k.hdr`: the world became `studio_test_1k` with an Environment Texture on that file.
- `Crate01.obj`: object `Crate01` added to the scene.

Explorer: dragging BrickWall002 onto an Explorer folder window copied all 4 maps (`docs/screenshots/p3-dnd-explorer.png`). Screenshots: `p3-dnd-blender-material.png` (the handler chooser after a drop) and `p3-dnd-blender-model.png` (imported Crate01).

## Test
`blender --background --factory-startup --python integrations/blender/tests/drop_test.py -- <scratch dir>`

The test generates its own fixtures and calls the drop operator with the file list the app drags. It checks the material node setup, the world and glTF/OBJ imports, and prints `RESULT PASS`.
