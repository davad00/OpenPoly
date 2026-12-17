# Cloud Sync

## What the original Polydex has

- The Pro upsell screen in the QML lists "Cloud Sync" with a `SOON` tag, next to
  "Polydex MCP" and "Model file conversion" (also `SOON`). Generate PBR textures
  and Pro Search are the only Pro items without the tag.
- The Python server (`server/src`, including `api_server.py`, `service.py`, the
  `endpoints/` package and `modules/poliigon_client/api.py`) has no sync route
  and no sync client. The only "cloud" hits are Cloudflare thumbnail URLs for
  online assets.
- A string scan of `Polydex.exe` turned up no sync strings or endpoints. The
  only related strings are the team-plan ones described in `team-sharing.md`.
  `assetEngine.dll` was too big for a quick scan, and the Python and QML give
  no reason to expect a sync feature in it.
- The Poliigon API endpoints the server calls (`/me`, `/assets/...`,
  `/downloads/ids`, `/subscriptions/update`, `/online-libraries/assets`, ...)
  include nothing for uploading or syncing user files.

So the shipping app has no Cloud Sync, and Poliigon has no sync API that
OpenPoly could reverse-engineer. OpenPoly designs the feature itself.

## OpenPoly design (`crates/openpoly-sync`)

- **Backends** (`Backend` trait with get/put/delete):
  - `FolderBackend`: any shared folder, such as a NAS share or a Dropbox or
    OneDrive folder. It writes to a temp file and then renames it.
  - `WebDavBackend`: Nextcloud, ownCloud, Apache mod_dav or `rclone serve
    webdav`, with optional Basic auth. Parent collections are created with MKCOL.
  - `S3Backend`: S3-compatible stores (AWS, MinIO, R2, B2) with path-style URLs
    and AWS SigV4 signing.
- **Sync engine** (`sync::SyncEngine`): a three-way merge between the local
  folder, the remote manifest at `<prefix>/.openpoly-sync/manifest.json` (path
  to blake3 hash and size), and the merge base saved locally after the last
  sync. One-sided edits and deletes are propagated. When both sides change a
  file, both versions are kept: the remote copy becomes
  `name (conflict <date>).ext` on both sides. A local delete loses to a remote
  edit.
- **Settings**: `<data dir>/sync.json` (`config::SyncSettings`) holds the
  backend, the synced folders with their remote prefixes, and the team prefix.
  WebDAV and S3 secrets are never stored. The config holds the names of the
  environment variables that contain them.
- **UI**: `crates/openpoly/src/sync_page.rs` shows the backend, the folders
  and the last result, and has a "Sync now" button. `run_sync` does the work.

## Limits

- No background or scheduled sync, no file watcher trigger, and no in-app
  editor for the backend. The backend is configured in `sync.json`.
- Whole files are transferred, with no delta or chunking. Concurrent syncs
  against the same prefix can race on the manifest, because there is no
  remote lock.
