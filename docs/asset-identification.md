# Automatic asset identification

`openpoly-index` classifies each file (`classify.rs`), then groups one folder's files into assets (`group.rs`).

- **Names.** `openpoly-core/naming.rs` drops resolution, LOD and preview tokens. A format tag right after a resolution (`_1K-JPG`, `_2K-PNG`) is dropped too, so `Bricks059_1K-JPG_Color.jpg` is "Bricks059".
- **Material downloads.** `.mtlx`, `.usd*` and `.blend` files with the same base name as two or more maps join that Material. They stay a Model when a real model format (`.fbx`, `.obj`, ...) has the same name.
- **In-folder previews.** A plain image named exactly like a model or material in the folder (ambientCG `Bricks059.png`) becomes that asset's preview (`promote_previews`).
- **Provider.** `provider_for` checks path tokens first, then file-name schemes in the original's order (ambientCG, Poly Haven, Poliigon; the `VendorHeuristic::execute` order in assetEngine.dll): `Name059_1K-JPG_*`, `name_diff_1k.jpg` / `name_06_4k.hdr`, `Name_COL_VAR1_4K.jpg` / `Poliigon_*` / `*_8K_HDR.exr`.
- **Preview folders.** An image added to a `renders`/`previews`/... folder updates the models beside it on the next watcher event or refresh, without a reset (`folder_previews_stale`).

Tests: `group.rs` (ambientCG, Poly Haven, Poliigon layouts), `scanner.rs` (`ambientcg_folder_scans_as_one_material`, `new_preview_folder_image_is_picked_up_without_reset`).
