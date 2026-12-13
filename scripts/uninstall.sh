#!/bin/sh
set -eu

if [ "$#" -ne 0 ]; then
    printf 'Usage: scripts/uninstall.sh\n' >&2
    exit 2
fi

: "${HOME:?HOME must be set to uninstall aw-limiter}"
case "$HOME" in
    /*) home_dir=$HOME ;;
    *)
        printf 'HOME must be an absolute path to uninstall aw-limiter.\n' >&2
        exit 1
        ;;
esac
config_home=${XDG_CONFIG_HOME:-"$home_dir/.config"}
case "$config_home" in
    /*) ;;
    *) config_home="$home_dir/.config" ;;
esac

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user disable --now aw-limiter.service >/dev/null 2>&1 || true
fi

limiter_cli="$home_dir/.local/bin/aw-limiter"
if [ -x "$limiter_cli" ]; then
    "$limiter_cli" stop >/dev/null 2>&1 || true
fi

data_home=${XDG_DATA_HOME:-}
case "$data_home" in /*) ;; *) data_home="$home_dir/.local/share" ;; esac
rm -f -- "$data_home/applications/aw-limiter.desktop" "$data_home/icons/hicolor/scalable/apps/aw-limiter.svg"
rm -f -- "$config_home/autostart/aw-limiter.desktop" "$home_dir/.local/bin/aw-limiter-launch"
rm -f -- "$config_home/systemd/user/aw-limiter.service"
rm -f -- "$home_dir/.local/bin/aw-limiter" "$home_dir/.local/bin/aw-limiter-native-host"

for browser_dir in Brave-Browser Brave-Browser-Beta Brave-Browser-Nightly Brave-Browser-Dev Brave-Origin; do
    host_dir="$config_home/BraveSoftware/$browser_dir/NativeMessagingHosts"
    manifest="$host_dir/org.aw_limiter.json"
    if [ -f "$manifest" ] && grep -Eq '"name"[[:space:]]*:[[:space:]]*"org\.aw_limiter"' "$manifest"; then
        rm -f -- "$manifest"
        rmdir "$host_dir" 2>/dev/null || true
    fi
done

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload >/dev/null 2>&1 || true
fi

printf 'Removed aw-limiter binaries, user service unit, and registered native-host manifests.\n'
printf 'A graceful daemon shutdown was requested; user configuration and state were preserved.\n'
printf 'Remove the unpacked Brave extension separately.\n'
