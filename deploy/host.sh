#!/bin/sh
# memsave host script for Linux: run the Docker container, update it, remove it.
#
#   memsave install          # download the server binary to ~/.local/bin
#   memsave init             # write docker-compose.yml and .env
#   memsave start
#   memsave status
#   memsave update
#   memsave uninstall

# Everything is in a function that the last line calls: a script that was
# downloaded only in part does nothing.
main() {
    set -eu
    command="${1:-help}"
    [ $# -gt 0 ] && shift

    CASE_DIR=${MEMSAVE_HOME:-${XDG_CONFIG_HOME:-$HOME/.config}/memsave}
    COMPOSE_FILE=$CASE_DIR/docker-compose.yml
    ENV_FILE=$CASE_DIR/.env
    SECRET_DIR=$CASE_DIR/secrets
    SECRET_FILE=$SECRET_DIR/memsave_vision_api_key
    IMAGE=${MEMSAVE_IMAGE:-ghcr.io/northis/memsave}

    case "$command" in
        install) do_install "$@" ;;
        init) do_init "$@" ;;
        start) do_start ;;
        stop) do_stop ;;
        restart) do_restart ;;
        status) do_status ;;
        update) do_update "$@" ;;
        uninstall) do_uninstall "$@" ;;
        help|-h|--help) usage ;;
        *) echo "unknown command: $command" >&2; usage; exit 1 ;;
    esac
}

usage() {
    cat <<'EOF'
memsave host script for Linux

Usage: memsave <command> [options]

Commands:
  install          Download the server binary into ~/.local/bin
  init             Write docker-compose.yml and .env into ~/.config/memsave
  start            Pull the image and start the container
  stop             Stop and remove the container
  restart          Recreate the container
  status           Show the container state and the health check
  update           Pull a newer image and restart; roll back on failure
  uninstall        Remove the container and its configuration
  help             Show this text

Options:
  --port <n>       Host port (default 8780)
  --data-dir <p>   Host directory mounted as /data
  --tag <t>        Image tag (default latest)
  --vision-key <k> Vision API key (else asked with no echo)
  --remove-data    Also delete the data directory on uninstall
  --yes            Do not ask questions
EOF
}

fail() { echo "error: $1" >&2; exit 1; }
info() { printf '%s\n' "$1"; }
ok() { printf '%s\n' "$1"; }

require_docker() {
    command -v docker >/dev/null || fail "Docker is not installed: https://docs.docker.com/engine/install/"
    docker info >/dev/null 2>&1 || fail "Docker is installed but not running"
}

compose() {
    docker compose -f "$COMPOSE_FILE" --project-directory "$CASE_DIR" "$@"
}

# Value of a key in the .env file (empty when missing).
env_get() {
    key=$1
    [ -f "$ENV_FILE" ] || return 0
    sed -n "s/^$key=//p" "$ENV_FILE" | head -n1
}

