#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repo_root"

for executable in xvfb-run i3; do
    if ! command -v "$executable" >/dev/null 2>&1; then
        printf 'missing i3 runtime test dependency: %s\n' "$executable" >&2
        exit 2
    fi
done

runtime_dir=$(mktemp -d "/tmp/aw-limiter-i3-runtime.XXXXXXXX")
chmod 700 "$runtime_dir"
cleanup() {
    rm -rf -- "$runtime_dir"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

XDG_RUNTIME_DIR="$runtime_dir" xvfb-run -a sh -c '
    set -eu

    test_dir=$(mktemp -d)
    wm_pid=
    cleanup() {
        if [ -n "$wm_pid" ]; then
            kill "$wm_pid" 2>/dev/null || true
            wait "$wm_pid" 2>/dev/null || true
        fi
        rm -rf -- "$test_dir"
    }
    trap cleanup EXIT
    trap "exit 1" HUP INT TERM

    cat > "$test_dir/i3.conf" <<EOF
set \$mod Mod4
EOF

    unset I3SOCK || true
    i3 -c "$test_dir/i3.conf" >"$test_dir/i3.log" 2>&1 &
    wm_pid=$!

    socket=
    attempt=0
    while [ "$attempt" -lt 100 ]; do
        socket=$(i3 --get-socketpath 2>/dev/null || true)
        if [ -n "$socket" ] && [ -S "$socket" ]; then
            break
        fi
        if ! kill -0 "$wm_pid" 2>/dev/null; then
            cat "$test_dir/i3.log" >&2
            printf "i3 exited before publishing its IPC socket.\n" >&2
            exit 1
        fi
        attempt=$((attempt + 1))
        sleep 0.1
    done
    if [ -z "$socket" ] || [ ! -S "$socket" ]; then
        cat "$test_dir/i3.log" >&2
        printf "i3 did not publish an IPC socket.\n" >&2
        exit 1
    fi

    I3SOCK="$socket" AW_LIMITER_I3_RUNTIME_TEST=1 \
        cargo test --locked --all-features --test x11_runtime \
        i3_ -- --nocapture
'
