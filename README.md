# OpenPoly

OpenPoly is a local 3D asset library manager for Windows, written in pure
Rust with [GPUI](https://github.com/zed-industries/gpui). It rebuilds the
behaviour of Poliigon's [Polydex](https://www.poliigon.com/polydex): it
indexes folders of PBR materials, models, HDRIs and images, generates
thumbnails, searches them by name or with an AI model, shows them in a
realtime 3D viewer and lets you drag them into Explorer, Blender and other
software. It also browses and downloads from Poliigon, Poly Haven and
ambientCG, and adds features the original lists as Pro or "coming soon":
texture and model generation, cloud sync, team sharing and an MCP server.

**License: source-available, noncommercial.** The project's own code is under
the [PolyForm Noncommercial License 1.0.0](LICENSE). You may use, modify and
share it for any noncommercial purpose. Commercial use, including selling it
or using it to make a profit in any way, is not allowed. This is not an OSI
open-source license. Third-party crates keep their own licenses (mostly
MIT/Apache-2.0); see [THIRD-PARTY-NOTICES.html](THIRD-PARTY-NOTICES.html).

**Not affiliated with, endorsed by or connected to Poliigon.** "Polydex" and
"Poliigon" are names of their respective owners. OpenPoly contains no
Poliigon code, binaries, icons or Python/QML source.

![Local grid](docs/screenshots/p2-local-grid.png)
![3D viewer with HDRI lighting](docs/screenshots/p3-viewer-hdri-picker-studio_small_09.png)
![Textured .blend in the 3D viewer](docs/screenshots/p3-viewer-blend-textured.png)
![Drag into Blender](docs/screenshots/p3-dnd-blender-model.png)
![Online page, Poly Haven download in library](docs/screenshots/p3-online-in-library.png)
![Create, PBR texture](docs/screenshots/p2-create-texture.png)

More: [docs/screenshots/README.md](docs/screenshots/README.md).

## Contents

- [User guide](#user-guide)
- [Developer and contributor guide](#developer-and-contributor-guide)
- [Comparison with the original Polydex](#comparison-with-the-original-polydex)
- [Roadmap](#roadmap)
- [Status checklist](#status-checklist)

---

# User guide

## Install and run

OpenPoly runs on Windows 10/11 (x64). There is no installer yet: build it
(see [Build and test](#build-and-test)) and run
`target\release\openpoly.exe`. The MCP server is
`target\release\openpoly-mcp.exe`.

## First launch

The app starts on the **Local** page with an empty library. Its data (index
database, thumbnail cache, settings, logs) goes to `%APPDATA%\OpenPoly`.
The app also starts a local API on `127.0.0.1:13031` (HTTP) and `13033`
(socket) that DCC plugins and the MCP server use.

## Adding libraries and folders

- Click **Browse Folder** at the bottom of the folder tree, or open
  **Settings → Libraries**, and pick a folder. The folder is scanned in the
  background and watched for changes.
- Assets are identified automatically: the maps of a material
  (`_Color`, `_NormalGL`, `_Roughness`, …) become one Material, a model file
  with its textures becomes one Model, HDR/EXR panoramas become HDRIs. A
  preview image next to the asset, or in a `preview(s)`/`render(s)`/`thumb(s)`
  folder, is used as the thumbnail; otherwise one is generated (models are
  rendered in 3D).
- Right-click a folder for **Refresh, New folder, Copy path, Reveal, Cut,
  Copy, Paste, Rename, Delete, Remove**.
- Network drives are detected and scanned with throttling; see
  [docs/network-drives.md](docs/network-drives.md).

## Browsing, filters and search

- Type chips (Model, Material, HDRI, Image, File) and extension chips filter
  the grid. Sort by name, with Reverse; **Show hidden** shows hidden assets.
- **Search this folder** filters the current folder; the top bar searches
  all libraries. Name search answers in a few milliseconds on 50,000 assets.
- **AI search** (semantic: describe what you want, or search by image) uses
  a SigLIP 2 ONNX model that is not shipped with the app. **Settings → About →
  Download model** fetches it (~1.5 GB) from Hugging Face together with ONNX
  Runtime DirectML, into `<data dir>\models`. You can also point
  `OPENPOLY_SEMANTIC_MODEL_DIR` (and `ORT_DYLIB_PATH` for
  `onnxruntime.dll`) at your own copy. It runs on the GPU through DirectML
  and falls back to the CPU.
- Right-click an asset → **Find similar** lists visually similar assets
  (needs the model).

Details: [docs/pro-search.md](docs/pro-search.md),
[docs/semantic-search-run.md](docs/semantic-search-run.md),
[docs/filters.md](docs/filters.md).

## 3D viewer and HDRI lighting

Double-click an asset (or press Enter) to open the large preview; Esc closes
it. Models (GLB/glTF, OBJ, FBX, BLEND), materials and HDRIs open in the
realtime viewer: drag to orbit, scroll to zoom; materials switch between
Sphere, Wall and Map. Models render on the GPU; set
`OPENPOLY_CPU_RENDER=1` to force the CPU renderer. For models and
materials, the **Lighting** row picks the built-in Studio light or any HDRI in
your library. See [docs/viewer3d.md](docs/viewer3d.md).

## Drag and drop, and the Blender add-on

Drag a card out of the grid onto any program that accepts files: the asset's
real files are dropped (Explorer copies them). For Blender, install our
add-on so a drop builds the asset in the scene:

1. Zip `integrations/blender/openpoly_drop` (the zip must contain
   `openpoly_drop/__init__.py` and `blender_manifest.toml`).
2. Blender 4.2+ → Edit → Preferences → Get Extensions → drop-down → **Install
   from Disk**, and pick the zip.
3. Drag an asset onto the 3D Viewport. Models are imported, PBR maps become a
   Principled BSDF material on the selected meshes, and an HDR/EXR becomes the
   world. If Blender shows a small chooser (its own image/OBJ handlers also
   match), pick **Import OpenPoly Asset**.

Details: [docs/blender-addon.md](docs/blender-addon.md),
[docs/drag-and-folders.md](docs/drag-and-folders.md).

## Send to DCC

The details panel and the context menu have **Send to Blender / Cinema 4D /
3ds Max**. These speak the original's DCC session protocol on
`127.0.0.1:13031`: a connected plugin receives an `import_asset` message;
without one the asset is queued in the importer tray. OpenPoly does not
ship such a plugin yet, so use drag and drop (above) for Blender.

## Online libraries

The **Online** page has source chips for Poliigon, Poly Haven and ambientCG.

- **Poly Haven** and **ambientCG** need no account. Click a card for the
  options panel (resolution, file type), or use the card's Download button
  for the default options. When models are involved, the default format
  follows the DCC that is connected.
- **Poliigon** needs your account: log in with email and password or **Log
  in with browser**. The token is kept in the Windows credential store. See
  [docs/poliigon-login.md](docs/poliigon-login.md).
- Downloads show progress, are checked against their checksums when the
  source provides them, are extracted and placed in
  `<first library>\Online Downloads\<Source>\<Textures|Models|HDRIs>\<name>`.
  The card shows "Indexing…" and then "In library" once the asset is in your
  library. Drag a downloaded online card to drop its files; a drag during the
  download is remembered and a toast tells you when it is ready.

Details: [docs/online-libraries.md](docs/online-libraries.md).

## Create: texture and model generation

The **Create** page generates PBR textures (six maps) and 3D models (OBJ)
from a prompt. Results go to `Documents\OpenPoly\Created`
(`OPENPOLY_CREATED_DIR` to change it), which is added as a library.
Backends are chosen with environment variables; Settings → Create & Sync
shows which one is active:

| Feature | Default | Other backends |
|---|---|---|
| Texture generation | local procedural generator (offline, not ML) | `OPENPOLY_TEXGEN_URL` (+ `OPENPOLY_TEXGEN_TOKEN`): any API with the Poliigon `/generate` wire shape ([docs/create-texture.md](docs/create-texture.md)) |
| Model generation | local procedural generator (offline, not AI) | `OPENPOLY_MODELGEN_URL` (+ `OPENPOLY_MODELGEN_KEY`): `/jobs` API, or `OPENPOLY_POLIIGON_API` + `OPENPOLY_POLIIGON_TOKEN` ([docs/create-model.md](docs/create-model.md)) |

## Cloud sync and team sharing

Both are off until you create `<data dir>\sync.json` (Settings → Create &
Sync opens it). Secrets are read from the environment variables you name,
never stored in the file:

```json
{
  "backend": { "kind": "folder", "path": "\\\\nas\\share\\openpoly" },
  "folders": [ { "local": "D:\\Assets", "remote_prefix": "assets" } ],
  "team_prefix": "team",
  "member_name": "alex"
}
```

Other backends: `{"kind": "web_dav", "url": "...", "user": "...", "password_env": "MY_DAV_PASSWORD"}`
and `{"kind": "s3", "endpoint": "...", "bucket": "...", "region": "...", "access_key_env": "...", "secret_key_env": "..."}`.
The **Sync** page runs "Sync now" (two-way, with conflict copies). The
**Team** page creates a team and lists collections; right-click an asset →
**Share to team** shares it, and **Download** fetches shared assets. See
[docs/cloud-sync.md](docs/cloud-sync.md) and
[docs/team-sharing.md](docs/team-sharing.md).

## MCP server

`openpoly-mcp.exe` lets AI assistants search your library and import assets.
Tools: `search_assets`, `get_asset`, `list_libraries`, `get_thumbnail`,
`send_to_dcc` (needs the app running), `generate_texture` and
`generate_model`. It speaks stdio by default; `openpoly-mcp.exe --http`
serves Streamable HTTP at `http://127.0.0.1:8765/mcp` (localhost only, no
auth; `--http host:port` and `--path` change it).

Claude Desktop (`%APPDATA%\Claude\claude_desktop_config.json`) or Kiro
(`.kiro/settings/mcp.json`), stdio:

```json
{ "mcpServers": { "openpoly": { "command": "C:\\path\\to\\openpoly-mcp.exe" } } }
```

Kiro over HTTP: `{ "mcpServers": { "openpoly": { "url": "http://127.0.0.1:8765/mcp" } } }`.
Claude Code: `claude mcp add openpoly -- C:\path\to\openpoly-mcp.exe`.
VS Code, Claude Desktop over HTTP (`mcp-remote`) and curl examples:
[docs/mcp.md](docs/mcp.md).

## Settings and data locations

| What | Where |
|---|---|
| Data folder (index `library.sqlite`, `settings.ini`, `cache\`, `logs\`, `models\`, `sync.json`) | `%APPDATA%\OpenPoly`, or `OPENPOLY_DATA_DIR` |
| Thumbnails and online previews | `<data dir>\cache` |
| Online download staging and history | `<data dir>\online_downloads`, `online_downloads.json` |
| Generated assets | `Documents\OpenPoly\Created`, or `OPENPOLY_CREATED_DIR` |
| Poliigon token | Windows Credential Manager |

The Settings dialog has General, Libraries, Create & Sync and About tabs.
Command-line option `--smoke-exit-after <secs>` quits after the given time
(used for automated checks); `OPENPOLY_OFFLINE=1` disables the online
sources.

## Troubleshooting

- **3D viewer is black or crashes on an old GPU**: set
  `OPENPOLY_CPU_RENDER=1`.
- **AI search is unavailable**: Settings → About shows the reason. Download
  the model there, or check `OPENPOLY_SEMANTIC_MODEL_DIR` and
  `ORT_DYLIB_PATH`. `OPENPOLY_SEMANTIC_DEVICE=cpu` forces the CPU when
  DirectML misbehaves. The first load takes 25 s or more.
- **A `.blend` file has no preview**: files saved by Blender 5 use a new file
  header that is not read yet.
- **Blender ignores a drop**: check that the add-on is enabled and drop onto
  the 3D Viewport; pick "Import OpenPoly Asset" in the chooser.
- **Poliigon login fails**: see [docs/poliigon-login.md](docs/poliigon-login.md).
- **Anything else**: look in `<data dir>\logs`.

---

# Developer and contributor guide

## Architecture and crate map

The app is a GPUI window (`crates/openpoly`) over a backend that ports the
original's Python server to Rust. The backend owns the SQLite index, the
scanner, search, thumbnails and the local HTTP/socket API.

| Crate | Role |
|---|---|
| `openpoly` | GPUI app: pages (Local, Search, Online, Create, Sync, Team), grid, details panel, preview overlay and 3D viewer, settings, context menus, drag source |
| `openpoly-core` | Shared types (assets, files, enums), naming rules, settings, data paths |
| `openpoly-index` | Folder scanner and watcher, asset classification and grouping, SQLite index, queries, network-volume handling |
| `openpoly-search` | Name search index and ranking, name/semantic fusion |
| `openpoly-semantic` | SigLIP 2 ONNX embeddings (`ort`, DirectML or CPU), model download |
| `openpoly-thumbs` | Preview selection and thumbnail generation/cache |
| `openpoly-preview3d` | Model loaders (glTF, OBJ, FBX, BLEND), CPU renderer, wgpu GPU renderer, environments |
| `openpoly-fileops` | Copy/move/rename/delete, OLE drag of files |
| `openpoly-server` | Backend facade and the local HTTP/socket API (DCC sessions, tray) |
| `openpoly-dcc` | DCC discovery (Blender, Cinema 4D, 3ds Max, SketchUp) |
| `openpoly-online` | Poliigon client, download options and jobs |
| `openpoly-online-public` | Poly Haven and ambientCG sources |
| `openpoly-gen-texture`, `openpoly-gen-model` | Generation backends (Poliigon, self-hosted HTTP, local procedural) |
| `openpoly-sync` | Cloud sync (folder, WebDAV, S3) and team sharing |
| `openpoly-mcp` | MCP server (stdio and Streamable HTTP) |

Behaviour notes on the original app are in [docs/README.md](docs/README.md);
the rebuild's requirements and design are in [docs/rebuild](docs/rebuild).

## Build and test

Requirements: Windows 10/11, Rust 1.100.0 (pinned in `rust-toolchain.toml`),
Visual Studio 2022 Build Tools (MSVC x64) and the Windows SDK. Plan for about
20 GB of disk for `target/` (a release build is about 5 GB; a debug test
build adds about 15 GB).

From an "x64 Native Tools" command prompt (or after running `vcvars64.bat`):

```
cargo build --release
cargo test --workspace
target\release\openpoly.exe
```

`build.cmd` wraps cargo for the original development machine (it hard-codes
the toolchain and MSVC paths); edit it or call cargo directly. If disk is
short, `cargo test --workspace --release` reuses the release build.

Ignored tests need external resources and are run by hand with
`-- --ignored`: live Poly Haven/ambientCG, the real SigLIP 2 model and the
semantic benchmark, the 50k name-search benchmark, the viewer fps benchmark
and the SMB share test.

## Project layout

```
crates/          workspace crates (see the crate map)
integrations/    Blender add-on and its test
scripts/dnd/     live drag-and-drop automation (moves the real mouse)
docs/            behaviour notes, feature docs, checklist, screenshots
assets/          app icons (our own drawings)
.github/         CI
```

## Coding conventions

- Rust 2024 edition, `cargo fmt` style, `thiserror` errors in libraries,
  `anyhow` in binaries, `tracing` for logs.
- Windows-only code stays behind `cfg(windows)` with fallbacks.
- Behaviour ported from the original names the original function in a
  comment or doc; never paste its source.
- No secrets, model files, DLLs or anything from the original app in git.
  Test fixtures are generated or CC0.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md). By submitting a contribution you
agree that it is licensed under the PolyForm Noncommercial License 1.0.0.
Use short conventional commit messages (`feat:`, `fix:`, `docs:`).
`cargo build --release` and `cargo test --workspace` must pass.

Regenerating third-party notices after `Cargo.lock` changes:

```
cargo install cargo-about --features cli --locked
cargo about generate about.hbs -o THIRD-PARTY-NOTICES.html
```

---

# Comparison with the original Polydex

Statuses match [docs/feature-checklist.md](docs/feature-checklist.md), which
has the evidence and the full list of gaps.

| Feature | Original Polydex | OpenPoly | Status | Notes |
|---|---|---|---|---|
| Automatic asset identification | Groups maps, models and HDRIs into assets | Same rules ported (grouping, download tags, providers, tiling) | full | |
| PBR textures, models and HDRIs | PBR maps, HDR/EXR, common model formats | Maps, HDR/EXR, GLB/glTF, OBJ, FBX, BLEND (gzip/zstd, UVs, textures) | partial | Blender 5 files rejected; USD/STL/DAE indexed but not previewed |
| Smart preview detection | Uses existing previews | Same folders and naming rules | full | |
| Lightning fast local search | Name search; AI search with Pro | 3.6–7.9 ms name search on 50k assets; SigLIP 2 on DirectML, 72 ms median query | full | AI model load 26 s+ |
| Optimized network drive browsing | Throttled scanning of network drives | Network volume detection, throttled scan, pre-cache | partial | Only tested on an admin loopback share (blocked) |
| Drag and drop into your software | Drag into DCCs (with its plugins) and Explorer | OLE file drag; live drops into Explorer and Blender 4.5 with our add-on | full | C4D/3ds Max not tested live; Blender may show a handler chooser |
| Filter for asset type and extension | Type and extension filters | Same | full | |
| Cross platform compatibility | Windows and macOS | Windows only | out of scope | |
| Thumbnail generation | Images, HDRIs, 3D renders | Same, including textured BLEND | full | |
| Realtime 3D viewer | GPU viewer (`render3d.dll`) | wgpu GPU renderer, CPU fallback, HDRI lighting picker | full | Material/HDRI views on the CPU |
| Folder management | Folder context menu | Same items | full | |
| Online libraries | Poliigon, Poly Haven, ambientCG | All three, checksums, DCC format choice, "In library" state | partial | Poliigon never run live (needs an account) |
| Pro Search | Semantic text/image search and online semantic ranking, Pro plan | Semantic text/image search, Find similar, no plan check | partial | No online semantic ranking (Poliigon's server) |
| Create: PBR textures | Poliigon generation service, credits | Pluggable: Poliigon client, self-hosted API, local procedural | partial | Local backend is not ML |
| Create: models | Groundwork only | Pluggable: Poliigon v2, `/jobs` API, local procedural OBJ | partial | Local backend is not AI |
| Cloud sync | "SOON" | Folder, WebDAV and S3 two-way sync | partial | Manual sync, no remote lock |
| Team sharing | Reads team-plan state only | Team space on the sync storage, collections, share/download | partial | No invite flow; advisory roles |
| MCP | "SOON" | `openpoly-mcp`, stdio and Streamable HTTP, 7 tools | full | No semantic search tool; HTTP without auth |
| Blender add-on | Proprietary Polydex Blender extension (downloaded) | Own `openpoly_drop` extension for drops | full | Does not use the session protocol |
| Send to DCC | Plugins connect over the session API | Same protocol and tray, tested with a scripted plugin | partial | No OpenPoly plugin speaks it yet |

Not implemented from the original: related assets, the `polydex://` URL
protocol, DCC plugin download, the Blender remote library and the update
check.

# Roadmap

Near term:

- Verify Poliigon login, browse and download against the live service with
  a real account ([docs/poliigon-login.md](docs/poliigon-login.md)).
- Run the SMB test on a real, admin-created network share and time the
  throttling and pre-cache.
- Blender add-on: connect to the app's DCC session API so **Send to
  Blender** works without a drag.
- Read Blender 5 `.blend` files; roughness/metallic maps from `.blend`.
- Expose semantic search as an MCP tool; installer and release builds.

Mid term:

- GPU rendering for material and HDRI views; MSAA on the GPU path.
- Background sync schedule and a remote lock; team invite flow and member
  editor.
- Local ML backends for texture and model generation.
- Cinema 4D and 3ds Max plugins; live tests in both.
- Previews for USD, STL and DAE.

Long term:

- macOS and Linux builds (cross-platform is out of scope for now).
- Online semantic ranking with a self-hosted index.
- Related assets and the `polydex://` URL protocol.

# Status checklist

- [x] Automatic asset identification
- [ ] Support for PBR textures, models and HDRIs (partial: Blender 5 files, USD/STL/DAE previews)
- [x] Smart preview detection
- [x] Lightning fast local search
- [ ] Optimized network drive browsing (partial: real SMB share test blocked on an admin-created share)
- [x] Drag and drop into your software (Explorer, Blender add-on)
- [x] Filter for asset type and extension
- [ ] Cross platform compatibility (out of scope for now)
- [x] Thumbnail generation
- [x] Realtime 3D viewer
- [x] Folder management
- [ ] Online libraries (partial: live Poliigon login/download blocked on a user account)
- [ ] Pro Search (partial: no online semantic ranking)
- [ ] Create: PBR texture generation (partial: local backend is procedural)
- [ ] Create: model generation (partial: local backend is procedural)
- [ ] Cloud sync (partial: manual sync only)
- [ ] Team sharing (partial: no invite flow)
- [x] MCP server (stdio and HTTP)
- [x] Blender add-on
- [ ] Send to DCC (partial: no plugin of ours speaks the session protocol)

## Documentation

- [docs/feature-checklist.md](docs/feature-checklist.md): per-feature status, evidence and gaps.
- [docs/README.md](docs/README.md): behaviour notes on the original app.
- [docs/rebuild](docs/rebuild): requirements and design of the rebuild.
- [docs/screenshots/README.md](docs/screenshots/README.md): all screenshots.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to contribute.