# Ask one setting; Enter keeps the current value.
read_setting() {
    prompt=$1
    current=$2
    if [ -n "$current" ]; then
        printf '%s [%s]: ' "$prompt" "$current" >&2
    else
        printf '%s: ' "$prompt" >&2
    fi
    read -r answer || answer=""
    answer=$(printf '%s' "$answer" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')
    if [ -z "$answer" ]; then
        printf '%s' "$current"
    else
        printf '%s' "$answer"
    fi
}

# Read a secret from the terminal without echoing it.
read_secret() {
    prompt=$1
    hint=${2:-}
    printf '%s%s: ' "$prompt" "$hint" >&2
    if [ ! -t 0 ]; then
        read -r value || value=""
        printf '%s' "$value"
        return 0
    fi
    stty -echo 2>/dev/null || {
        # No tty to hide the input with; fall back to a plain read.
        read -r value || value=""
        printf '%s' "$value"
        return 0
    }
    read -r value || value=""
    stty echo 2>/dev/null || true
    printf '\n' >&2
    printf '%s' "$value"
}

# The keyring entry is a libsecret item; the label is the env value.
SECRET_LABEL="memsave_vision_api_key"
SECRET_KEYRING_LABEL="memsave:vision_api_key"

keyring_available() {
    command -v secret-tool >/dev/null
}

# Store a secret: libsecret when present, else a 0600 file.
store_secret() {
    value=$1
    if keyring_available; then
        printf '%s' "$value" | secret-tool store --label "$SECRET_KEYRING_LABEL" \
            service memsave key vision_api_key 2>/dev/null && return 0
    fi
    # No keyring: the value is already in .env as plaintext with mode 0600.
    return 0
}

reveal_secret() {
    if keyring_available; then
        secret-tool lookup service memsave key vision_api_key 2>/dev/null && return 0
    fi
    return 1
}

write_env() {
    port=$1
    data_dir=$2
    key_marker=$3
    model=${4:-deepseek/deepseek-v4.1-flash}
    base_url=${5:-https://openrouter.ai/api/v1}
    bind_addr=${6:-10.77.77.21}
    tag=${7:-latest}
    mkdir -p "$CASE_DIR"
    umask 077
    cat > "$ENV_FILE" <<EOF
# memsave settings. Paths on the host are below; inside the container /data.
MEMSAVE_DATA_DIR=/data
HOST=0.0.0.0
PORT=8780
MEMSAVE_PORT=$port
MEMSAVE_HOST_DATA_DIR=$data_dir
MEMSAVE_VISION_API_KEY=$key_marker
MEMSAVE_VISION_MODEL=$model
MEMSAVE_VISION_BASE_URL=$base_url
MEMSAVE_BIND_ADDR=$bind_addr
MEMSAVE_TAG=$tag
EOF
    chmod 600 "$ENV_FILE"
}

write_compose() {
    data_dir=$(env_get MEMSAVE_HOST_DATA_DIR)
    [ -n "$data_dir" ] || data_dir=$CASE_DIR/data
    has_secret=0
    [ -f "$SECRET_FILE" ] && has_secret=1
    mkdir -p "$CASE_DIR"
    {
        cat <<EOF
# Generated by memsave: edits here are overwritten on update.
services:
  memsave:
    image: $IMAGE:\${MEMSAVE_TAG:-latest}
    container_name: memsave
    restart: unless-stopped
    ports:
      - "127.0.0.1:\${MEMSAVE_PORT:-8780}:8780"
      - "\${MEMSAVE_BIND_ADDR:-10.77.77.21}:\${MEMSAVE_PORT:-8780}:8780"
    env_file:
      - ".env"
    environment:
      # env_file has the value; empty here so docker inspect shows nothing.
      MEMSAVE_VISION_API_KEY: ""
EOF
        if [ "$has_secret" = "1" ]; then
            printf '    secrets:\n      - memsave_vision_api_key\n'
        fi
        cat <<EOF
    volumes:
      - "$data_dir:/data"
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
EOF
        if [ "$has_secret" = "1" ]; then
            cat <<EOF
secrets:
  memsave_vision_api_key:
    file: "$SECRET_FILE"
EOF
        fi
    } > "$COMPOSE_FILE"
}

# Turn the stored key (keyring or plain) into the Docker secret file.
prepare_secret() {
    mkdir -p "$SECRET_DIR"
    stored=$(env_get MEMSAVE_VISION_API_KEY)
    plain=""
    if [ -n "$stored" ] && [ "${stored#dpapi:}" != "$stored" ]; then
        # A value from the Windows host cannot be decrypted here.
        plain=""
    elif [ -n "$stored" ] && [ "${stored#keyring:}" != "$stored" ]; then
        plain=$(reveal_secret || true)
    elif [ -n "$stored" ]; then
        plain=$stored
    fi
    if [ -n "$plain" ]; then
        umask 077
        printf '%s' "$plain" > "$SECRET_FILE"
        chmod 600 "$SECRET_FILE"
    else
        rm -f "$SECRET_FILE"
    fi
}

do_install() {
    repo=${MEMSAVE_REPO:-northis/memsave}
    url=${MEMSAVE_DOWNLOAD_URL:-https://github.com/$repo/releases/latest/download}
    arch=$(uname -m)
    case "$arch" in
        x86_64 | amd64) target=x86_64-unknown-linux-gnu ;;
        aarch64 | arm64) target=aarch64-unknown-linux-gnu ;;
        *) fail "no build for $arch: only x86_64 and aarch64 are supported" ;;
    esac
    command -v curl >/dev/null || fail "curl was not found"
    dest=${MEMSAVE_BIN_DIR:-$HOME/.local/bin}
    mkdir -p "$dest"
    tmp=$(mktemp "$dest/.memsave.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    info "Downloading memsave for $arch..."
    curl -fL --progress-bar -o "$tmp" "$url/memsave-server-$target" || fail "the download failed"
    chmod 755 "$tmp"
    "$tmp" --version >/dev/null || fail "the downloaded program does not start"
    mv -f "$tmp" "$dest/memsave-server"
    ln -sf "$dest/memsave-server" "$dest/memsave"
    ok "Installed to $dest/memsave-server"
    command -v docker >/dev/null || info "Docker was not found: https://docs.docker.com/engine/install/"
    info "Next: memsave init"
}

do_init() {
    port=8780
    data_dir=""
    tag=latest
    vision_key=""
    model=""
    base_url=""
    bind_addr=""
    yes=0
    while [ $# -gt 0 ]; do
        case "$1" in
            --port) port=$2; shift 2 ;;
            --data-dir) data_dir=$2; shift 2 ;;
            --tag) tag=$2; shift 2 ;;
            --vision-key) vision_key=$2; shift 2 ;;
            --model) model=$2; shift 2 ;;
            --base-url) base_url=$2; shift 2 ;;
            --bind-addr) bind_addr=$2; shift 2 ;;
            --yes) yes=1; shift ;;
            *) fail "unknown option: $1" ;;
        esac
    done

    require_docker
    if [ -f "$ENV_FILE" ] && [ "$yes" != "1" ]; then
        printf 'memsave is already configured. Rewrite the settings? [y/N] '
        read -r answer || answer=""
        case "$answer" in
            y | Y | yes) ;;
            *) info "Keeping the current settings."; return 0 ;;
        esac
    fi

    [ -n "$data_dir" ] || data_dir=$(env_get MEMSAVE_HOST_DATA_DIR)
    [ -n "$data_dir" ] || data_dir=$CASE_DIR/data
    [ -n "$model" ] || model=$(env_get MEMSAVE_VISION_MODEL)
    [ -n "$model" ] || model=deepseek/deepseek-v4.1-flash
    [ -n "$base_url" ] || base_url=$(env_get MEMSAVE_VISION_BASE_URL)
    [ -n "$base_url" ] || base_url=https://openrouter.ai/api/v1
    [ -n "$bind_addr" ] || bind_addr=$(env_get MEMSAVE_BIND_ADDR)
    [ -n "$bind_addr" ] || bind_addr=10.77.77.21
    [ -n "$tag" ] || tag=$(env_get MEMSAVE_TAG)
    [ -n "$tag" ] || tag=latest
    current_port=$(env_get MEMSAVE_PORT)
    [ -n "$current_port" ] || current_port=$port

    current=$(env_get MEMSAVE_VISION_API_KEY)
    has_key=0
    [ -n "$current" ] && has_key=1

    if [ "$yes" != "1" ]; then
        info "Press Enter to keep the value shown in brackets."
        port=$(read_setting "Host port" "$current_port")
        case "$port" in
            '' | *[!0-9]*) fail "port must be a number" ;;
        esac
        data_dir=$(read_setting "Data directory on this computer" "$data_dir")
        model=$(read_setting "Vision model" "$model")
        base_url=$(read_setting "Vision API base URL" "$base_url")
        bind_addr=$(read_setting "VPN address for sitehub (10.77.77.21)" "$bind_addr")
        tag=$(read_setting "Image tag" "$tag")
        if [ -z "$vision_key" ]; then
            if [ "$has_key" = "1" ]; then
                vision_key=$(read_secret "Vision API key (not shown)" " [set, Enter keeps]")
            else
                vision_key=$(read_secret "Vision API key (not shown)" "")
            fi
        fi
    fi

    key_marker=""
    if [ -n "$vision_key" ]; then
        if keyring_available && store_secret "$vision_key"; then
            key_marker="keyring:$SECRET_KEYRING_LABEL"
        else
            # No keyring: the value stays plain in .env, readable only by this user
            # (mode 0600). Say so out loud instead of pretending it is encrypted.
            key_marker=$vision_key
            info "warning: secret-tool (libsecret) is not available; the key is stored in .env"
            info "         with mode 0600 instead of the keyring. Install libsecret-tools to change that."
        fi
    elif [ "$has_key" = "1" ]; then
        key_marker=$current
    fi

    mkdir -p "$data_dir"
    write_env "$port" "$data_dir" "$key_marker" "$model" "$base_url" "$bind_addr" "$tag"
    prepare_secret
    write_compose

    install_command

    ok "Installed in $CASE_DIR"
    ok "Data directory: $data_dir"
    info "Next: memsave start"
}

