<p align="center">
  <img src="static/favicon.svg" width="96" alt="memsave" />
</p>

<h1 align="center">memsave</h1>

<p align="center">
  Self-hosted image archive with AI tags: save from anywhere, search in words.
</p>

<p align="center">
  <b>English</b> | <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  <a href="https://github.com/northis/memsave/releases/latest"><img src="https://img.shields.io/github/v/release/northis/memsave?label=release&color=7c3aed" alt="Latest release" /></a>
  <a href="https://github.com/northis/memsave/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/northis/memsave/ci.yml?branch=master&label=CI" alt="CI status" /></a>
  <a href="https://github.com/northis/memsave/releases/latest/download/memsave-android.apk"><img src="https://img.shields.io/badge/android-apk-facc15?labelColor=2e1065" alt="Download the Android app" /></a>
  <a href="https://ghcr.io/northis/memsave"><img src="https://img.shields.io/badge/ghcr.io-memsave-2496ed?labelColor=2e1065" alt="Docker image" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/northis/memsave?color=7c3aed" alt="License: MIT" /></a>
</p>

memsave keeps the images you paste, drop, share or save from a link. The server is
one Rust binary (or one Docker container) next to a SQLite file and two folders.
There is no account and no admin page: the site is protected by Cloudflare Access
in front of sitehub.

## Features

- Save with `Ctrl+V`, drag-and-drop, the file picker, the installable **PWA**
  Share Target, the Chrome extension, the **Android** app or a link.
- AI tags in the background: category, 3–6 Russian tags, a short description and
  the text on the image.
- Search: FTS5/BM25 plus local multilingual embeddings, fused with RRF. Tags,
  sort and the opened image live in the URL.
- Deduplicates by SHA-256; HEIC/HEIF and legacy formats get a browser-friendly
  JPEG copy.
- Incremental ZIP backups from the CLI; no admin listener.

## Quick start

You need Rust 1.82+ (or Docker). The result is a site at `http://127.0.0.1:8780`.

```bash
cargo build --workspace --release
cp .env.example .env          # set MEMSAVE_VISION_API_KEY
./target/release/memsave init
./target/release/memsave serve
```

Without a key the archive still works: images are saved and stay untagged until
you press "Retry AI" in the lightbox.

### Linux

```bash
curl -fsSL https://github.com/northis/memsave/releases/latest/download/install.sh | sh
curl -fsSL https://github.com/northis/memsave/releases/latest/download/host.sh -o host.sh
sh host.sh init
memsave start
```

`install.sh` puts `memsave-server` into `~/.local/bin`; `host.sh` runs the Docker
container (`init`, `start`, `stop`, `restart`, `status`, `update`, `uninstall`)
and installs itself as `~/.local/bin/memsave`, adding that folder to PATH. The
binary links against glibc 2.38+ because ONNX Runtime has no musl build.

### Secrets

`init` asks for each setting (port, data folder, model, base URL, VPN address,
tag) with its current value, and asks for the vision key without echoing it. On
Windows the key is stored encrypted (DPAPI) as `dpapi:...` in `.env`; on Linux it
goes to the keyring (`secret-tool`) or, without libsecret, stays in `.env` with
mode `0600`. The host decrypts it into a private secret file that Docker mounts as
a secret, so neither `docker inspect` nor the compose file ever holds the
plaintext key.

### Windows

You need Windows 10/11 and Docker Desktop. The script keeps its files in
`%LOCALAPPDATA%\memsave` and drives the container with `docker compose`:

```powershell
iwr -useb https://github.com/northis/memsave/releases/latest/download/install.ps1 -OutFile install.ps1
.\install.ps1 init
memsave start
```

`init` asks for each setting (port, data folder, model, base URL, VPN address, tag)
with its current value and for the vision key without echoing it, writes
`docker-compose.yml` and `.env`, and installs the `memsave` command into
`%LOCALAPPDATA%\memsave\bin`, adding it to the user PATH. Commands: `init`,
`start`, `stop`, `restart`, `status`, `update`, `uninstall`. `update` pulls a newer
image and rolls back when the health check fails; `uninstall` keeps the data
directory unless you pass `-RemoveData` and removes the command from PATH.

### Android

