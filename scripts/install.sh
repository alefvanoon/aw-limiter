#!/bin/sh
set -eu

usage() {
    cat <<'EOF'
Usage: scripts/install.sh [BRAVE_EXTENSION_ID [CHANNEL]]

Installs aw-limiter to ~/.local/bin and installs its user systemd
unit. If BRAVE_EXTENSION_ID is supplied, registers the native messaging host.
CHANNEL is stable, beta, nightly, dev, or origin (default: stable).

The systemd unit is installed but not enabled or started. Import compositor
environment variables into the user service manager before enabling it.
EOF
}

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    usage
    exit 0
fi

if [ "$#" -gt 2 ]; then
    usage >&2
    exit 2
fi

extension_id=${1:-}
channel=${2:-stable}
if [ "$#" -eq 2 ] && [ -z "$extension_id" ]; then
    usage >&2
    exit 2
fi
if [ -n "$extension_id" ]; then
    case "$extension_id" in
        *[!a-p]*)
            printf 'Brave extension ID must be exactly 32 letters from a through p.\n' >&2
            exit 2
            ;;
    esac
    if [ "${#extension_id}" -ne 32 ]; then
        printf 'Brave extension ID must be exactly 32 letters from a through p.\n' >&2
        exit 2
    fi
    case "$channel" in
        stable|beta|nightly|dev|origin) ;;
        *)
            printf 'unsupported Brave channel: %s\n' "$channel" >&2
            exit 2
            ;;
    esac
fi

: "${HOME:?HOME must be set to install aw-limiter}"
case "$HOME" in
    /*) home_dir=$HOME ;;
    *)
        printf 'HOME must be an absolute path to install aw-limiter.\n' >&2
        exit 1
        ;;
esac
config_home=${XDG_CONFIG_HOME:-"$home_dir/.config"}
case "$config_home" in
    /*) ;;
    *) config_home="$home_dir/.config" ;;
esac

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
if [ -f "$script_dir/BUILD_INFO.txt" ]; then
    repo_root=$script_dir
    binaries=$repo_root/bin
    grep -Fxq "target=$(uname -m)-unknown-linux-gnu" "$repo_root/BUILD_INFO.txt" || {
        printf 'Download the Linux archive matching %s.\n' "$(uname -m)" >&2
        exit 1
    }
    "$binaries/aw-limiter" --version
else
    repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd -P)
    target_dir=${CARGO_TARGET_DIR:-"$repo_root/target"}
    case "$target_dir" in
        /*) ;;
        *) target_dir="$repo_root/$target_dir" ;;
    esac
    cargo_bin=${CARGO:-cargo}

    if ! command -v "$cargo_bin" >/dev/null 2>&1; then
        printf 'cargo was not found; install Rust and Cargo first.\n' >&2
        exit 1
    fi

    (cd "$repo_root" && "$cargo_bin" build --locked --release --bins)

    binaries=$target_dir/release
fi

bin_dir="$home_dir/.local/bin"
service_dir="$config_home/systemd/user"
mkdir -p "$bin_dir" "$service_dir"
install -m 0755 "$binaries/aw-limiter" "$bin_dir/aw-limiter"
install -m 0755 "$binaries/aw-limiter-native-host" "$bin_dir/aw-limiter-native-host"
install -m 0644 "$repo_root/integrations/systemd/aw-limiter.service" "$service_dir/aw-limiter.service"

desktop="$repo_root/integrations/desktop"
data_home=${XDG_DATA_HOME:-}
case "$data_home" in /*) ;; *) data_home="$home_dir/.local/share" ;; esac
install -m 0755 "$desktop/aw-limiter-launch" "$bin_dir/aw-limiter-launch"
install -Dm644 "$desktop/aw-limiter.svg" "$data_home/icons/hicolor/scalable/apps/aw-limiter.svg"
mkdir -p "$data_home/applications"
entry=$(mktemp "$data_home/applications/.aw-limiter.XXXXXX")
trap 'rm -f -- "$entry"' EXIT
"$bin_dir/aw-limiter-launch" --install-entry "$desktop/aw-limiter.desktop" > "$entry"
chmod 0644 "$entry"
mv -fT "$entry" "$data_home/applications/aw-limiter.desktop"

if [ -n "$extension_id" ]; then
    "$bin_dir/aw-limiter" browser install "$extension_id" --channel "$channel"
else
    printf 'Install binaries and user service unit under %s.\n' "$home_dir/.local" >&2
    printf 'To register Brave after loading the unpacked extension, run:\n  %s/aw-limiter browser install EXTENSION_ID\n' "$bin_dir" >&2
fi

cat <<EOF
Installed aw-limiter binaries, desktop launcher, icon and user service unit.

The service has not been enabled. Start the daemon from your desktop session,
or import the session environment and then enable the user service:

  systemctl --user import-environment DISPLAY WAYLAND_DISPLAY XDG_SESSION_TYPE XDG_CURRENT_DESKTOP DESKTOP_SESSION XDG_STATE_HOME I3SOCK SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE
  systemctl --user daemon-reload
  systemctl --user enable --now aw-limiter.service

Run scripts/uninstall.sh to remove the binaries, unit, and aw-limiter Brave
native-host manifests. User configuration and state are preserved.
EOF
