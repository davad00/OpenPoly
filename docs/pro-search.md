# Pro Search

## What the original gates behind Pro

Evidence from the original's server code (`server/src`, reference only, not committed):

- `semantic/__init__.py`: `SemanticSearch.eligible()` is true only when the
  account has a Pro plan **and** the SigLIP model is installed.
  `on_pro_plan_changed(False)` stops the thumbnail embedding scan and releases
  the ONNX session; `True` starts the scan.
- `service.py` (asset search): local name scores always run; the query vector
  (text, or a base64 `image` for search by image) is computed only when
  `eligible()`. Online vector hits are requested only with that vector.
  Search scores in results are shown only when eligible.
- `models.py`: the search request's `image` field "needs the semantic search
  toggle, a Pro plan and the model".
- `ranking.py`: fuses local name, local vector, online name and online vector
  hits by reciprocal rank (tiers like `token+semantic`, `online semantic`).
- `plan_manager.py` / `/subscriptions/plans`: plan lookup that feeds
  `has_pro_plan`.

So Pro Search = semantic (natural-language) search over local thumbnails,
search by image, semantic ranking of online results, and the fused ranking.

## OpenPoly

No plan check exists: semantic search is on whenever the SigLIP 2 model is
present (Settings → About → Download model, or user-supplied files under
`<data>/models/`). Implemented in Rust:

- Text-to-image semantic search and fusion with name search
  (`openpoly-search/src/fusion.rs`, `openpoly-semantic`).
- Search by image: `SemanticProvider::image_vector`, request `image` field
  decoded by `decode_image_arg`.
- Find similar (new): `SemanticProvider::similar(asset_id, limit)` ranks the
  library by the asset's stored thumbnail vector, excluding the asset.
  `Backend::similar` exposes it, and the asset context menu has **Find
  similar**, which shows the results on the Search page ("N asset(s) similar
  to ..."). Screenshot `docs/screenshots/p2-find-similar.png` (real SigLIP 2
  model, sample library).
- Online semantic ranking against Poliigon's server is not implemented (it is
  Poliigon's server-side index); online results use name ranking.

- GPU: the DirectML execution provider now registers for real (CPU
  fallback). On a GTX 1060, 984 real images: 360 ms per image indexed, 72 ms
  median text query; 6.7× faster indexing and about 8× faster queries than
  the CPU on the same 200 images (`semantic-search-run.md`).

Model files and `onnxruntime.dll` stay out of git.
