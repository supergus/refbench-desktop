# AI Agent Privacy Audit Guide

This file is written for AI agents, label engineers, and anyone else who needs to verify RefBench privacy claims from source. Read [`README.md`](README.md) for the human build notes. Treat this guide as the audit checklist.

Do not assume a claim is true because it appears here. Open the cited files and confirm the behavior.

## Why we open-sourced this repo

RefBench measures commercial and unreleased mixes. Engineers, labels, and their AI agents need to verify the privacy guardrails without trusting a closed binary or a marketing page.

This public tree exists so an independent reader can confirm:

- audio is decoded and measured on the engineer's machine
- sync uploads a compact numeric TrackVector, not the waveform
- login is a public OAuth 2.1 PKCE client with no embedded secrets
- the crates contain no hidden telemetry uploader

## How this fits into RefBench

1. The local `refbench` desktop/CLI app measures the mix (and optional Pro bus stems) on the engineer's machine. Audio never leaves the studio.
2. `--sync` uploads only the ~5 KB numeric `.refbench.json` feature vector to the user's RefBench account (`https://api.refbench.app` / `https://refbench.app/projects/`).
3. The user's AI bot connects via hosted Remote MCP (`https://mcp.refbench.app/mcp`, OAuth 2.1) and can also read `https://refbench.app/llms.txt` and `https://refbench.app/integrate/reference/`.
4. The bot compares the synced bounce against RefBench's ready-made or custom reference corridors and returns targeted, bus-specific mix recommendations.

This repository is step 1 and the client half of step 2. The hosted catalog, account pages, and Remote MCP server are separate services. Agent docs for those services are at `https://refbench.app/llms.txt` and `https://refbench.app/integrate/reference/`.

## How an agent can audit it quickly

Read these entry points first:

| Concern | File | Symbols |
| --- | --- | --- |
| Decode | `crates/refbench-dsp/src/audio.rs` | `decode_file` |
| Measure | `crates/refbench-dsp/src/analyze.rs` | `analyze_file`, `prepare_file` |
| Pipeline | `crates/refbench-dsp/src/pipeline.rs` | `AnalysisPipeline::analyze_file` |
| Schema | `schemas/track-vector.schema.json` and `crates/refbench-dsp/src/vector.rs` | TrackVector structs |
| Shared core | `crates/refbench-core/src/lib.rs` | config, OAuth, reports, DSP job, vector-only sync |
| CLI | `crates/refbench-cli/src/main.rs` | `analyze --sync`, `login`, `mcp` |
| Native GUI | `crates/refbench-app/src/main.rs` | `eframe` + glow window; no WebView, no JavaScript |
| Desktop update check | `crates/refbench-app/src/update.rs` | launch-time `GET {api_url}/v1/desktop/version`; verified self-update |
| GUI drop logic | `crates/refbench-app/src/drop.rs` | folder scan, mix heuristic, stem promotion |
| Sync payload | `crates/refbench-core/src/sync.rs` | `build_sync_payload`, `upload`, `basename_only`, `payload_has_audio_bytes` |
| HTTP | `crates/refbench-core/src/api.rs` | `request`, `send`, `bearer_token` |
| OAuth | `crates/refbench-core/src/oauth.rs` | `login`, `login_with`, `generate_pkce`, `pkce_s256`, `register_client`, `exchange_code` |
| Credentials | `crates/refbench-core/src/config.rs` | `config_path`, `save_oauth`, `DEFAULT_API_URL`, `DEFAULT_MCP_URL` |
| Local MCP | `crates/refbench-cli/src/mcp.rs` | `compare_bounce`, `api::request` call sites |
| Local reports | `crates/refbench-core/src/report.rs` | `write_reports` |
| Analyze job | `crates/refbench-core/src/job.rs` | `run_analyze_job` |
| macOS app wrapper | `packaging/macos/RefBenchLauncher.swift` | CLI-only Terminal handoff; unused when bundling `refbench-app` |
| macOS bundle metadata | `packaging/macos/Info.plist` | `CFBundleDocumentTypes`, `public.folder`, `CFBundleIdentifier` |
| macOS bundle build | `packaging/macos/build_app_bundle.sh` | GUI bundle by default, optional `--cli` launcher, optional `codesign` |

Suggested first commands from the repository root:

