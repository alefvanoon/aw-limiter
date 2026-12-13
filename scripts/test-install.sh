#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
if [ "$#" -eq 1 ]; then
    repo_root=$1
    installer=$repo_root/install.sh
    binaries=$repo_root/bin
else
    installer=$repo_root/scripts/install.sh
    binaries=$repo_root/target/release
fi
test_root=$(mktemp -d /tmp/aw-limiter-install-test.XXXXXX)
trap 'rm -rf -- "$test_root"' EXIT

mkdir -p "$test_root/home" "$test_root/config/aw-limiter" "$test_root/fakebin"
mkdir -p "$test_root/custom-target/release"
mkdir -p "$test_root/runtime" "$test_root/state"
chmod 0700 "$test_root/runtime"
install -m 0755 "$binaries/aw-limiter" "$test_root/custom-target/release/aw-limiter"
install -m 0755 "$binaries/aw-limiter-native-host" "$test_root/custom-target/release/aw-limiter-native-host"
cat > "$test_root/fakebin/cargo" <<'STUB'
#!/bin/sh
printf '%s\n' called >> "$CARGO_LOG"
STUB
cat > "$test_root/fakebin/systemctl" <<'STUB'
#!/bin/sh
printf '%s\n' "$*" >> "$SYSTEMCTL_LOG"
STUB
chmod +x "$test_root/fakebin/cargo" "$test_root/fakebin/systemctl"

export HOME="$test_root/home"
export XDG_DATA_HOME="$test_root/data directory"
export XDG_CONFIG_HOME="$test_root/config"
export XDG_RUNTIME_DIR="$test_root/runtime"
export XDG_STATE_HOME="$test_root/state"
export CARGO="$test_root/fakebin/cargo"
export CARGO_TARGET_DIR="$test_root/custom-target"
export CARGO_LOG="$test_root/cargo.log"
export SYSTEMCTL_LOG="$test_root/systemctl.log"
ln -s /bin/true "$test_root/fakebin/notify-send"
export PATH="$test_root/fakebin:$PATH"

if "$installer" invalid-extension-id >"$test_root/invalid.out" 2>&1; then
    printf 'installer accepted an invalid Brave extension ID\n' >&2
    exit 1
fi
if [ -e "$CARGO_LOG" ]; then
    printf 'installer attempted a build before validating its arguments\n' >&2
    exit 1
fi

if HOME=relative-home "$installer" >"$test_root/relative-home-install.out" 2>&1; then
    printf 'installer accepted a relative HOME path\n' >&2
    exit 1
fi
grep -q 'HOME must be an absolute path' "$test_root/relative-home-install.out"
if [ -e "$CARGO_LOG" ]; then
    printf 'installer attempted a build with a relative HOME path\n' >&2
    exit 1
fi

if HOME=relative-home "$repo_root/scripts/uninstall.sh" >"$test_root/relative-home-uninstall.out" 2>&1; then
    printf 'uninstaller accepted a relative HOME path\n' >&2
    exit 1
fi
grep -q 'HOME must be an absolute path' "$test_root/relative-home-uninstall.out"
if [ -e "$SYSTEMCTL_LOG" ]; then
    printf 'uninstaller touched systemd with a relative HOME path\n' >&2
    exit 1
fi

"$installer" aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa

bin_dir="$HOME/.local/bin"
service="$XDG_CONFIG_HOME/systemd/user/aw-limiter.service"
host_manifest="$XDG_CONFIG_HOME/BraveSoftware/Brave-Browser/NativeMessagingHosts/org.aw_limiter.json"
test -x "$bin_dir/aw-limiter"
test -x "$bin_dir/aw-limiter-native-host"
test -f "$service"
desktop="$XDG_DATA_HOME/applications/aw-limiter.desktop"
icon="$XDG_DATA_HOME/icons/hicolor/scalable/apps/aw-limiter.svg"
test -s "$icon"
grep -Fx "Exec=\"$bin_dir/aw-limiter-launch\"" "$desktop"
if command -v desktop-file-validate >/dev/null; then desktop-file-validate "$desktop"; fi
autostart="$XDG_CONFIG_HOME/autostart/aw-limiter.desktop"
test ! -e "$autostart"
"$bin_dir/aw-limiter-launch" --enable-autostart
grep -Fx "Exec=\"$bin_dir/aw-limiter\" daemon" "$autostart"
"$bin_dir/aw-limiter-launch" --disable-autostart
test ! -e "$autostart"
"$bin_dir/aw-limiter-launch" --enable-autostart
cmp -s "$repo_root/integrations/systemd/aw-limiter.service" "$service"
test -f "$host_manifest"
grep -q 'chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/' "$host_manifest"
if [ "$#" -eq 1 ]; then
    test ! -e "$CARGO_LOG"
    printf 'retain policy' > "$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json"
    mv "$bin_dir/aw-limiter" "$test_root/previous-cli"
    mv "$bin_dir/aw-limiter-native-host" "$test_root/previous-host"
    printf 'old version' > "$bin_dir/aw-limiter"
    printf 'old host' > "$bin_dir/aw-limiter-native-host"
    "$installer"
    cmp "$binaries/aw-limiter" "$bin_dir/aw-limiter"
    cmp "$binaries/aw-limiter-native-host" "$bin_dir/aw-limiter-native-host"
    grep -qx 'retain policy' "$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json"
    test -f "$host_manifest"
    test ! -e "$CARGO_LOG"
else
    test "$(wc -l < "$CARGO_LOG")" -eq 1
fi
test ! -e "$SYSTEMCTL_LOG"

foreign_host_dir="$XDG_CONFIG_HOME/BraveSoftware/Brave-Browser-Dev/NativeMessagingHosts"
mkdir -p "$foreign_host_dir"
foreign_manifest="$foreign_host_dir/org.aw_limiter.json"
printf '{ "name": "org.some_other_tool" }\n' > "$foreign_manifest"
printf 'retain user policy\n' > "$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json"

# Exercise an already running daemon without opening the real browser.
cat > "$test_root/fakebin/xdg-open" <<'STUB'
#!/bin/sh
printf '%s\n' "$1"
STUB
chmod +x "$test_root/fakebin/xdg-open"
mv "$bin_dir/aw-limiter" "$test_root/installed-aw-limiter"
cat > "$bin_dir/aw-limiter" <<'STUB'
#!/bin/sh
if [ "$1" = dashboard ]; then
    echo 'aw-limiter dashboard: http://127.0.0.1:49152/'
    exit
fi
printf '%s\n' "$*" >> "$CLI_LOG"
STUB
chmod +x "$bin_dir/aw-limiter"
export CLI_LOG="$test_root/cli.log"

test "$("$bin_dir/aw-limiter-launch")" = http://127.0.0.1:49152/
test ! -e "$CLI_LOG"
"$repo_root/scripts/uninstall.sh"

test ! -e "$bin_dir/aw-limiter"
test ! -e "$bin_dir/aw-limiter-native-host"
test ! -e "$service"
test ! -e "$desktop"
test ! -e "$icon"
test ! -e "$autostart"
test ! -e "$bin_dir/aw-limiter-launch"
test ! -e "$host_manifest"
test -f "$foreign_manifest"
test -f "$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json"
grep -qx 'stop' "$CLI_LOG"
grep -q 'disable --now aw-limiter.service' "$SYSTEMCTL_LOG"
grep -q 'daemon-reload' "$SYSTEMCTL_LOG"

printf 'install/uninstall smoke passed\n'