# Put this script into ~/.local/bin/memsave and make sure that folder is in PATH.
install_command() {
    bin_dir=${MEMSAVE_BIN_DIR:-$HOME/.local/bin}
    mkdir -p "$bin_dir"
    target=$bin_dir/memsave
    if [ "$0" != "$target" ]; then
        cp "$0" "$target" 2>/dev/null || true
        chmod 755 "$target" 2>/dev/null || true
    fi
    case ":$PATH:" in
        *":$bin_dir:"*) return 0 ;;
    esac
    # Add the folder to the user's shell profile once, without duplicating it.
    for profile in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
        [ -e "$profile" ] || continue
        if grep -q "memsave-bin:$bin_dir" "$profile" 2>/dev/null; then
            continue
        fi
        printf '\n# memsave host command\nexport PATH="%s:$PATH" # memsave-bin:%s\n' "$bin_dir" "$bin_dir" >> "$profile"
    done
    info "Added $bin_dir to PATH; open a new shell or run: export PATH=\"$bin_dir:\$PATH\""
}

# Remove the memsave command and the PATH line install_command added.
remove_command() {
    bin_dir=${MEMSAVE_BIN_DIR:-$HOME/.local/bin}
    rm -f "$bin_dir/memsave"
    for profile in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
        [ -e "$profile" ] || continue
        # Drop the two lines install_command added: the comment and the export.
        if grep -q "memsave-bin:$bin_dir" "$profile" 2>/dev/null; then
            grep -v "memsave-bin:$bin_dir" "$profile" \
                | grep -v "^# memsave host command\$" > "$profile.memsave-tmp" \
                && mv "$profile.memsave-tmp" "$profile" || rm -f "$profile.memsave-tmp"
        fi
    done
}