Download [`memsave-android.apk`](https://github.com/northis/memsave/releases/latest/download/memsave-android.apk)
and set the server address once. The app shows the gallery, searches, uploads
picked images and saves shared links; it updates itself from GitHub Releases.
The APK is under 1 MB.

## Configuration

| Variable | Default | Purpose |
|---|---|---|
| `MEMSAVE_DATA_DIR` | `./data` | database, images, thumbs, models, backups |
| `MEMSAVE_VISION_API_KEY` | empty | vision provider key |
| `MEMSAVE_VISION_MODEL` | `deepseek/deepseek-v4.1-flash` | model |
| `MEMSAVE_VISION_BASE_URL` | `https://openrouter.ai/api/v1` | OpenAI-compatible endpoint |
| `MEMSAVE_VISION_TIMEOUT` | `60` | vision request timeout, seconds |
| `MEMSAVE_VISION_RETRIES` | `5` | max attempts |
| `MEMSAVE_MAX_UPLOAD_MB` | `20` | max raw upload |
| `MEMSAVE_LINK_MAX_IMAGE_MB` | `20` | max image from a link |
| `MEMSAVE_X_FALLBACK` | `1` | X fallback through `api.fxtwitter.com` |
| `MEMSAVE_JOBS` | `1` | `0` disables the background workers (tests) |
| `MEMSAVE_EMBEDDING_MODEL` | `sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2` | embedding model |
| `MEMSAVE_SEMANTIC_MIN_SCORE` | `0.18` | minimum cosine for vector hits |
| `HOST`, `PORT` | `0.0.0.0`, `8780` | listen address |

The first embedding run downloads the model (~240 MB) into `data/models`; after
that search is local.

## How it works

`POST /api/images` writes the bytes, computes SHA-256 and returns at once. The
durable `jobs` table in SQLite drives four workers: `prepare` (thumbnail,
HEIC→JPEG), `recognize` (vision API), `embed` (vector for search) and
`fetch_link`. Vision requests never stack, retries back off, and unfinished jobs
return to the queue after a restart. A link without a preview image creates no
record.

## Links

The `fetch_link` worker reads OpenGraph, Twitter Card, `link rel=image_src` and
JSON-LD; for X/Twitter it first tries the public embed payload (which exposes the
original photo and the selected `/photo/N`), then `api.fxtwitter.com`, then
`og:image` and oEmbed. Every URL — the page, each redirect and every candidate
image — goes through the SSRF boundary: http/https only, ports 80/443, no
private, loopback or link-local addresses.

## Backups

```bash
memsave backup [--full]
```

The ZIP holds `memsave.db` (online SQLite snapshot) plus changed `images/` and
`thumbs/`; state lives in `backups/backup_state.json` and an unchanged archive is
skipped. In Docker run it inside the container:

```bash
docker compose -f deploy/docker/docker-compose.yml exec memsave /app/memsave backup
```

## Docker

```bash
cp .env.example .env
docker compose -f deploy/docker/docker-compose.yml up -d
```

The service publishes `127.0.0.1:8780` and `${MEMSAVE_BIND_ADDR}:8780` (default
`10.77.77.21` for sitehub over SoftEther VPN). The image is multi-arch (amd64,
arm64) on `ghcr.io/northis/memsave`.

## sitehub and Cloudflare Access

Add `deploy/sitehub/memsave.yml` to `traefik/dynamic/vpn-sites.yml`, then add a
Cloudflare Access Bypass for `/manifest.webmanifest`, `/static/favicon.svg` and
`/static/icons/*`, and set `CF_ACCESS_VERIFY_GLOBAL=false` in sitehub. The
fragment has two routers: the guarded one and `memsave-pwa` without JWT
verification, because the WebAPK installer fetches the manifest and icons without
a session.

## Limits

- The vision model gets a downscaled JPEG (max 1536 px); there is no local OCR.
- JPEG, PNG, WebP, GIF, HEIC/HEIF, AVIF, BMP and TIFF are accepted; SVG is
  rejected.
- There are no likes or ratings: delete and retry-AI only.
- The service has no auth of its own; access comes from Cloudflare Access.

## Tests

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

The suite is offline: a temporary data dir, `MEMSAVE_JOBS=0`, a fake vision hook
and local HTML fixtures. No API keys and no Docker are needed.
