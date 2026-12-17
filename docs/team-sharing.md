# Team sharing

## What the original Polydex has

- **Teams through the Poliigon plan only.** `modules/poliigon_client/plan_manager.py`
  sets `has_team` from `meta.hasTeams` on the plan list, or from a non-empty
  `team_id` on the user's plan. It then hides plan upgrades for team members,
  because team contracts are handled separately. `upgrade_content.py` uses the
  flag to label the licence "Team" or "Individual", and `user.py` has a
  "professional (studio/team)" signup option.
- **`Polydex.exe`** has `hasTeam`, `teamIdChanged` and `team_id` strings, which
  means the C++/QML layer exposes a team property from the account. A QML debug
  account list includes "Limited Business" and "Unlimited Business" test users.
- **No sharing feature.** The QML, the Python routes and the Poliigon endpoints
  the server calls contain no shared libraries, shared collections or invites.
  The polydex web page returned almost no text when fetched (110 bytes), so it
  added no evidence.

## OpenPoly design

- `poliigon::PoliigonTeamClient` and `team_from_plan` read the team state from
  the Poliigon account the way the original does: `team_id` or `meta.hasTeams`.
  The client uses `GET /me` on `https://apiv2.poliigon.com/api/v2` with the
  bearer token and refuses non-HTTPS bases, with 127.0.0.1 allowed for tests.
  Which response carries the plan is inferred from the Python, not observed on
  a live account.
- `team::TeamSpace` provides self-hosted sharing on any Cloud Sync backend
  (folder, WebDAV or S3):
  - `team.json` holds the team name, the members (`owner`, `editor` or
    `viewer`) and the collection ids.
  - `collections/<id>.json` holds each collection's assets and their files.
  - `blobs/<blake3>` holds the file contents, deduplicated across collections.
  - Owners manage members, and the last owner cannot be removed. Editors
    share and unshare assets, which can be a single file or a whole asset
    folder. Anyone can fetch a collection into a local library folder, and
    files that are already up to date are skipped.
- Roles are advisory. Anyone with write access to the storage can edit the
  JSON, so real access control belongs on the storage (share or bucket
  permissions).
- **UI**: `crates/openpoly/src/team_page.rs` shows the Poliigon plan state,
  the members and the shared collections (asset count and size), with a
  **Create team** button (owner = `member_name` from `sync.json`, plus a first
  "Shared" collection) and a **Download** button per collection that fetches it
  into the Created folder and indexes it. The asset context menu has **Share to
  team**, which adds the asset (its folder, or the single file) to the first
  collection. Screenshot: `docs/screenshots/p2-team.png`.

## Limits

- There is no invite flow and no member editor in the UI: an owner adds
  members with `TeamSpace::set_member` (or by editing `team.json`). Shares
  always go to the first collection; there is no collection picker, and no
  notifications.
