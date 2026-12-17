# MCP server (`openpoly-mcp`)

## What the original Polydex has

I checked the original app for an MCP server and found none.

- **Server code** (`_extract/app/Polydex/server/src`, including `polydex_api.py`): no file mentions MCP. `polydex_api.py` is a client for Poliigon's cloud API. It covers online vector and image search, credits, subscription plans, and texture-generation jobs (list models, submit, poll, rename, feedback, upload preview). It has no tool or agent endpoints.
- **Local HTTP routes** in the original server: these are the app's own API for the QML UI and the DCC plugins (assets, tray, `dcc_clients/*`). None of them speaks JSON-RPC or MCP.
- **QML** (`extracted/qrc_raw/z_1904cce.qml`, the Pro upsell panel): the panel lists "Polydex MCP" with icon `POLYDEX_MCP` and a **"SOON"** tag, next to "Cloud Sync" and "Model file conversion", which are also tagged SOON. No other QML file refers to it.
- **Website** (https://www.poliigon.com/polydex): it advertises MCP as an upcoming Pro feature. I found nothing about the protocol or tool set.

In short, the original has only a placeholder for MCP. OpenPoly therefore uses its own design, built on the same data the app uses.

## Design

`crates/openpoly-mcp` builds a library (`openpoly_mcp::Server`) and a binary called `openpoly-mcp`. The binary speaks MCP (JSON-RPC 2.0, protocol `2025-06-18`; the server echoes the client's version back) over two transports:

- **stdio** (default): newline-delimited JSON-RPC on stdin/stdout.
- **Streamable HTTP** (`--http [host:port]`, default `127.0.0.1:8765`, endpoint `/mcp`, change it with `--path`). It binds to localhost unless you pass another address. `POST /mcp` takes one JSON-RPC message. A request gets its response as `application/json`, or as a single SSE event (`text/event-stream`) when the client's `Accept` lists only `text/event-stream`. Notifications get `202 Accepted`. `initialize` returns an `Mcp-Session-Id` header; an unknown session id gets `404`, and `DELETE /mcp` ends the session. `GET /mcp` returns `405` because the server never pushes server-initiated messages. Requests whose `Origin` header is not `localhost`, `127.0.0.1` or `[::1]` get `403` (DNS-rebinding protection). The transport has no authentication, so do not bind it to a public interface. It uses only the Rust standard library (no extra dependencies).

- It reads the library database (`library.sqlite`) through `openpoly-index` and ranks name searches with `openpoly-search::NameIndex`. These are the same code paths the app uses.
- It finds the data dir from `--data-dir <dir>`, else `OPENPOLY_DATA_DIR`, else the default (`%APPDATA%\OpenPoly`).
- Send-to-DCC goes through the running app. The server reads `runtime.json` for the HTTP port and calls `POST /dcc_clients/send`. The app then sends `import_asset` to the connected Blender, Cinema 4D or 3ds Max plugin. If no plugin is connected, the asset is queued in the importer tray.
- Generation runs through the `Generator` trait (`with_texture_generator`, `with_model_generator`). The binary attaches `generators::TextureGen` (`openpoly-gen-texture`) and `generators::ModelGen` (`openpoly-gen-model`). They pick their backend from the same environment variables as the app's Create page: the local procedural generator by default, `OPENPOLY_TEXGEN_URL` (+ `_TOKEN`) or `OPENPOLY_MODELGEN_URL` (+ `_KEY`) for a self-hosted API, `OPENPOLY_POLIIGON_API` + `OPENPOLY_POLIIGON_TOKEN` for Poliigon model jobs. Output goes to `output_dir`, else `OPENPOLY_CREATED_DIR`, else `Documents\OpenPoly\Created` (the app's Created folder, which the app indexes as a library).

### Tools

| tool | arguments | result |
|---|---|---|
| `search_assets` | `query`, `types[]` (model/material/image/hdri/project/file), `extensions[]`, `folder`, `limit` | ranked assets (id, name, type, folder, extensions, resolution, score) |
| `get_asset` | `asset_id` | details plus every file, with its PBR map type, resolution and size |
| `list_libraries` | none | library folders with asset counts |
| `get_thumbnail` | `asset_id` | the preview as MCP `image` content (PNG/JPEG/WebP, up to 8 MB) |
| `send_to_dcc` | `asset_id`, `dcc` (blender/cinema4d/3dsmax) | sent or queued (needs the app running) |
| `generate_texture` | `prompt`, `name`, `output_dir`, `resolution`, `seed` | the generator's JSON summary |
| `generate_model` | `prompt`, `name`, `output_dir`, `image_path`, `seed` | the generator's JSON summary |

Read-only tools carry `readOnlyHint`. Tool failures come back as `isError: true` results. An unknown tool returns JSON-RPC error -32602.

## Client configuration

Build the server with `build.cmd build --release -p openpoly-mcp`. The binary ends up at `target\release\openpoly-mcp.exe`.

**Claude Desktop** (`%APPDATA%\Claude\claude_desktop_config.json`), **Cursor** (`.cursor/mcp.json`) and other stdio MCP clients:

```json
{
  "mcpServers": {
    "openpoly": {
      "command": "C:\\path\\to\\openpoly-mcp.exe",
      "args": [],
      "env": { "OPENPOLY_DATA_DIR": "" }
    }
  }
}
```

Leave `env` out to use the default data dir. To point at another library, set `OPENPOLY_DATA_DIR` or add `"args": ["--data-dir", "D:\\..."]`.

**Kiro** (workspace `.kiro/settings/mcp.json`, or user-level `~/.kiro/settings/mcp.json`):

```json
{
  "mcpServers": {
    "openpoly": {
      "command": "C:\\path\\to\\openpoly-mcp.exe",
      "args": [],
      "disabled": false,
      "autoApprove": ["search_assets", "get_asset", "list_libraries", "get_thumbnail"]
    }
  }
}
```

**VS Code** (`.vscode/mcp.json`): `{"servers": {"openpoly": {"type": "stdio", "command": "C:\\path\\to\\openpoly-mcp.exe"}}}`.

**Claude Code:** `claude mcp add openpoly -- C:\path\to\openpoly-mcp.exe`.

Open OpenPoly itself when you want `send_to_dcc` to work. Search, details and thumbnails only need the database.

### HTTP clients

Start the server yourself, then point the client at the URL:

```
openpoly-mcp.exe --http              # http://127.0.0.1:8765/mcp
openpoly-mcp.exe --http 127.0.0.1:9000 --data-dir D:\MyLibraryData
```

**Kiro** over HTTP: `{"mcpServers": {"openpoly": {"url": "http://127.0.0.1:8765/mcp"}}}`.

**Claude Desktop** only launches stdio servers from its config file, so use the stdio entry above. To reach the HTTP server from Claude Desktop anyway, bridge it with `mcp-remote`: `{"mcpServers": {"openpoly": {"command": "npx", "args": ["mcp-remote", "http://127.0.0.1:8765/mcp"]}}}`.

**VS Code** over HTTP: `{"servers": {"openpoly": {"type": "http", "url": "http://127.0.0.1:8765/mcp"}}}`. **Claude Code**: `claude mcp add --transport http openpoly http://127.0.0.1:8765/mcp`.

Quick check with curl:

```
curl -i -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"curl\",\"version\":\"0\"}}}" http://127.0.0.1:8765/mcp
```

## Tests

`crates/openpoly-mcp/tests/client.rs` is a scripted client. It builds a library in a temp dir and indexes it with the real indexer. It then spawns the binary over stdio and runs `initialize`, `tools/list`, and one call per tool, including `generate_texture` and `generate_model` with the local backends into a temp folder. A mock of the app's HTTP API stands in for `send_to_dcc`. A second test checks that the `Generator` trait is called and that notifications get no reply. `tests/http.rs` starts the binary with `--http 127.0.0.1:0` and, over one keep-alive connection, runs `initialize` (session id header), a notification (202), `tools/list`, a `search_assets` call answered as SSE, and the error cases: unknown session (404), foreign `Origin` (403), loopback `Origin` (allowed), `GET` (405), wrong path (404), invalid JSON (400 / -32700), and `DELETE` ending the session. A unit test covers the origin check.

## Not done

- The HTTP transport has no authentication or TLS (it is meant for localhost), does not accept JSON-RPC batches (removed in the 2025-06-18 spec) and never opens a server-to-client SSE stream; nothing in the server needs to push messages.
- Name search rebuilds the name index on every call. That is fine for libraries of thousands of assets, but semantic (SigLIP) search is not exposed.
- `seed` is accepted but not passed on; the generator crates have no seed field.
