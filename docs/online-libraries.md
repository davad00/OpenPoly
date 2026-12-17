# Online libraries (Poliigon, Poly Haven, ambientCG)

Reference: the original's `server/src/poliigon_online_library.py` and
`endpoints/online_libraries.py`, plus the QML strings in `Polydex.exe`
(option pill rows with greyed-out `disabledIds`, quick download with a
percentage on the card, prior-download state). Rust: `crates/openpoly-online`
(`jobs.rs`: options and download jobs, `lib.rs`: Poliigon client) and
`crates/openpoly-online-public` (Poly Haven, ambientCG).

## Page
- Source chips: Poliigon, Poly Haven, ambientCG. Library chips filter by
  library (the public sources list one library per asset type). Poliigon also
  has "Free only".
- Poliigon account bar: email + masked password form (`POST /login`), or
  "Log in with browser" (`/initiate/login` then polling `/validate/login`),
  "Logged in as <name> <plan>", "Log out". See `poliigon-login.md`.
- Every card has a Download button for every source (quick download with the
  default options). While the download runs, the button shows the percentage.
  After it finishes, the card shows a "Downloaded" badge.
- Clicking a card opens the download options panel. It has "Open on web",
  one row of pills per option group (Resolution, File type, Software for
  Poliigon), and greyed pills for values that no option set offers with the
  choices above. It also has Download, a progress bar with
  "x of n files", and the result of the last download.

## File options
Every source answers `asset_details` with `file_options` (groups with
values), `option_sets` (offered combinations) and `default_file_options`.
- Poliigon: from the API, defaults by `add_default_file_options` (prefers jpg,
  keeps the watermark rule).
- Poly Haven: built from `/files/{id}`. Resolutions 1k..16k; formats jpg/png/exr
  for textures, hdr/exr for HDRIs, gltf/fbx/blend/usd for models. The default
  is 1k in the first format.
- ambientCG: built from the download attributes (`1K-JPG` -> resolution `1K`,
  file type `JPG`). The default is 1K-JPG.

`pick_file_options` follows `_pick_default_file_options`. It narrows the
groups in order to the last-used value, else the default. Watermark rows are
allowed only when the default is the watermark. Like the original's
`_dcc_option_group`, `pick_file_options_for` then narrows the `software`
group (else a model's `file_type`) to the connected DCC's preferred format
order (Blender glTF/USD/FBX/blend/OBJ, 3ds Max FBX/max/glTF/skp, C4D
glTF/FBX/c4d, SketchUp); with several different DCCs connected only the
default is used. The options panel and the card quick download use the
app's live DCC sessions. Picking a pill keeps the later groups' choices when a set
still offers them, else it takes the first set offered (`FileOptionsModel::select`).

## Download jobs (`DownloadManager`)
Mirrors `submit_download_job` / `_run_download_job`:
- At most 2 assets run at once, with up to 8 files each, smallest first.
- Files go to `<data>/online_downloads/<job>` (staging) through `.part`
  files, with live byte progress. The size is checked against `bytes`.
  Only https URLs are allowed, plus loopback in tests.
- A 403/410 (`url_expired`) re-requests the download urls once per expiry
  wave, up to 3 attempts.
- Zips are extracted and deleted. Poly Haven `_nor_dx` maps are skipped, and
  ambientCG `NormalDX` maps are deleted (the original's SOFT-4036 overrides).
- The staging folder is moved to
  `<first library>/Online Downloads/<Source>/<Textures|Models|HDRIs>/<clean name>`,
  with " (2)" and so on when the name is taken (`_clean_name`, `_allocate_name`).
  The library scan then picks the files up.
- Jobs are kept as prior downloads in `<data>/online_downloads.json`. On the
  next start, unfinished jobs become failed and staging is cleared.
- The last non-watermark options are remembered for the next quick download.

- Files with a `checksum` (`md5:<hex>` or `sha256:<hex>`; Poly Haven passes
  its `md5`) are hashed while streaming. A mismatch deletes the `.part` and
  fails the job with `download_incomplete`. Unknown algorithms are not checked,
  as in the original.
- "Succeeded once indexed" (`_mark_succeeded_if_usable`): after placement the
  app asks the index to detect changes and polls for assets in the folder.
  The job becomes `Succeeded` with the asset ids, or `Failed` with
  `detection_timeout` after 120 s. Cards show "Indexing…" then "In library".
- Dragging an online card drags the indexed asset's files (the normal local
  drag). While the asset is still downloading or waiting for the index, the
  drag is remembered and a toast says when it is ready; a never-downloaded
  asset starts a quick download. The original lets a DCC add-on wait for the
  job during the drop; an OS file drag cannot, because the files must exist
  at drop time.

## Search
- Poliigon: the API (`GET` browse, `POST` with `query`).
- ambientCG: the API's `q=` search, sorted by `Popular`.
- Poly Haven: the API has no search. The full `/assets?t=all` list is fetched
  once and ranked locally. Per query word, the score is: whole word in name or
  id 10, tag 6, category 5, word prefix 3, substring 1. A word that matches
  nothing drops the asset. Plurals are folded (`bricks` = `brick`). Ties go to
  the download count. `category` filters work. The original sends Poly Haven
  queries through Poliigon's server, whose ranking is not public, so this is
  an approximation and the order can differ.

## Tests
`build.cmd test -p openpoly-online -p openpoly-online-public`: 20 + 9 tests
(options model, picking, DCC format choice, checksum mismatch, succeeded
once indexed, names, a full job against a loopback server with an expired
url, zip, DirectX normal skip, collision naming and reload, a
failing job, restart state, Poly Haven ranking, option building for all three
sources). `-- --ignored` runs the live Poly Haven/ambientCG test.

Poliigon was never run against the live API (no account). Everything was
tested with mocks only.
