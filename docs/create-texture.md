# Create: PBR texture generation

## What the original Polydex has

Sources: `server/src/poliigon_gen.py` (job lifecycle), `server/src/polydex_api.py` (remote calls), `server/src/endpoints/generate.py` (local routes), `server/src/models.py` (request and job models), and the extracted QML (`GenerateMaterialPreview.qml` and the Create screen view model calls `startBaseColorMapGeneration` / `startPbrGeneration`). This file paraphrases them; no source is copied.

### Behaviour
- There are two stages. The **base color** stage takes a text prompt (or an image) and returns 1..N base color variants. The **PBR** stage takes one image, either a chosen variant or a user image, and returns the full map set. The PBR model takes no prompt.
- `count > 1` is only allowed for base-color-only jobs.
- Jobs run remotely. A single poller thread runs every 3 s while any job is queued or processing. It lists active jobs, and when a job drops out of the list it fetches that job, downloads its outputs and broadcasts `generation_status_changed` to the UI.
- Outputs are staged in `<appdata>/created/<job_id>/`. A `.asset-name` stamp in that folder stores the name, so jobs can be recovered after a restart. If one output fails, the whole job fails.
- Saving copies the files into a folder the user picks. A PBR job gets a folder of its own; a base color job saves one bare file. Names get " (N)" on conflict. The job is then renamed remotely (PATCH).
- The asset name is the prompt, title-cased, with Windows-illegal characters removed, trimmed to 40 characters, with trailing dots and spaces stripped. File names are `<Name>_<Token>[_Var<n>].<ext>`, with tokens BaseColor, Normal, Roughness, Metalness, Displacement (height) and AO. These are the recognizer's tokens, so the result indexes as a material.
- The app renders a sphere preview (`<Name>_Preview.png`) locally and uploads it to the job.
- Users can send feedback: a positive or negative rating, and a negative rating needs an issue.

### Remote API (`https://apiv2.poliigon.com/api/v2`, Bearer token)
| Call | Purpose |
|---|---|
| `GET /generate/models?asset_type=texture` | list models, `{"data":[...]}` |
| `POST /generate` + `Idempotency-Key: <uuid4 dashed>` | submit. Body `{asset_type:"texture", model_id, input:{text_prompt?, image_url?, image_base64?, output_id?}, count, resolution?, map_types?, source_image_url?}`. Reply `{"data":{"job_id":<int>,"status"}}`. Retried once with the same key on a connection error |
| `GET /generate/{id}` | job: status (queued/processing/succeeded/failed), `outputs[{map_type, signed_url, variant_index, output_status}]`, previews, credits_reserved/charged, expires_at |
| `GET /generate?status=a,b&limit&cursor` | list jobs (default 25, max 100) |
| `PATCH /generate/{id}` `{name}` | rename |
| `POST /generate/{id}/feedback` | rating/issue/comment |
| `PUT /generate/{id}/preview` (multipart) | upload the sphere preview |
| `/subscriptions/plans`, purchase credits | credit packs |

Signed URLs expire after about an hour. A 403 on download triggers a re-fetch of the job.

### Local routes the UI used
`/generate`, `/generate/models`, `/generate/status`, `/generate/jobs`, `/generate/stage`, plus save, feedback and screen-opened routes.

### Pro gating
The QML shows "Generate PBR textures with Polydex Pro" and an AI credits label (`aiGenerationCreditBalance`). Generation needs a Poliigon login, a Pro plan and credits. A PBR run has its own credit cost (`pbrRunCost`).

## OpenPoly implementation (`crates/openpoly-gen-texture`)
- The `Generator` trait has `models`, `submit`, `poll` and `fetch`. `generate_blocking(backend, req, library, interval, timeout)` returns a `SavedMaterial {job_id, name, folder, files}` and writes `<library>/<Name>/<FileName>_<Token>.png`.
- `HttpBackend::poliigon(token)` is the reverse-engineered client: the same endpoints, the `data` envelope, integer job ids, idempotent retry and the PBR-prompt rule. It is tested against a mock server.
- `HttpBackend::new(url, token, label)` works with any self-hosted service that speaks the same wire shape. Select it with `OPENPOLY_TEXGEN_URL` / `OPENPOLY_TEXGEN_TOKEN`.
- `ProceduralBackend` runs locally and needs no network or model weights. It makes seamless value-noise/fBm maps whose pattern (brick, tile, wood, metal, noise) and palette follow keywords in the prompt. It writes all six maps; the normal map is derived from height and AO from a height cavity.
- The UI is `crates/openpoly/src/create_texture_page.rs`. It has a prompt, a 1K/2K/4K choice and a Generate button, and lists the results. Output goes to `<data>/created/`.

Not implemented: sphere preview upload, feedback, credit purchase, and listing or adopting jobs started on the website.
