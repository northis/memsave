# AGENTS.md — memsave

Self-hosted image archive with AI tags. Rust (axum + rusqlite) server, vanilla JS PWA and a
Kotlin Android app. Data is a SQLite file plus image folders; backup is a CLI command.

## Layout

| Path | What is there |
|---|---|
| `crates/core/` | Library: config, db, text, storage, media, prompt, ai, linkpreview, jobs, search, backup, buildinfo |
| `crates/server/` | `memsave-server` binary: axum router, middleware, static/PWA serving, `--healthcheck` |
| `crates/cli/` | `memsave` binary: init, serve, backup, reindex, retry-failed, stats, version |
| `static/` | `index.html`, `app.js`, `style.css`, `share.html`, `sw.js`, manifest, icons |
| `android/` | Kotlin app (Views, platform APIs only), self-updating from GitHub Releases |
| `deploy/docker/` | `Dockerfile` (multi-stage → debian-slim) and `docker-compose.yml` |
| `deploy/install.sh` | Linux binary installer (glibc x86_64/aarch64) |
| `deploy/host.sh` | Linux host script: init/start/stop/status/update/uninstall around `docker compose` |
| `deploy/install.ps1` | Windows host script: the same commands around `docker compose` |
| `deploy/sitehub/` | Traefik fragment for sitehub |
| `data/` | runtime data — never commit |

## Commands

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run -p memsave-cli -- init
cargo run -p memsave-cli -- serve            # http://127.0.0.1:8780
cargo run -p memsave-cli -- backup [--full]
cargo run -p memsave-cli -- reindex [--full]
cargo run -p memsave-cli -- retry-failed
cargo run -p memsave-cli -- stats
node --check static/app.js
node --check static/sw.js
docker compose -f deploy/docker/docker-compose.yml up -d
```

`MEMSAVE_JOBS=0` disables background workers (used by tests). `MEMSAVE_DATA_DIR` points the
whole service at a temporary repository in tests.

## Architecture rules

- **Ingest is fast.** `POST /api/images` writes bytes and a DB row; `prepare` and `recognize`
  run in background workers. Do not move vision calls into the HTTP handler.
- **The job table is durable.** New job kinds use `db::enqueue_job`, `claim_job`,
  `finish_job`/`fail_job`; workers are started in `jobs::start_workers`. A job that updates the
  image status and then fails must commit that status before returning (see `prepare_job`).
- **AI output is untrusted.** Keep the tolerant JSON parser, category coercion, tag
  normalization and caps in `crates/core/src/prompt.rs`.
- **Search is hybrid.** FTS5 (exact tokens) plus LIKE fallback for partial words, vector search
  with a score threshold, RRF fusion. `semantic_available()` must not download the model while
  merely browsing; only an actual query/embedding may load it.
- **Link preview is an SSRF boundary.** Every page/image/redirect URL goes through
  `linkpreview::assert_public_url`; no private/loopback/link-local addresses, only http/https on
  ports 80/443, size/time/redirect caps. No image means no DB row.
- **No admin listener.** Do not add `/admin` or a second port. Backup is `memsave backup`
  (inside Docker: `docker compose exec memsave ...`). The site is protected only by Cloudflare
  Access in front of sitehub.
- **CSRF header.** Every mutating route requires `X-Memsave-Request: 1` (middleware in
  `crates/server/src/web_app.rs`). Never add a mutating route outside the guarded router.
- **UI has no build step.** Keep vanilla JS/CSS. All UI strings are Russian; code/comments are
  English. Run `node --check` after editing JS.
- **URL state.** Search, sort, tag and lightbox live in `?q=`, `?sort=`, `?tag=`, `?image=`.
- **PWA.** `/manifest.webmanifest` and `/sw.js` are explicit root routes with no-cache headers.
  `sw.js` handles only `POST /share`; it never caches API or images. The public paths are
  exactly `/manifest.webmanifest`, `/static/favicon.svg`, `/static/icons/*`, both in Traefik and
  Cloudflare Access Bypass.
- **Data compatibility.** The SQLite schema is byte-compatible with the Python service:
  `user_version = 1`, same tables, FTS5 tokenizer and raw float32 embedding BLOBs. A future
  schema change must bump `SCHEMA_VERSION` and migrate.
- **Data safety.** Never commit `.env` or `data/`. Never read `data/memsave.db` from the host
  while the container is running if the host can avoid it; use `docker compose exec` for
  backups and reindexing.
- **Secrets.** The host scripts ask for the vision key with no echo. On Windows it is stored
  as `dpapi:...` in `.env`; on Linux it goes to `secret-tool` (libsecret) or stays plain in
  `.env` with mode `0600`. The host decrypts it into `secrets/memsave_vision_api_key`, which
  Docker mounts as a secret; the server reads `/run/secrets/memsave_vision_api_key`
  (`MEMSAVE_SECRETS_DIR` in tests) before the environment. Never put the plaintext key in
  compose or in `docker inspect`.

## Versioning

`Cargo.toml` `[workspace.package].version` is the only source of the application version. CI
bumps it on release and tags `vX.Y.Z`. Do not edit versions or tags by hand.

## Icons

`tools/icon.svg` is the source: a transparent, glowing download arrow with a purple-to-yellow
gradient. `tools/make_icons.py` renders the PWA PNGs with Chrome; never edit the PNGs by hand.

## Tests

Offline only: `tempfile` rewrites the data dir, `create_app`-equivalent is the router built via
`web_app::state` + `web_app::app_router`, fake vision hook and local HTML fixtures. Add tests for
every new route, job kind, parser branch and backup path.

## Releases

Do not edit versions or tags: CI releases on push to the default branch. When work is finished,
write `RELEASE_NOTES.md` (3-6 user-facing bullets), commit and push without asking; the release
uses the file as its body and deletes it.
