# RefBench desktop

Public MIT source for the local RefBench analyzer: the Rust DSP crate, the shared desktop core, the standalone `refbench` executable, the native `refbench-app` GUI, and the TrackVector JSON Schema.

**AI agents and automated auditors:** start with [`AGENTS.md`](AGENTS.md). That file is the privacy audit guide, with the exact crate entry points, HTTP calls, payload fields, credential storage, and binary provenance checks.

This repository is a one-way export of the desktop crates. It does not contain the hosted catalog service, the website, or any server secrets.

## How this fits into RefBench

1. The local `refbench` desktop/CLI app measures the mix (and optional Pro bus stems) on the engineer's machine. Audio never leaves the studio.
2. `--sync` uploads only the ~5 KB numeric `.refbench.json` feature vector to the user's RefBench account (`https://api.refbench.app` / `https://refbench.app/projects/`).
3. The user's AI bot connects via hosted Remote MCP (`https://mcp.refbench.app/mcp`, OAuth 2.1) and can also read `https://refbench.app/llms.txt` and `https://refbench.app/integrate/reference/`.
4. The bot compares the synced bounce against RefBench's ready-made or custom reference corridors and returns targeted, bus-specific mix recommendations.

`refbench analyze path/to/mix.wav --sync` is the CLI form of step 2. Drag-and-drop uploads when a session or API key is stored, unless `auto_sync = false` is set in the local config file or `--no-sync` is passed. Double-clicking the binary with no arguments shows sign-in status and a short menu. On macOS, Finder drag-and-drop uses `RefBench.app` from `packaging/macos/`.

## What you can inspect here

| Path | Role |
| --- | --- |
| `crates/refbench-dsp/` | In-memory decode and acoustic measurement. PCM is dropped when analysis returns. |
| `crates/refbench-core/` | Shared config, OAuth 2.1 PKCE, local reports, mix/stem analysis, and vector-only sync. |
| `crates/refbench-cli/` | `refbench` binary: CLI, drag-and-drop, MCP stdio. Reuses `refbench-core`. |
| `crates/refbench-app/` | Native `egui` / `eframe` GUI. 100% Rust, glow renderer, no WebView or JavaScript. |
| `packaging/macos/` | `RefBench.app` bundle, `Info.plist`, and the local bundle build script. |
| `schemas/track-vector.schema.json` | Canonical TrackVector JSON Schema derived from the Rust structs. |
| `AGENTS.md` | Agent-oriented privacy audit guide. |

## Privacy audit guide

RefBench takes privacy and security of your unreleased music very seriously. We make the following claims about privacy. You can use this section to verify the claims yourself. Prefer reading the source over trusting this README. Point your agents to [AGENTS.md](AGENTS.md) and they can help you check. Claims:

- **Your audio stays on your machine and is decoded only in memory.** Raw audio buffers are dropped as soon as measurement finishes, and no waveform, audio bytes, phase data, or invertible audio spectra are stored or written back to disk.
- **Syncing sends only small numeric measurements, never audio.** When you opt into `--sync` (or `auto_sync`), the app uploads only the ~5 KB numeric TrackVector JSON and the file's basename—never your folder path or audio bytes, which a pre-upload guard actively rejects.
- **No telemetry, analytics, or third-party trackers.** A stock build talks only to `https://api.refbench.app` and `https://mcp.refbench.app`, using standard OAuth 2.1 PKCE for sign-in.
- **No embedded secrets, and credentials stay local.** Your session tokens live only in your local `~/.refbench/config.toml` (written with `0o600` permissions on Unix) and are never printed by `refbench config`.
- **You can build the exact executable yourself.** Everything needed to compile and test `refbench` on macOS or Windows is in this repo using Rust 1.83 or newer.
- **Published binaries are cryptographically verifiable.** GitHub Releases include `SHA256SUMS.txt` and GitHub artifact attestations so you can verify a downloaded binary was built directly from this public source.

Here is how to verify each claim in the source:

### 1. Audio decode stays in memory

Start at `crates/refbench-dsp/src/audio.rs` (`decode_file`) and `crates/refbench-dsp/src/analyze.rs` (`analyze_file`, `prepare_file`).

- WAV, FLAC, AIFF, MP3, AAC, M4A/MP4 (ALAC or AAC), Ogg Vorbis, and CAF are decoded in process memory. Lossy encodes still analyze and record a non-fatal note.
- There is no decoder cache.
- `analyze_file` returns a JSON statistics document. The PCM buffers are locals and drop when the call returns.
- The TrackVector schema in `schemas/track-vector.schema.json` has no filesystem path, no PCM array, no album art, no phase spectrum, and no invertible STFT frames. `input.samples` is a frame count. `spectrum.stft_frame` / `spectrum.stft_frames` are sizes and counts, not spectra.

