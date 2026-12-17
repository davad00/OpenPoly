# Local library features (stream E)

This page covers drag-out, tiling detection, smart preview detection,
network drive browsing, folder management and cross-platform gating.

## Drag and drop out of the app

Press the left button on an asset card and move the pointer 6 px or more.
The app reads the asset's files, then starts a Windows OLE drag:

- `openpoly_fileops::drag::drag_files_with_image` builds a shell data object
  with `SHCreateDataObject` from the files' common parent folder and the
  item PIDLs relative to it (`ILCreateFromPathW`, `ILFindChild`), which
  carries `CF_HDROP` and the shell ID list. An earlier version passed
  desktop-relative absolute PIDLs, and Explorer refused the drop. The card's
  cached thumbnail (at most 128 px) is attached through `IDragSourceHelper`
  as the drag image. It then runs `SHDoDragDrop` with
  the shell's default drop source, allowing copy and link.
- Explorer, Blender, 3ds Max, Cinema 4D and other apps that accept dropped
  files receive the paths. The asset's files stay where they are, because
  move is never offered.
- The drag loop runs on the UI thread inside a `cx.spawn` future and outside
  any entity update, because it pumps window messages until the button is
  released (`asset_card.rs`, `Workspace::start_drag_out`).
- On other platforms `drag_files` returns an error, which the app shows as a
  toast.
- Verified by hand: dragging Bricks059 (4 maps), Duck and studio_small_09
  onto an Explorer folder copied all 6 files. A drop into a DCC was not
  tested.
- The original drags a `.polydex` quick-import file for its DCC add-ons (see
  `docs/drag-and-folders.md`); OpenPoly drags the asset's real files.

## Tiling detection and filter

Setting: Settings → General → "Detect tiling textures"
(`[standalone] use_tiling_detection`).

- `openpoly_thumbs::tiling::detect_tiling` analyses the image at up to 256 px.
  For each axis it compares the wrap-around seam (first column against last
  column, first row against last row) with the difference between
  neighbouring pixels and the difference between columns 1/3, 1/2 and 2/3 of
  the image apart. A score at or below 0.35 on both axes counts as tiling.
- The indexer runs it for Material and Image assets while the setting is on.
  It uses the lowest-resolution COL/DIFF map, or else the first non-preview
  image. The result goes into `assets.metadata.tiling` (true/false; the key
  is absent when the asset was not analysed). Detection runs before the
  database write lock is taken.
- Turning the setting on queues a change scan
  (`Backend::set_use_tiling_detection`). Folders whose candidate assets have
  no flag are processed again, even when their files are unchanged.
- Filter: `applied_filters.tilings` takes `"tiling"` and/or `"non_tiling"`
  (`AssetQuery::tiling`). `list_tilings: true` returns the values that have
  matches in `available_tilings`. While the setting is on, the command bar
  shows "Tiling" and "Non-tiling" chips.

## Smart preview detection

The thumbnail order is unchanged: a preview with the asset's name, then any
preview, then the lowest-resolution colour map, then the first image. One
step is added for models that have no preview image of their own. The
indexer looks in sibling folders named `preview(s)`, `render(s)`,
`thumb(s)`, `thumbnail(s)` or `.previews` for an image whose base name
matches the model, or starts with the model's name (for example
`chair_render_01.png`). When the folder holds a single model and the preview
folder holds a single image, that image is used
(`openpoly_thumbs::select::{preview_folder_images, pick_preview_in}`).

Adding, renaming or removing an image in a preview folder updates the
models beside it on the next watcher event or refresh, without a reset
(`folder_previews_stale` in `openpoly-index/src/scanner.rs`). A model with no preview image at all
uses its own model file as the thumbnail source, and the thumbnailer renders
it in 3D (GLB/glTF, OBJ, FBX, BLEND).

## Network drive browsing

- `openpoly_index::is_slow_volume` returns true for UNC paths (`\\server\share`,
  `\\?\UNC\...`) and for mapped drives whose type is `DRIVE_REMOTE`
  (`GetDriveTypeW`). On other systems it returns true for paths on nfs, cifs,
  smb, sshfs and similar mounts listed in `/proc/mounts`.
- Throttled scanning: on a slow volume the indexer waits 5 ms between folder
  listings (`SLOW_VOLUME_PAUSE`), so a scan does not use the whole link while
  the user browses.
- Pre-caching: when a scan of a library on a slow volume finishes, the
  `polydex-precache` thread creates the 256 px grid thumbnails for every
  asset in it, one at a time (`openpoly_server::backend::precache_folder`).
  Browsing then reads local PNGs instead of full-size images over the
  network.
- Tested over real SMB with the ignored test `scans_real_smb_share` on
  `\\localhost\H$` (a dedicated share needs elevation): 20 materials, first
  scan 294 ms, unchanged rescan 203 ms with no folders rewritten. See
  `docs/network-drives.md`.

## Folder management

The folder context menu has everything the original's menu has: Refresh,
Copy path, Reveal, Remove (libraries), Cut, Copy, Paste, Rename and Delete
to the Recycle Bin (subfolders). It also has "New folder", which opens the
name dialog, calls `openpoly_fileops::create_folder` (Explorer name rules,
refuses existing names) and refreshes the parent. Folders move or copy
between libraries with Cut/Copy and Paste. Hand run: Copy on `Cone`, Paste
on `Duck` copied the folder on disk (`docs/screenshots/folder-menu.png`).

## Cross-platform

- Windows-only calls are behind `#[cfg(windows)]`: single-instance mutex and
  message box, Explorer reveal, `ShellExecuteW`, OLE drag-out and the drive
  type check. Each has a non-Windows branch.
- The `windows-sys` dependency is target-gated in `openpoly-fileops` and
  `openpoly-index`. It is unconditional in `crates/openpoly/Cargo.toml`.
  That compiles on other targets, but it could move under
  `[target.'cfg(windows)'.dependencies]`.
- Folder-scope SQL patterns use `std::path::MAIN_SEPARATOR` instead of a
  hard-coded `\`.
- Data folders: `%APPDATA%`/`%LOCALAPPDATA%` on Windows. Elsewhere they are
  `$XDG_DATA_HOME` (default `~/.local/share`) and `$XDG_CACHE_HOME` (default
  `~/.cache`).
- No cross-target `cargo check` was run. The pinned 1.100.0 toolchain was
  installed without a rustup proxy, so `rustup target add` is not available,
  and the bundled SQLite and GPUI build scripts need a C toolchain for the
  target.
