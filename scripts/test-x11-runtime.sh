#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repo_root"

for executable in xvfb-run openbox xprop; do
    if ! command -v "$executable" >/dev/null 2>&1; then
        printf 'missing X11 runtime test dependency: %s\n' "$executable" >&2
        exit 2
    fi
done

xvfb-run -a sh -c '
    set -eu

    openbox --sm-disable &
    window_manager_pid=$!
    cleanup() {
        kill "$window_manager_pid" 2>/dev/null || true
        wait "$window_manager_pid" 2>/dev/null || true
    }
    trap cleanup EXIT HUP INT TERM

    attempt=0
    while [ "$attempt" -lt 50 ]; do
        if xprop -root _NET_SUPPORTED 2>/dev/null | grep -q _NET_CLIENT_LIST; then
            break
        fi
        attempt=$((attempt + 1))
        sleep 0.1
    done
    if [ "$attempt" -eq 50 ]; then
        printf "Openbox did not publish its EWMH capabilities.\n" >&2
        exit 1
    fi

    AW_LIMITER_X11_RUNTIME_TEST=1 AW_LIMITER_X11_REQUIRE_MINIMIZE=1 \
        cargo test --locked --all-features --test x11_runtime -- --nocapture
'
