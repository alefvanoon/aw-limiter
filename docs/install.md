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

## Install a prebuilt Linux release

Download the archive for your CPU and `SHA256SUMS` from the
[release page](https://github.com/alefvanoon/aw-limiter/releases).
The GNU/Linux builds target x86_64 and aarch64 with glibc 2.35 or later.
Use an empty download directory and replace the version as needed.

```sh
version=v0.1.0
package="aw-limiter-$version-$(uname -m)-unknown-linux-gnu"
grep -F "  $package.tar.gz" SHA256SUMS | sha256sum --check - &&
  tar -xzf "$package.tar.gz" &&
  cd "$package" &&
  ./install.sh
```

The installer copies both executables to `~/.local/bin` and the user service
to the XDG configuration directory. Add `~/.local/bin` to PATH if needed.
Rust and Node.js are unnecessary for this installation. Run
`aw-limiter daemon` in your desktop session to start it manually.

### Upgrades

Stop the service with `systemctl --user stop aw-limiter.service` or use
`aw-limiter stop` for a foreground daemon. Verify and extract the new archive
in a fresh directory, then run its installer again. Policy, timer state and
browser registration are preserved. Run `systemctl --user daemon-reload`
and restart the service or foreground daemon. Reload the updated browser
extension from its existing directory to preserve the extension ID.

### Optional integrations

Keep the unpacked Brave directory in a permanent location before loading
it. You can use `extensions/brave` or extract the standalone Brave ZIP.
For Plasma, use `extensions/kwin` or install the separate `.kwinscript`
through KWin Scripts. GNOME remains a source-only prototype.

### Arch Linux

Download the release PKGBUILD and checksum file into an empty directory.
Verify the recipe with `grep '  PKGBUILD$' SHA256SUMS | sha256sum -c -`,
review it and run `makepkg -si` as a regular user with base-devel installed.
The recipe downloads and verifies the matching binary archive. Extensions
are under `/usr/share/aw-limiter/extensions`. Use pacman to remove
`aw-limiter-bin`. Avoid mixing this system install with a per-user install.

## Desktop launcher and login startup

Source installs from the current branch and the recipes under `packaging/aur` include a launcher. The original v0.1.0 downloads use the manual daemon command. Install `xdg-utils` for opening the browser and optionally `libnotify` for desktop notifications.

Choose **aw-limiter** from the application menu or run `aw-limiter-launch`. It opens the local dashboard in your default browser. Closing the tab leaves the daemon running. Use `aw-limiter stop` to stop it.

Startup is off by default. On desktops supporting XDG Autostart, use the launcher's context menu or run `aw-limiter-launch --enable-autostart`. This creates a per-user entry that starts only the daemon on your next login. Use `aw-limiter-launch --disable-autostart` to remove it. Disable it before removing a system package.

Choose one startup method. For standalone i3 sessions without an XDG autostart manager, add `exec --no-startup-id ~/.local/bin/aw-limiter daemon` to your i3 config (use `/usr/bin/aw-limiter` for Arch packages), or use the systemd instructions below.

### Optional systemd startup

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
