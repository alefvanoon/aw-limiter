#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repo_root"

for executable in sway swaymsg Xwayland; do
    if ! command -v "$executable" >/dev/null 2>&1; then
        printf 'missing Sway runtime test dependency: %s\n' "$executable" >&2
        exit 2
    fi
done

test_dir=$(mktemp -d)
runtime_dir="$test_dir/runtime"
mkdir -p "$runtime_dir" "$test_dir/home" "$test_dir/config" "$test_dir/state"
chmod 0700 "$runtime_dir"
endpoints_file="$test_dir/sway-environment"
capture_environment="$test_dir/capture-environment.sh"
config="$test_dir/sway.conf"
sway_pid=
sway_socket=

cleanup() {
    status=$?
    trap - EXIT HUP INT TERM
    if [ -n "$sway_socket" ] && [ -S "$sway_socket" ]; then
        swaymsg -s "$sway_socket" exit >/dev/null 2>&1 || true
    fi
    if [ -n "$sway_pid" ]; then
        kill "$sway_pid" 2>/dev/null || true
        wait "$sway_pid" 2>/dev/null || true
    fi
    if [ "$status" -ne 0 ] && [ -n "$sway_pid" ] && [ -s "$test_dir/sway.log" ]; then
        cat "$test_dir/sway.log" >&2
    fi
    rm -rf -- "$test_dir"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

cat > "$capture_environment" <<'EOF'
#!/bin/sh
env > "$AW_LIMITER_TEST_ENDPOINTS"
EOF
chmod 0700 "$capture_environment"
cat > "$config" <<EOF
xwayland force
exec $capture_environment
EOF

unset WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY SWAYSOCK I3SOCK || true
HOME="$test_dir/home" \
XDG_CONFIG_HOME="$test_dir/config" \
XDG_CURRENT_DESKTOP=sway \
XDG_RUNTIME_DIR="$runtime_dir" \
XDG_SESSION_TYPE=wayland \
XDG_STATE_HOME="$test_dir/state" \
AW_LIMITER_TEST_ENDPOINTS="$endpoints_file" \
WLR_BACKENDS=headless \
WLR_HEADLESS_OUTPUTS=1 \
WLR_RENDERER=pixman \
    sway -c "$config" >"$test_dir/sway.log" 2>&1 &
sway_pid=$!

attempt=0
while [ "$attempt" -lt 100 ]; do
    if [ -f "$endpoints_file" ]; then
        sway_socket=$(sed -n 's/^SWAYSOCK=//p' "$endpoints_file" | sed -n '1p')
        display=$(sed -n 's/^DISPLAY=//p' "$endpoints_file" | sed -n '1p')
        if [ -n "$sway_socket" ] && [ -S "$sway_socket" ] && [ -n "$display" ]; then
            break
        fi
    fi
    if ! kill -0 "$sway_pid" 2>/dev/null; then
        printf 'Sway exited before publishing its runtime endpoints.\n' >&2
        exit 1
    fi
    attempt=$((attempt + 1))
    sleep 0.1
done

if [ -z "$sway_socket" ] || [ ! -S "$sway_socket" ] || [ -z "${display:-}" ]; then
    printf 'Sway did not publish its IPC socket and XWayland display.\n' >&2
    exit 1
fi

AW_LIMITER_SWAY_RUNTIME_TEST=1 \
DISPLAY="$display" \
SWAYSOCK="$sway_socket" \
    cargo test --locked --all-features --test x11_runtime sway_ -- --nocapture
