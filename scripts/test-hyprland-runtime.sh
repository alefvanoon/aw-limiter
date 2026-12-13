#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repo_root"

for executable in dbus-run-session; do
    if ! command -v "$executable" >/dev/null 2>&1; then
        printf 'missing Hyprland runtime test dependency: %s\n' "$executable" >&2
        exit 2
    fi
done

if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    exec dbus-run-session -- sh "$repo_root/scripts/test-hyprland-runtime.sh" "$@"
fi

hyprland_binary=${HYPRLAND_BINARY:-}
wayland_test_client=${AW_LIMITER_WAYLAND_TEST_CLIENT:-}
if [ -z "$hyprland_binary" ] || [ ! -x "$hyprland_binary" ]; then
    printf 'set HYPRLAND_BINARY to the pinned Hyprland executable.\n' >&2
    exit 2
fi
if [ -z "$wayland_test_client" ] || [ ! -x "$wayland_test_client" ]; then
    printf 'set AW_LIMITER_WAYLAND_TEST_CLIENT to weston-simple-shm.\n' >&2
    exit 2
fi

# Leave room for Hyprland's commit/timestamp signature in sockaddr_un.
if [ -z "${AW_LIMITER_TEST_BINARY:-}" ]; then
    : "${AQ_DRM_DEVICES:?Select a dedicated virtual DRM device for the isolated Hyprland test}"
fi
test_dir=$(mktemp -d /tmp/aw.XXXXXXXX)
runtime_dir="$test_dir"
mkdir -p "$runtime_dir" "$test_dir/home" "$test_dir/config" "$test_dir/state" "$test_dir/cache"
chmod 0700 "$runtime_dir"
config="$test_dir/hyprland.lua"
compositor_log="$test_dir/hyprland.log"
compositor_pid=
command_socket=

cleanup() {
    status=$?
    trap - EXIT HUP INT TERM
    if [ -n "$command_socket" ] && [ -S "$command_socket" ]; then
        instance_dir=${command_socket%/.socket.sock}
        HYPRLAND_INSTANCE_SIGNATURE=${instance_dir##*/} \
            XDG_RUNTIME_DIR="$runtime_dir" \
            "$hyprctl_binary" dispatch exit >/dev/null 2>&1 || true
    fi
    if [ -n "$compositor_pid" ]; then
        kill "$compositor_pid" 2>/dev/null || true
        wait "$compositor_pid" 2>/dev/null || true
    fi
    if [ "$status" -ne 0 ]; then
        for log in "$compositor_log" "$runtime_dir"/hypr/*/hyprland.log; do
            if [ -f "$log" ]; then tail -n 120 "$log" >&2; fi
        done
    fi
    rm -rf -- "$test_dir"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

hyprctl_binary=$(dirname -- "$hyprland_binary")/hyprctl
if [ ! -x "$hyprctl_binary" ]; then
    printf 'Hyprland package does not provide an executable hyprctl beside Hyprland.\n' >&2
    exit 2
fi

cat > "$config" <<'EOF'
hl.config({})
EOF

unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET HYPRLAND_INSTANCE_SIGNATURE || true
HOME="$test_dir/home" \
XDG_CACHE_HOME="$test_dir/cache" \
XDG_CONFIG_HOME="$test_dir/config" \
XDG_CURRENT_DESKTOP=Hyprland \
XDG_RUNTIME_DIR="$runtime_dir" \
XDG_SESSION_TYPE=wayland \
XDG_STATE_HOME="$test_dir/state" \
HYPRLAND_NO_SD_VARS=1 \
HYPRLAND_NO_SD_TARGET=1 \
HYPRLAND_NO_SD_NOTIFY=1 \
    "$hyprland_binary" --config "$config" >"$compositor_log" 2>&1 &
compositor_pid=$!

wayland_socket=
attempt=0
while [ "$attempt" -lt 200 ]; do
    for candidate in "$runtime_dir"/wayland-*; do
        if [ -S "$candidate" ]; then
            wayland_socket=$candidate
            break
        fi
    done
    for candidate in "$runtime_dir"/hypr/*/.socket.sock; do
        if [ -S "$candidate" ] && [ -S "${candidate%/*}/.socket2.sock" ]; then
            command_socket=$candidate
            break
        fi
    done
    if [ -n "$wayland_socket" ] && [ -n "$command_socket" ]; then
        break
    fi
    if ! kill -0 "$compositor_pid" 2>/dev/null; then
        printf 'Hyprland exited before publishing its Wayland and IPC sockets.\n' >&2
        exit 1
    fi
    attempt=$((attempt + 1))
    sleep 0.1
done

if [ -z "$wayland_socket" ] || [ -z "$command_socket" ]; then
    printf 'Hyprland did not publish its Wayland and IPC sockets.\n' >&2
    exit 1
fi

instance_dir=${command_socket%/.socket.sock}
instance_signature=${instance_dir##*/}
wayland_display=${wayland_socket##*/}
export AW_LIMITER_HYPRLAND_RUNTIME_TEST=1
export AW_LIMITER_WAYLAND_TEST_CLIENT="$wayland_test_client"
export HYPRLAND_INSTANCE_SIGNATURE="$instance_signature"
export XDG_RUNTIME_DIR="$runtime_dir"
export WAYLAND_DISPLAY="$wayland_display"
export XDG_CURRENT_DESKTOP=Hyprland
export XDG_SESSION_TYPE=wayland
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$test_dir/home"
export XDG_CONFIG_HOME="$test_dir/config"
export XDG_STATE_HOME="$test_dir/state"

if [ -n "${AW_LIMITER_TEST_BINARY:-}" ]; then
    "$AW_LIMITER_TEST_BINARY" --nocapture
    exit 0
fi
cargo test --locked --all-features --test hyprland_runtime -- --nocapture