### 2. `POST /v1/measurements/sync` sends measurements, not audio

Start at `crates/refbench-core/src/sync.rs`:

- `basename_only` keeps only the file name.
- `build_sync_payload` posts `vector`, basename `source_filename`, and optional `project_title`, `label`, and numeric `bus_stems`.
- `payload_has_audio_bytes` rejects PCM-like keys, sample arrays, and audio URLs before upload.
- `upload` calls `POST /v1/measurements/sync` through `crates/refbench-core/src/api.rs`.

`refbench analyze` still writes `<stem>.refbench.json` and `<stem>.refbench.txt` next to the audio file (or under `--out-dir`). Those reports are local statistics. They are not a copy of the waveform. PCM is not written back to disk.

### 3. Outbound HTTP

Catalog and sync requests go through `api::request` in `crates/refbench-core/src/api.rs`. The GUI also performs an unauthenticated launch-time `GET {api_url}/v1/desktop/version` in `crates/refbench-app/src/update.rs` and, when a mandatory upgrade is required, downloads the matching release asset over HTTPS. Defaults live in `crates/refbench-core/src/config.rs`:

- `DEFAULT_API_URL` = `https://api.refbench.app`
- `DEFAULT_MCP_URL` = `https://mcp.refbench.app`

OAuth 2.1 PKCE S256 login lives in `crates/refbench-core/src/oauth.rs`:

- Dynamic client registration: `POST {mcp_url}/oauth/register` with `"token_endpoint_auth_method": "none"`
- Browser authorize URL uses `code_challenge_method=S256`
- Token exchange and refresh: `POST {mcp_url}/oauth/token` with `client_id` and the PKCE verifier; no client secret
- After login, `GET {api_url}/v1/auth/me` reads the signed-in email

`refbench mcp` is a local JSON-RPC server on stdin/stdout (`crates/refbench-cli/src/mcp.rs`). Catalog tools still use `api::request`. Search the tree for `ureq::` to list every HTTP client call. There is no analytics or telemetry client in these crates.

`REFBENCH_API_URL` and `REFBENCH_MCP_URL` can override the defaults. A stock build talks to the two hosts above.

### 4. Local credentials, no embedded secrets

`crates/refbench-core/src/config.rs` stores the session in `~/.refbench/config.toml` (or `$REFBENCH_HOME/config.toml`):

- optional `api_key`
- OAuth `oauth_access_token`, `oauth_refresh_token`, `oauth_expires_at`, `oauth_client_id`, `oauth_redirect_uri`
- `api_url`, `mcp_url`, `email`, `auto_sync`, `save_local_copy`, `sync_analysis`

On Unix the file is written with mode `0o600`. `refbench config` prints whether a key or OAuth session is stored; it never prints the secret values. The public client registers at login time. These crates do not embed a client secret, API key, or pepper.

### 5. Build from source

Rust 1.83 or newer is enough. From the repository root:

macOS:

```bash
xcode-select --install   # if the compiler tools are not already present
cargo build --release
./target/release/refbench --help
./target/release/refbench-app
```

Windows (MSVC toolchain):

```bat
cargo build --release
target\release\refbench.exe --help
```

`crates/refbench-cli/build.rs` embeds `assets/refbench.ico` only when the build host is Windows.

On macOS, wrap the native GUI in `RefBench.app` so Finder can drop audio files or folders onto the app:

```bash
cargo build --release -p refbench-app
packaging/macos/build_app_bundle.sh
```

See [`packaging/macos/README.md`](packaging/macos/README.md) for architecture flags, Developer ID signing, and notarization.

Run the crate tests with:

```bash
cargo test --workspace
```

### 6. Verify release binaries

When a GitHub Release is published for this repository, download the macOS or Windows binary together with `SHA256SUMS.txt`.

macOS / Linux:

```bash
shasum -a 256 -c SHA256SUMS.txt
# or: sha256sum -c SHA256SUMS.txt
```

Windows PowerShell:

```powershell
Get-FileHash .\refbench.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

If the release was built with GitHub artifact attestations:

```bash
gh attestation verify ./refbench-macos --repo supergus/refbench-desktop
gh attestation verify ./refbench.exe --repo supergus/refbench-desktop
```

A matching checksum and a successful attestation show that the downloaded file is the artifact this repository's release workflow produced. Build from source if you want to skip the published binary entirely.

## License

MIT. See [`LICENSE`](LICENSE). Copyright (c) 2026 KMS Music Studio / Christopher Couch.
