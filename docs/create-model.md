# Create: Model Generation

## What the original Polydex has

- `server/src/poliigon_gen.py` and `polydex_api.py` wrap Poliigon's v2 generation API
  (`{api_url_v2}/generate*`, bearer auth from the Poliigon login):
  - `GET /generate/models?asset_type=<texture|model|...>`: list the models
  - `POST /generate`: submit `{asset_type, model_id, input:{text_prompt|image_url|image_base64|output_id}, count, resolution, map_types?, source_image_url?}` with an `Idempotency-Key` header, which returns `{job_id}`
  - `GET /generate/{id}`: job `{status: queued|processing|succeeded|failed, outputs:[{signed_url, ...}], error_code, credits_reserved/charged, expires_at}`. Signed URLs expire, and the client re-fetches the job on a 403.
  - `GET /generate?statuses=&limit=&cursor=` (list), rename, `POST /generate/{id}/feedback`, `POST /generate/{id}/preview` (upload a rendered preview).
- The local routes in `endpoints/generate.py` are `POST /generate`, `/models`, `/status`, `/jobs`, `/stage`, `/save`, `/opened` and `/feedback`. A polling thread downloads finished outputs into a pending folder, and `/save` moves them into a chosen library folder under a name derived from the prompt.
- The submit path in the shipped build hardcodes `asset_type: "texture"`. `list_models` takes the asset type as a parameter, and the QML has `GenerateModelPreview.qml` (it loads a generated model file and grabs a preview image). The QML preview components also have a `mode === "model"` (labelled "3D View"). So the backend and UI are prepared for model jobs, but the shipped app only submits texture and PBR jobs. One QML screen still says "coming soon".
- Pro gating: Create needs a Poliigon login and AI credits (the `AiCreditsLabel` and `GetAiCreditsPopup` QML components, plus `purchase_credits` and the subscription plans). It is not limited to the Pro plan.
- The polydex web page could not be fetched (it timed out).

## OpenPoly implementation (`crates/openpoly-gen-model`)

Public API:
- `ModelRequest { prompt, image_url, image_base64, model_id, name }`
- `BackendConfig::{Local, Poliigon{api_url, token}, Http{base_url, api_key}}`, built with `backend_from_config`
- the `ModelBackend` trait (`submit`, `poll`, `fetch`)
- `generate(backend, req, dest_folder, timeout, poll_every) -> GeneratedModel { job_id, asset_dir, model_path, files }`

Each output is written as `<dest>/<Name>/<Name>.<ext>` (glb/gltf/obj/fbx). A second folder with the same name gets `_2`. The indexer then picks the folder up as a model asset.

Backends:
- **Poliigon**: the v2 protocol above, with `asset_type: "model"`. It works only if Poliigon enables model jobs for the account.
- **Self-hosted HTTP**: `POST {base}/jobs` with the same body, which returns `{job_id}`. `GET {base}/jobs/{id}` returns `{status, outputs:[{url, ext?}], error?}`. A small wrapper around TripoSR or Hunyuan3D can serve this.
- **Local procedural**: works offline and needs no model weights. It makes a parametric OBJ, picking the shape (sphere, barrel or cylinder, cone, torus, box, or a seeded blob) from words in the prompt. This is a placeholder, not AI.

The page reads its backend from the environment: `OPENPOLY_MODELGEN_URL`/`_KEY`, or `OPENPOLY_POLIIGON_API`/`_TOKEN`. With neither set it uses the local backend.
