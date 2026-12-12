# User Installation and Removal

The project currently provides a source install flow for a single Linux user.
It builds the two release binaries, installs them under `~/.local/bin`, and
copies the user systemd unit under `$XDG_CONFIG_HOME/systemd/user` (or
`~/.config/systemd/user`). It does not need root privileges.

From a repository checkout:

```sh
scripts/install.sh
```

The script honors `CARGO` and `CARGO_TARGET_DIR`, and installs binaries from the matching release build directory.
`HOME` must be an absolute path because the binaries are installed under
`~/.local/bin`. An absolute `XDG_CONFIG_HOME` selects the systemd unit
directory; an unset or relative value falls back to `~/.config`.

## Install a prebuilt x86_64 release

Extract the Linux GNU archive from the GitHub release page, then install its
binaries and optional user service:

```sh
tar -xzf aw-limiter-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz
cd aw-limiter-vX.Y.Z-x86_64-unknown-linux-gnu
install -Dm755 bin/aw-limiter ~/.local/bin/aw-limiter
install -Dm755 bin/aw-limiter-native-host ~/.local/bin/aw-limiter-native-host
config_home=${XDG_CONFIG_HOME:-}
case "$config_home" in
  /*) ;;
  *)
    case "${HOME:-}" in
      /*) config_home="$HOME/.config" ;;
      *) printf '%s\n' 'Set an absolute XDG_CONFIG_HOME or HOME before installing.' >&2; exit 1 ;;
    esac
    ;;
esac
unit_dir="$config_home/systemd/user"
install -Dm644 integrations/systemd/aw-limiter.service "$unit_dir/aw-limiter.service"
```

The archive targets x86_64 GNU/Linux. Verify its checksum using the adjacent
`SHA256SUMS` release asset before extracting. The service is installed but not
enabled; follow the session environment steps below if you want to run it with
systemd. The KWin bridge and Brave extension are included under `extensions/`.
The unit allows up to two minutes for graceful shutdown so the daemon can
restore windows it hid; ordinary shutdowns should finish much sooner.
The archive includes `scripts/uninstall.sh`; `scripts/install.sh` is a
source-checkout helper and is not included because prebuilt binaries are
installed manually as shown above.
The GNOME Shell prototype is source-only and is omitted from release archives
until a specific Shell major has been runtime-tested and listed in its metadata.

The script installs but does not enable or start the systemd unit. This avoids
starting the daemon before the user service manager has the active desktop's
IPC environment. To use the unit, import the environment from a terminal in
the graphical session, then enable it:

```sh
systemctl --user import-environment DISPLAY WAYLAND_DISPLAY XDG_SESSION_TYPE XDG_CURRENT_DESKTOP DESKTOP_SESSION XDG_STATE_HOME I3SOCK SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE
systemctl --user daemon-reload
systemctl --user enable --now aw-limiter.service
```

The unit is wanted by `graphical-session.target` and stops with that target.
Some standalone window-manager sessions do not activate this target; for those
sessions, start the unit from the window manager's session startup after the
desktop IPC environment has been imported, or run `aw-limiter daemon` directly.

Alternatively, run `aw-limiter daemon` directly from the graphical session.
That keeps the daemon in the foreground and passes it the environment from the
current terminal.

## KDE Plasma 6 KWin bridge

The KWin script is needed for compositor-level window access in Plasma on
Wayland. Install its source files for the current user:

```sh
kpackagetool6 --type KWin/Script -i extensions/kwin
```

Open **System Settings → Window Management → KWin Scripts**, enable
**aw-limiter**, and apply the change. Start or restart `aw-limiter daemon` in
the Plasma session, then run `aw-limiter desktop detect --json`. The detector
selects KWin only after the script registers its session D-Bus bridge. To
remove it, disable the script in System Settings and run
`kpackagetool6 --type KWin/Script -r org.awlimiter.kwin`.

## GNOME Shell prototype

The GJS extension source is under `extensions/gnome` in the repository. It is
not an installable release bridge: `shell-version` is intentionally empty until
the extension has been runtime-tested on an exact GNOME Shell major. The
prototype is omitted from release archives. In GNOME Wayland, window access
requires a verified Shell bridge; there is no generic Wayland fallback. GNOME
on X11 can use the generic EWMH X11 adapter when the extension is unavailable.

## Brave native messaging

Load the unpacked extension from `extensions/brave` in Brave's extension page,
then run the command with the extension ID displayed by Brave:

```sh
aw-limiter browser install EXTENSION_ID
```

The optional second argument to `scripts/install.sh` is a Brave channel name:
`stable`, `beta`, `nightly`, `dev`, or `origin`. The extension itself is not
installed by the script.

This registration supports conventional native Brave installations whose
native-host directory is
`$XDG_CONFIG_HOME/BraveSoftware/<channel>/NativeMessagingHosts` (defaulting to
`~/.config/BraveSoftware/<channel>/NativeMessagingHosts`). Flatpak Brave and
Brave installations using a custom `--user-data-dir` or another native-host
directory are unsupported. The installer does not discover or register those
locations.

## Removal

From a source checkout or extracted release archive, run:

```sh
scripts/uninstall.sh
```

Removal stops and disables the user service when `systemctl --user` is
available, requests graceful shutdown through the installed CLI, removes the
two binaries and the unit, and removes only Brave native-host manifests named
`org.aw_limiter`. It leaves the unpacked extension installed in Brave and
preserves aw-limiter configuration and state so they are not lost accidentally.
Remove the extension in Brave and remove user data separately if desired.
