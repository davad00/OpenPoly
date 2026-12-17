# Feature checklist

Status of the Polydex Core feature list and of the six Pro/extra features in
the pure-Rust rebuild. Status values: **full** (works as the original, or as
designed where the original has nothing, verified by tests and, for UI, a
scripted or hand run with a screenshot), **partial** (works with the gaps
listed), **missing**. Cross-platform support is out of scope for now.

Verification for this snapshot (phase-3 integration, see `git log` and
`.agents/tasks/openpoly/p3-integration-report.md`):

- `build.cmd build --release`: exit 0 (2 dead-code warnings in `online_login.rs`).
- `build.cmd test --workspace --release`: exit 0, 147 passed, 0 failed, 6 ignored. The ignored tests are the
  live Poly Haven/ambientCG test, the real SigLIP 2 model test, the semantic
  benchmark, the 50k name-search benchmark, the viewer fps benchmark and the
  SMB share test; their streams ran them by hand (numbers below). The tests
  ran in the release profile because the debug test build did not fit on the
  full H: drive.
- `target\release\openpoly.exe --smoke-exit-after 8` with
  `OPENPOLY_DATA_DIR` on H:: exit code 0 (12 s).
- Screenshots in `docs/screenshots` (`p3-*.png` from the phase-3 release
  builds; see `docs/screenshots/README.md`).

Known blocked (needs something only the user can provide):

- **Network-share test**: the ignored `scans_real_smb_share` test needs an
  SMB share created by an administrator. It has only run against the admin
  loopback share `\\localhost\H$`.
- **Live Poliigon login and download**: needs the user's Poliigon account.
  Steps in `docs/poliigon-login.md`.

## Polydex Core

