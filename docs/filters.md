# Filters

Type, extension and tiling filters are AssetQuery fields in crates/openpoly-index/src/query.rs.

## Tiling on models

Tiling detection now also runs on Model assets, judged on the model folder's own colour map (test tiling_detection_covers_model_textures). Textures embedded inside GLB/FBX files are not analysed.