```bash
rg -n "ureq::" crates/refbench-core crates/refbench-cli crates/refbench-app
rg -n "measurements/sync|client_secret|telemetry|analytics" crates schemas
rg -n "pcm|waveform|audio_bytes" crates/refbench-core/src/sync.rs schemas/track-vector.schema.json
rg -n "WebView|wry|javascript|WKWebView" crates/refbench-app
rg -n "URLSession|NWConnection|import Network|CFNetwork" packaging/macos
cargo test --workspace
```

## What to check

### Every outbound HTTP call

Confirm the binary only talks to the configured API and MCP hosts, with no hidden telemetry or audio upload.

1. Search `crates/` for `ureq::`, `reqwest`, `hyper`, and raw sockets used as clients.
2. Catalog, compare, similar, corridor, ingest, whoami, and sync traffic goes through `api::request` / `send` in `crates/refbench-core/src/api.rs`. The URL is `{config.api_url}{path}`. The default `api_url` is `https://api.refbench.app` (`DEFAULT_API_URL` in `config.rs`).
   The GUI launch check is a separate unauthenticated `GET {api_url}/v1/desktop/version` in `crates/refbench-app/src/update.rs`. It sends no audio, credentials, or measurement payload. A mandatory upgrade may then download the platform release asset and `SHA256SUMS.txt` over HTTPS, still with no audio upload.
3. OAuth traffic is in `crates/refbench-core/src/oauth.rs`:
   - `POST {mcp_url}/oauth/register`
   - browser navigation to `{mcp_url}/oauth/authorize?...&code_challenge_method=S256`
   - `POST {mcp_url}/oauth/token` for code exchange and refresh
   - `GET {api_url}/v1/auth/me` after login
   - default `mcp_url` is `https://mcp.refbench.app` (`DEFAULT_MCP_URL`)
4. The OAuth callback listener binds `127.0.0.1` only (`oauth::login`). That is a local loopback server, not an outbound telemetry channel.
5. `refbench mcp` speaks JSON-RPC on stdin/stdout. Its catalog tools call `api::request`. `analyze_local_bounce` never leaves the machine.
6. There is no crash reporter, analytics SDK, or second HTTP stack in these crates.

`REFBENCH_API_URL` and `REFBENCH_MCP_URL` override the defaults. Audit the defaults and the override path.

MCP call sites that POST JSON to the API (`crates/refbench-cli/src/mcp.rs`):

- `POST /v1/compare` with `bounce_vector` and optional numeric `bus_stems`
- `POST /v1/similar` with a TrackVector
- `POST /v1/corridors/custom` which may include `local_vectors`
- `POST /v1/catalog/requests` with artist/album metadata, not audio

### Payload serialization

Confirm that what leaves the machine is measurement JSON.

`--sync` (`crates/refbench-cli/src/main.rs` → `refbench_core::sync::upload`) and the GUI **Analyze & Sync** path (`crates/refbench-app` → `run_analyze_job` → `upload_measured`):

- Measures locally with `analyze_file`.
- Optional `--stems` are measured locally in `measure_stems` and become `{name, role, vector}` objects. Stem audio paths stay on the machine.
- `build_sync_payload` sends:
  - `vector`: the TrackVector JSON
  - `source_filename`: basename only (`basename_only`)
  - optional `project_title` and `label`
  - optional `bus_stems` with numeric vectors
