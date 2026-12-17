# Screenshots

Captured from the running app (`openpoly.exe`, window 1300x788). The
viewer `*.jpg` shots come from an earlier debug build; the `*.png` shots come
from the release build of the integration commit. Sample library (CC0 or
self-made, not committed):

| Asset | Type | Source |
|---|---|---|
| `Duck/Duck.glb` | glTF binary model | KhronosGroup glTF-Sample-Assets |
| `Suzanne/Suzanne.obj` | OBJ model | alecjacobson/common-3d-test-models |
| `Torus/Torus.fbx` | FBX model | made in Blender 4.5 (`primitive_torus_add`, FBX export) |
| `Cone/Cone.blend` | BLEND file | made in Blender 4.5 (`primitive_cone_add`, uncompressed save) |
| `Bricks059/*_Color/NormalGL/Roughness/AmbientOcclusion.jpg` | PBR material | ambientCG Bricks059 1K-JPG |
| `studio_small_09/studio_small_09_1k.hdr` | HDRI | Poly Haven |

The Online page shots show Poly Haven (CC0) catalogue thumbnails only; no
Poliigon catalogue imagery is included.

| File | Shows |
|---|---|
| `viewer-gltf.jpg`, `viewer-gltf-orbit.jpg` | GLB model, default framing and after a drag-orbit |
| `viewer-obj.jpg`, `viewer-obj-orbit.jpg` | OBJ model, default and orbited |
| `viewer-material.jpg`, `-wall.jpg`, `-map.jpg` | Material on the Sphere, Wall and Map views |
| `viewer-hdri.jpg`, `viewer-hdri-orbit.jpg` | HDR panorama, default and after look-around drag |
| `viewer-fbx.png` | FBX model in the 3D viewer, with the hint line visible below the 512 px view |
| `grid-rendered-thumbnails.png` | Grid with rendered 3D thumbnails for the BLEND and GLB assets, Bricks059 grouped as one Material |
| `grid-model-thumbnails.png` | Model type filter: GLB, OBJ and FBX with rendered thumbnails; extension chips narrowed to `.fbx .glb .obj` |
| `folder-menu.png` | Folder context menu (Refresh, New folder, Copy path, Reveal, Cut, Copy, Rename, Delete) |
| `online-page.png` | Online page: source chips, Poliigon email/password login form, Download buttons |
| `online-options.png` | Poly Haven options panel with resolution and file type choices |
| `online-downloaded.png` | The same panel after a download finished, card shows "Downloaded" |

### Phase 2 (`p2-*.png`, release build of the phase-2 integration)

Window 1300x788 or 1382x767. Driven by posted mouse and `WM_CHAR` messages;
the Explorer drop used the real cursor. Generated assets went to
`OPENPOLY_CREATED_DIR`; the semantic model came from
`OPENPOLY_SEMANTIC_MODEL_DIR`. Online shots show only Poly Haven and
ambientCG (CC0) catalogue images; the Poliigon tab was captured with the API
unreachable, so no Poliigon catalogue imagery is included.

| File | Shows |
|---|---|
| `p2-local-grid.png` | Local page with the new top-bar and sidebar tabs (Create, Sync, Team) and the new fallback icons |
| `p2-context-menu.png` | Asset context menu with the new Find similar and Share to team items |
| `p2-find-similar.png` | Search page showing "Find similar" results for Bricks059 (real SigLIP 2 model) |
| `p2-viewer-duck.png` | 3D viewer on the Duck GLB |
| `p2-create-texture.png` | Create > PBR texture after generating "Worn Red Brick Wall" with the local backend |
| `p2-create-model.png` | Create > 3D model after generating "wooden barrel" (OBJ) with the local backend |
| `p2-sync.png` | Cloud Sync page after "Sync now" to a shared-folder backend: 4 up, 0 conflicts |
| `p2-team.png` | Team page: team created in the app, "Shared" collection with 2 shared assets and a Download button |
| `p2-settings-general.png`, `p2-settings-libraries.png`, `p2-settings-about.png` | Settings dialog tabs |
| `p2-settings-create-sync.png` | New Settings > Create & Sync tab: generation backends, Created folder, sync.json, Pro Search, MCP |
| `p2-online-polyhaven.png` | Online page filtered to Poly Haven |
| `p2-online-ambientcg.png` | Online page filtered to ambientCG |
| `p2-online-options.png` | ambientCG card options panel (format, Download) |
| `p2-online-poliigon-login.png` | Poliigon source with the login form and the "cannot reach the Poliigon API" error |
| `p2-assets-icons.png` | Sheet of the six redrawn fallback icons |

The scripted Explorer drop (`capture\drop-explorer.ps1`) has no screenshot;
its evidence is the file listing it prints (4 Bricks059 maps copied).

### Phase 3 (`p3-*.png`, release builds of the phase-3 streams and integration)

The DND shots used the real cursor (`scripts/dnd/`) with a test library of
self-made assets (BrickWall002 maps, `studio_test_1k.hdr`, Crate01.obj made by
`scripts/dnd/make_fixtures.py`). The viewer shots use the sample library
above. The BLEND shots use `BrickBarrel.blend`, a cylinder saved by Blender
4.5 with "Compress" (Zstandard) and the ambientCG Bricks059 colour and normal
maps packed into the file (not committed).

| File | Shows |
|---|---|
| `p3-dnd-explorer.png` | BrickWall002 card dropped onto an Explorer folder window: the 4 maps were copied |
| `p3-dnd-blender-material.png` | Drop onto Blender 4.5's viewport: Blender's handler chooser with "Import OpenPoly Asset" (the built material is recorded in the probe JSON, see `docs/blender-addon.md`) |
| `p3-dnd-blender-model.png` | Crate01 model imported into Blender by a drop from the app |
| `p3-viewer-hdri-picker-studio.png` | 3D viewer on the Duck with the new Lighting row, Studio selected (GPU renderer) |
| `p3-viewer-hdri-picker-studio_small_09.png` | Same, lit by the indexed studio_small_09 HDRI |
| `p3-grid-blend.png` | Grid with the rendered thumbnail of the textured Zstandard `.blend` |
| `p3-viewer-blend-textured.png` | The same `.blend` in the interactive viewer, with its packed brick textures |
| `p3-online-in-library.png` | Poly Haven quick download of Brown Photostudio 02 (live service, CC0 catalogue images): the card badge reads "In library" and the toasts show "waiting for the index" then "is in your library" |

## Reproduce

1. Put the sample assets in a folder, e.g. `..\_tools\viewer-capture\library`.
2. Start the app with `OPENPOLY_DATA_DIR` set to an empty dir (add
   `OPENPOLY_OFFLINE=1` for the local shots).
3. Add the library through the local API: `POST http://127.0.0.1:13031/directories/add`
   with body `{"path": "<library dir>"}`.
4. Run `capture\capture-viewer.ps1 -Out <dir>` for the viewer shots. It drives
   the window with posted mouse messages (no focus steal) and saves PNGs via
   `PrintWindow`. The other shots use the same helpers in `capture\win.ps1`
   (`PClick`, `Save-Window`). Text is typed by posting `WM_CHAR` to the
   window (`SendKeys` does not reach it from a background process).
5. For the Explorer drop: `explorer.exe <empty folder>`, then
   `capture\drop-explorer.ps1 -Folder <that folder>`.
