# Poliigon login and authenticated downloads

Source of truth: `_extract/app/Polydex/server/src/modules/poliigon_client/api.py`
(`log_in`, `log_in_with_website`, `check_login_with_website_success`,
`log_out`, `get_user_info`, `_request_identified`,
`download_online_library_asset`) and `server/src/poliigon_online_library.py`
(file download, zip extraction, URL refresh). Rust: `crates/openpoly-online`.

## API flow (base `https://apiv2.poliigon.com/api/v2`, override with `OPENPOLY_POLIIGON_API`)

| Step | Request | Notes |
|---|---|---|
| Email/password login | `POST /login` `{"email","password"}` | Body `access_token`. A message containing "do not match" maps to `wrong_credentials`. No `format=plain`, no identity header. |
| Browser login, start | `POST /initiate/login` `{"platform":"polydex","meta":{addon_version,software_version,software_name}}` | Returns `login_url` (opened in the browser) and `login_token`. |
| Browser login, poll | `POST /validate/login` `{"platform","login_token","meta":{optin:false,...}}` | 401 means "not yet"; success carries `access_token`. The UI polls every 2 s for 5 min. |
| Account | `POST /me?format=plain` (Bearer) | `user.name`, `subscription.plan_name`; no subscription means "No plan". |
| Any browse call | as before | With a token: `Authorization: Bearer <token>` and no `X-Anonymous-Id` (only one of the two is sent). A 401 on a token request forgets the token (`set_on_invalidated`). |
| Download urls | `POST /online-libraries/assets/{id}/download?format=plain` `{"file_options":{...}}` or `{}` for the whole asset | `results.files[]`: `name`, `path`, `url`, `bytes`, `checksum`, `container` (`"zip"` or null). |
| Files | `GET <url>` (https only) | Written through `.part`, size checked against `bytes`, kept inside the destination (no `..`/absolute paths); zips extracted and deleted. 403/410 report `url_expired`. |
| Logout | `POST /logout?format=plain` (Bearer) | The token is forgotten locally even if the call fails. |

`OnlineLibrary` (trait) gained default methods, so other implementations
compile unchanged: `login`, `start_website_login`, `check_website_login`,
`logout`, `refresh_account`, `download_to`. `download` now works when logged in.

## Token storage

The original stores the token in its settings ini. OpenPoly stores it in
the OS credential store through the `keyring` crate: Windows Credential
Manager (generic credential, target service `OpenPoly`, user `poliigon`),
macOS Keychain, Linux keyutils. The token is held in memory in a `Mutex`,
never logged, never written to a file, and `WebsiteLogin`'s `Debug` prints
no fields. Tests use `MemoryTokenStore` and a loopback mock HTTP server.
To remove a stored login by hand: Control Panel, Credential Manager, Windows
Credentials, entry `poliigon.OpenPoly` (or log out in the app).

## UI

`crates/openpoly/src/online_login.rs` (`OnlineLogin` entity): "Log in"
opens the browser flow, a waiting state with Cancel, then "Logged in as
<name>" with the plan and "Log out". It emits `OnlineLoginEvent::Changed`.
The logged-out bar also has an email field and a masked password field
(`TextInput::set_masked`: dots, no copy/cut) with "Log in" (`POST /login`);
the password field is cleared after each attempt.

## Not verified live

No Poliigon credentials were available, so every flow is tested only
against mocks shaped after the Python client. Live verification needs the
user's Poliigon account:

1. Log in with the browser flow; confirm the API accepts `platform: "polydex"`
   from a non-Polydex client and that `/validate/login` returns 401 while pending.
2. Check `/me` field names for the user name (`user.name` is a guess, with
   `first_name` and `email` as fallbacks).
3. Download a free asset and a paid one (this spends Poliigon credits for
   paid assets); confirm the `files[]` shape and zip handling.
4. Restart the app and confirm the login persists; log out and confirm the
   Credential Manager entry is gone.

The UI downloads through `DownloadManager` (see `online-libraries.md`), which
re-requests expired urls, reports byte progress and places the folder.
Known gaps: no checksum check, and file options default to non-unlimited
(`add_default_file_options(.., false)`) regardless of plan.