| Item | Status | Evidence | Remaining gaps |
|---|---|---|---|
| Automatic asset identification | full | `openpoly-index` `classify.rs`, `group.rs`, `openpoly-core/naming.rs`: ambientCG/Poly Haven downloads group into one Material, download tags such as `_1K-JPG` are stripped, provider is detected from file names, a same-name `.fbx`/`.obj` keeps the asset a Model, tiling detection also covers models. 20 index tests. `p2-local-grid.png` shows `Bricks059` as one Material | none known |
| Support for PBR textures, models and HDRIs | partial | Materials (colour, normal, roughness/gloss, AO, metalness, ARM), HDR/EXR, GLB/glTF, OBJ, FBX (binary and ASCII) and BLEND are indexed, thumbnailed, listed in the details panel and opened in the interactive viewer. BLEND: plain, gzip and Zstandard files load with UVs, material slots, Principled BSDF colours and Base Color/Normal image textures (packed or on disk); 22 preview3d tests including `zstd_blender45_uvs_and_textures`, `uncompressed_matches_zstd`, `packed_texture`. A lone `.blend` (indexed as Project) now opens in the interactive viewer (fixed in this integration): `p3-viewer-blend-textured.png`, `p3-grid-blend.png`; `viewer-fbx.png`, `p2-viewer-duck.png` | Blender 5 large-header `.blend` files are rejected; BLEND roughness/metallic maps and procedural nodes are ignored; USD, STL, DAE, 3DS and DCC project files (`.max`, `.c4d`) are indexed but have no 3D preview |
| Smart preview detection | full | `openpoly-thumbs/src/select.rs` (own preview, sibling `preview(s)`/`render(s)`/`thumb(s)` folders, same-name image); scanner test `new_preview_folder_image_is_picked_up_without_reset` | none known |
| Lightning fast local search | full | Name search on 50k synthetic assets: 3.6–7.9 ms per query (`docs/search-benchmark.md`). SigLIP 2 semantic search now runs on DirectML (GTX 1060): 984 real images, 360 ms per image indexed, 72 ms median text query; on 200 images 6.7× faster indexing and ~8× faster queries than the CPU (30 ms vs 235 ms). CPU fallback with a cached optimised graph (`docs/semantic-search-run.md`, `bench_semantic.rs`); `p2-find-similar.png` | Semantic model load still takes 26 s or more; no idle-machine CPU numbers; semantic speed not measured on PBR thumbnails |
| Optimized network drive browsing | partial | `openpoly-index/src/volume.rs` detects network volumes; throttled scan and thumbnail pre-cache. Ignored test `scans_real_smb_share` over `\\localhost\H$`: first scan 294 ms, unchanged rescan 203 ms (`docs/network-drives.md`) | **Blocked**: a test on a real share needs an admin-created SMB share; throttling and pre-cache not timed separately |
| Drag and drop into your software | full | OLE drag of the asset's real files with the thumbnail as drag image (`openpoly-fileops/src/drag.rs`, 8 fileops tests). Live drops with the real cursor from the release app (`scripts/dnd/`): Explorer copied all 4 BrickWall002 maps; a running Blender 4.5 with our add-on `integrations/blender/openpoly_drop` built material BrickWall002 on the selected Cube, set `studio_test_1k.hdr` as the world and imported Crate01.obj (`docs/blender-addon.md`, `p3-dnd-explorer.png`, `p3-dnd-blender-material.png`, `p3-dnd-blender-model.png`). Background add-on test `RESULT PASS`. Online cards drag the downloaded asset's files | Blender shows its handler chooser when its own importers also match (pick "Import OpenPoly Asset"); Cinema 4D and 3ds Max were not tested live and get files through their own file drop, with no add-on |
| Filter for asset type and extension | full | Type and extension chips (`command_bar.rs`), `AssetQuery` (`openpoly-index/src/query.rs`); `grid-model-thumbnails.png`, `p2-local-grid.png` | none known |
| Cross platform compatibility | out of scope | Windows-only calls behind `cfg(windows)` with fallbacks | Only built and run on Windows |
| Thumbnail Generation | full | `openpoly-thumbs/src/cache.rs`: images, tone-mapped HDR/EXR, rendered 3D thumbnails for models without a preview (now with BLEND textures, `p3-grid-blend.png`); 10 thumbs tests; `grid-rendered-thumbnails.png` | none known |
| Realtime 3D viewer | full | Models render on the GPU through offscreen wgpu 31 with the CPU renderer's shading ported to WGSL; the CPU renderer is the fallback (`OPENPOLY_CPU_RENDER=1`). Orbit, zoom, idle spin and a **Lighting** picker (Studio or any indexed HDRI). 160k triangles, release build, render plus readback on a GTX 1060: 963 fps dragging (256²), 246 fps spinning (512²), 57 fps still (2×2), against 62.7 / 23.3 / 8.7 fps on the CPU (`docs/viewer3d.md`). Test `gpu_matches_cpu`; `p3-viewer-hdri-picker-studio.png`, `p3-viewer-hdri-picker-studio_small_09.png`, `p3-viewer-blend-textured.png` | Material and HDRI views are still CPU-rendered; no MSAA on the GPU path; the picker lists at most 24 HDRIs |
| Folder management | full | Folder menu: Refresh, New folder, Copy path, Reveal, Cut, Copy, Paste, Rename, Delete, Remove; fileops copy/move tests pass; hand run copied a folder (Copy on Cone, Paste on Duck); `folder-menu.png` | none known |
| Online libraries (Poliigon, Poly Haven, ambientCG) | partial | All three sources with search, options panel, downloads with progress, extraction and placement; md5/sha256 file checksum check; default format picked for the connected DCC; "Succeeded once indexed" state with the 120 s detection timeout ("Indexing…" / "In library"); drag of downloaded assets from online cards (a drag during download is queued with a toast). 20 + 9 tests against mocks (`docs/online-libraries.md`). Live Poly Haven and ambientCG catalogues in the release app: `p2-online-polyhaven.png`, `p2-online-ambientcg.png`, `p2-online-options.png`; Poliigon login form `p2-online-poliigon-login.png`; live Poly Haven quick download in this integration reached "In library" through the new indexed state (`p3-online-in-library.png`) | **Blocked**: Poliigon login and download never ran against the live service (needs the user's account; steps in `docs/poliigon-login.md`). A drag cannot drop files before they are downloaded |

## Pro and extra features

| Item | What the original has | Status | Evidence | Remaining gaps |
|---|---|---|---|---|
| Pro Search | Semantic search (text, by image, online semantic ranking) runs only with a Pro plan and the SigLIP model (`semantic/__init__.py` `eligible()`); `docs/pro-search.md` | partial | No plan check: semantic search is on whenever the model is present. Text and image semantic search with name/semantic fusion; **Find similar** in the asset context menu (`Backend::similar`, `SemanticProvider::similar`, 6 semantic tests). Verified with the real model: `p2-find-similar.png`. DirectML GPU path measured (see local search). Status shown in Settings > Create & Sync | Online semantic ranking is missing (it is Poliigon's server-side index) |
| Create (PBR Texture Generation) | Two-stage jobs on `apiv2.poliigon.com/api/v2/generate*`, polled every 3 s, saved to `created/<job_id>`; needs login, Pro and AI credits (`docs/create-texture.md`) | partial | `openpoly-gen-texture`: Poliigon client (mock-tested), self-hosted HTTP backend (`OPENPOLY_TEXGEN_URL`), offline procedural backend writing six PBR maps; 4 tests. Create page > PBR texture generated "Worn Red Brick Wall" in the release app and the result was indexed (`p2-create-texture.png`) | The local backend draws patterns from prompt keywords, it is not an ML model; no variant picker between the two stages, no credits UI, no sphere-preview upload or feedback; the Poliigon token is not passed from the online login |
| Create (Model Generation) | Groundwork only: `list_models` takes an asset type, QML has `GenerateModelPreview.qml`; shipped jobs are textures (`docs/create-model.md`) | partial | `openpoly-gen-model`: Poliigon v2 client and `/jobs` HTTP backend (mock-tested), offline procedural OBJ backend; 6 tests. Create page > 3D model generated "WoodenBarrel.obj" in the release app (`p2-create-model.png`) and it was indexed as a Model | The local backend picks a primitive shape from prompt words, it is not AI; whether Poliigon's server accepts model jobs is unknown |
| Cloud syncing | Not implemented: listed as "Cloud Sync — SOON" in the Pro upsell QML; no sync endpoints (`docs/cloud-sync.md`) | partial | `openpoly-sync`: shared-folder, WebDAV and S3 backends, two-way sync with delete propagation and conflict copies; 6 tests against a local folder and mock WebDAV/S3 servers. Sync page synced a folder in the release app: "4 up, 0 down, 0 conflicts" (`p2-sync.png`). Settings > Create & Sync shows the backend and opens `sync.json` (`p2-settings-create-sync.png`) | Manual "Sync now" only (no background schedule); no remote lock, so two machines syncing at the same moment can overwrite each other's change list; backend is set by editing `sync.json` |
| Team sharing | Only reads team-plan state (`team_id`, `meta.hasTeams` in `plan_manager.py`); no file sharing (`docs/team-sharing.md`) | partial | Team space on the sync storage: members with roles, collections, content-addressed blobs, fetch into a library; Poliigon team-plan client (mock-tested). In the release app: Create team, Share to team on Bricks059 and Duck, collection listed with 2 assets, Download into the Created folder (`p2-team.png`, `p2-context-menu.png`) | No invite flow or member editor UI; shares go to the first collection; roles are advisory (real access control is the storage's permissions); Poliigon plan parsing not checked against a live account |
| MCP | Not implemented: "Polydex MCP — SOON" in the Pro upsell QML and on the website (`docs/mcp.md`) | full | `openpoly-mcp` server over stdio (default) and Streamable HTTP (`--http`, `127.0.0.1:8765/mcp`, sessions, SSE responses, Origin check): `search_assets`, `get_asset`, `list_libraries`, `get_thumbnail`, `send_to_dcc`, `generate_texture`, `generate_model`. Scripted stdio client test, HTTP transport test, origin unit test (2 + 1 + 1 tests); client configs for Kiro, Claude Desktop, Claude Code, VS Code (`docs/mcp.md`) | Semantic search is not exposed as a tool; `seed` is ignored; HTTP has no auth or TLS (localhost only by design) |

## Integrations

| Item | Status | Evidence | Remaining gaps |
|---|---|---|---|
| Blender add-on (`integrations/blender/openpoly_drop`) | full | Blender 4.2+ extension: models imported, PBR maps become a Principled BSDF setup on the selected meshes, a single HDR/EXR becomes the world; live OS drop into Blender 4.5 and background test (see Drag and drop) | Handler chooser when Blender's own handlers match; the add-on does not connect to the app's DCC session API, so "Send to Blender" queues in the tray instead |
| Send to DCC | partial | Original HTTP/socket session protocol on 127.0.0.1:13031/13033 (`/session/register`, `import_asset` messages, tray); `openpoly-server/tests/dcc.rs` with a scripted plugin session; "Send to Blender/Cinema 4D/3ds Max" buttons and context-menu items | No OpenPoly DCC plugin speaks the session protocol yet, and the original's plugins are proprietary, so sends queue in the tray unless a compatible plugin connects |

Related docs: `docs/local-features.md`, `docs/asset-identification.md`,
`docs/viewer3d.md`, `docs/search-benchmark.md`, `docs/network-drives.md`,
`docs/drag-and-folders.md`, `docs/blender-addon.md`, `docs/online-libraries.md`,
`docs/poliigon-login.md`, `docs/semantic-search-run.md`, `docs/pro-search.md`,
`docs/create-texture.md`, `docs/create-model.md`, `docs/cloud-sync.md`,
`docs/team-sharing.md`, `docs/mcp.md`, `docs/third-party-assets.md`,
`docs/screenshots/README.md`.