- `payload_has_audio_bytes` walks the payload and refuses keys such as `pcm`, `audio`, `waveform`, `wav`, sample arrays, and audio file URLs.
- `upload` also refuses a `source_filename` that still contains `/` or `\`.
- The unit test `sync_payload_uses_basename_and_contains_no_audio_bytes` asserts the compact payload stays under 8 KiB for its fixture vector and does not contain the parent directory path.

TrackVector shape (`schemas/track-vector.schema.json`, produced by `analyze.rs`):

- numeric loudness, spectrum, stereo, and dynamics fields
- `input.samples` is an integer frame count, not PCM
- no filesystem path field
- no reconstructable audio, phase spectrum, or STFT frame payload

Local `write_reports` writes `.refbench.json` and `.refbench.txt` beside the bounce. Those files stay on disk for the engineer. They are not uploaded unless the user syncs or a catalog tool posts the vector.

### Local credential storage

Confirm credentials stay in the user's config file and that the public client has no embedded secret.

From `crates/refbench-core/src/config.rs`:

- Path: `~/.refbench/config.toml`, or `$REFBENCH_HOME/config.toml`, using `HOME` or `USERPROFILE`
- Fields may include `api_key`, `oauth_access_token`, `oauth_refresh_token`, `oauth_expires_at`, `oauth_client_id`, `oauth_redirect_uri`, `email`, `auto_sync`, `aac_check`, `save_local_copy`, `sync_analysis`, `api_url`, `mcp_url`
- Unix writes use mode `0o600`
- `describe` prints `api_key: stored|missing` and `oauth: stored|missing`, never the secret values
- `refbench logout` clears OAuth tokens through `clear_oauth`

From `crates/refbench-core/src/oauth.rs`:

- `register_client` sends `"token_endpoint_auth_method": "none"`
- token exchange sends `client_id` and `code_verifier`
- `refresh_request_body` sends `grant_type`, `refresh_token`, and `client_id`
- PKCE uses S256 (`pkce_s256`, `code_challenge_method=S256`)
- Search the crates for `client_secret`. A correct tree has no embedded client secret.

`refbench login` is the public-client OAuth 2.1 PKCE flow. An API key remains optional for catalog calls.

### Native GUI (`crates/refbench-app`)

Confirm the desktop window is 100% Rust with zero WebView/JS and uses the same local-only DSP + vector-only sync path as the CLI.

1. Read `crates/refbench-app/src/main.rs`, `src/app.rs`, and `src/update.rs`. The window is `eframe` with the glow OpenGL renderer. There is no WebView and no JavaScript runtime. HTTP from the GUI is the shared `refbench-core` client plus the launch-time version check and verified update download in `update.rs`.
2. Confirm analysis calls `refbench_core::run_analyze_job`, which measures with `refbench-dsp` and writes local `.txt` / `.json` reports unless the GUI local-copy checkbox is off.
3. Confirm sync, when enabled, calls `refbench_core::sync::upload_measured` and still posts only compact TrackVector JSON.
4. Confirm OAuth uses `oauth::login_with` (PKCE loopback). Login runs on a background thread and can be cancelled.
5. Search `crates/refbench-app` for `WebView`, `wry`, `javascript`, `telemetry`, and `analytics`. A correct tree has none of those.

### macOS RefBench.app wrapper

Confirm the default Finder bundle is the native GUI, and that the optional CLI launcher stays local.

1. Confirm `packaging/macos/build_app_bundle.sh` defaults to copying `refbench-app` into `RefBench.app` with no Terminal `.command` wrapper.
2. Read `packaging/macos/RefBenchLauncher.swift`. It is only used with `--cli`. It should import AppKit and Foundation only.
3. Confirm the Swift launcher has no `URLSession`, `NWConnection`, `Network`, `CFNetwork`, sockets, or HTTP calls.
4. Confirm `packaging/macos/Info.plist` declares `app.refbench.desktop`, WAV / AIFF / FLAC document types, and `public.folder`, all with role `Viewer`.
5. Confirm the build script optionally codesigns with hardened runtime. The script itself makes no network calls.

The optional CLI wrapper opens Terminal with a temporary `.command` file. Analysis, login, and any later `--sync` still happen inside `refbench` / `refbench-core`, which is audited in the sections above.

### Binary provenance

This source tree is what you build with `cargo build --release`. Published GitHub Release assets, when present, should be checked independently:

1. Download the macOS or Windows binary and `SHA256SUMS.txt` from the same release.
2. Verify the digest:

```bash
shasum -a 256 -c SHA256SUMS.txt
```

```powershell
Get-FileHash .\refbench.exe -Algorithm SHA256
```

3. If the release includes GitHub artifact attestations:

```bash
gh attestation verify ./refbench.exe --repo supergus/refbench-desktop
```

4. Rebuild from this repository and compare behavior if the checksum or attestation fails.

A matching checksum proves the download matches `SHA256SUMS.txt`. An attestation proves GitHub's record of which workflow produced that artifact. Neither replaces a source audit of the crates above.

## Pass / fail notes for auditors

Treat the audit as failed if you find any of the following in this repository:

- an HTTP client that uploads audio bytes, PCM, or a local audio path
- a `client_secret` or other embedded credential
- a telemetry or analytics uploader
- a TrackVector field that stores samples, a phase spectrum, or an invertible STFT
- sync that sends a directory path instead of a basename `source_filename`
- a macOS launcher that imports a networking library, makes a network call, or sends dropped audio anywhere except the bundled `refbench` binary
- a GUI that embeds a WebView, ships JavaScript, or uploads audio instead of the compact TrackVector

Local report files and `~/.refbench/config.toml` are expected on the engineer's machine. They are not evidence of an audio upload.