do_start() {
    require_docker
    [ -f "$COMPOSE_FILE" ] || fail "not configured yet; run: memsave init"
    prepare_secret
    write_compose
    tag=$(env_get MEMSAVE_TAG); [ -n "$tag" ] || tag=latest
    docker pull "$IMAGE:$tag"
    compose up -d
    compose ps
    ok "memsave started"
}

do_stop() {
    require_docker
    compose down
    ok "memsave stopped"
}

do_restart() {
    require_docker
    compose up -d --force-recreate
    ok "memsave restarted"
}

do_status() {
    require_docker
    if [ ! -f "$COMPOSE_FILE" ]; then
        info "memsave is not configured in $CASE_DIR"
        return 0
    fi
    compose ps
    port=$(env_get MEMSAVE_PORT); [ -n "$port" ] || port=8780
    if curl -fsS "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
        ok "health: ok"
    else
        info "health check failed at http://127.0.0.1:$port/health"
    fi
}

do_update() {
    tag=latest
    while [ $# -gt 0 ]; do
        case "$1" in
            --tag) tag=$2; shift 2 ;;
            *) shift ;;
        esac
    done
    require_docker
    [ -f "$COMPOSE_FILE" ] || fail "not configured yet; run: memsave init"
    previous=$(env_get MEMSAVE_TAG)
    sed -i "s/^MEMSAVE_TAG=.*/MEMSAVE_TAG=$tag/" "$ENV_FILE"
    prepare_secret
    write_compose
    docker pull "$IMAGE:$tag"
    compose up -d
    compose ps
    port=$(env_get MEMSAVE_PORT); [ -n "$port" ] || port=8780
    i=0
    healthy=0
    while [ "$i" -lt 15 ]; do
        i=$((i + 1))
        sleep 2
        if curl -fsS "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
            healthy=1
            break
        fi
    done
    if [ "$healthy" != "1" ]; then
        info "updated container did not become healthy; rolling back to $previous"
        if [ -n "$previous" ]; then
            sed -i "s/^MEMSAVE_TAG=.*/MEMSAVE_TAG=$previous/" "$ENV_FILE"
            compose up -d
        fi
        fail "update failed"
    fi
    ok "memsave updated to $tag"
}

do_uninstall() {
    remove_data=0
    yes=0
    while [ $# -gt 0 ]; do
        case "$1" in
            --remove-data) remove_data=1; shift ;;
            --yes) yes=1; shift ;;
            *) shift ;;
        esac
    done
    require_docker
    if [ "$yes" != "1" ]; then
        printf 'Remove the memsave container and its configuration? [y/N] '
        read -r answer || answer=""
        case "$answer" in
            y | Y | yes) ;;
            *) info "Cancelled."; return 0 ;;
        esac
    fi
    data_dir=$(env_get MEMSAVE_HOST_DATA_DIR)
    if [ -f "$COMPOSE_FILE" ]; then
        compose down
    else
        docker rm -f memsave >/dev/null 2>&1 || true
    fi
    [ -f "$COMPOSE_FILE" ] && rm -f "$COMPOSE_FILE"
    [ -f "$ENV_FILE" ] && rm -f "$ENV_FILE"
    rm -rf "$SECRET_DIR"
    remove_command
    ok "memsave removed from $CASE_DIR"
    if [ "$remove_data" = "1" ]; then
        if [ -n "$data_dir" ] && [ -d "$data_dir" ]; then
            rm -rf "$data_dir"
            ok "data removed from $data_dir"
        fi
    elif [ -n "$data_dir" ]; then
        info "Data kept at $data_dir (use --remove-data to delete it)"
    fi
}

main "$@"
