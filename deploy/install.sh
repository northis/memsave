#!/bin/sh
# Install the memsave server binary from the latest GitHub release.
set -eu

main() {
    repo="${MEMSAVE_REPO:-northis/memsave}"
    arch="$(uname -m)"
    case "$arch" in
        x86_64) target="x86_64-unknown-linux-musl" ;;
        aarch64|arm64) target="aarch64-unknown-linux-musl" ;;
        *) echo "unsupported architecture: $arch" >&2; exit 1 ;;
    esac

    url="${MEMSAVE_DOWNLOAD_URL:-https://github.com/$repo/releases/latest/download}"
    asset="memsave-server-$target"
    dest="${MEMSAVE_BIN_DIR:-$HOME/.local/bin}"
    mkdir -p "$dest"

    echo "downloading $asset"
    tmp="$(mktemp)"
    trap 'rm -f "$tmp"' EXIT
    if ! curl -fsSL "$url/$asset" -o "$tmp"; then
        echo "download failed: $url/$asset" >&2
        exit 1
    fi
    mv "$tmp" "$dest/memsave-server"
    chmod +x "$dest/memsave-server"
    ln -sf "$dest/memsave-server" "$dest/memsave"

    echo "installed to $dest/memsave-server"
    echo "run: memsave-server --port 8780"
    echo "or with Docker: docker compose -f deploy/docker/docker-compose.yml up -d"
}

main "$@"
