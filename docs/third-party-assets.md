# Third-party and bundled assets

| File | Source | License |
|---|---|---|
| `assets/openpoly_asset_type_file.webp` | Drawn for OpenPoly (Pillow script, page outline) | Project license (PolyForm Noncommercial); original work, no third-party content |
| `assets/openpoly_asset_type_hdri.webp` | Drawn for OpenPoly (sphere with horizon and sun) | Same |
| `assets/openpoly_asset_type_image.webp` | Drawn for OpenPoly (frame with mountains) | Same |
| `assets/openpoly_asset_type_material.webp` | Drawn for OpenPoly (2x2 tile grid) | Same |
| `assets/openpoly_asset_type_model.webp` | Drawn for OpenPoly (isometric cube) | Same |
| `assets/openpoly_preview_not_found.webp` | Drawn for OpenPoly (frame with "no" sign) | Same |

All six are 128x128 RGBA lossless WebP, embedded with `include_bytes!` in
`crates/openpoly-thumbs/src/fallback.rs`. They replace Poliigon's icons that
were committed earlier (see `.agents/tasks/openpoly/open-source-audit.md`).

The app has no window/exe icon, `.rc` file or bundled fonts; GPUI uses system fonts.
