# Arch Linux packages

Choose `aw-limiter` to compile the tagged source or `aw-limiter-bin` for the
published Linux binaries. Both install the desktop entry, launcher, icon,
user service and optional bridges. They conflict with each other.

From the repository root, review the chosen recipe, then build as a regular
user with base-devel installed.

```sh
name=aw-limiter-bin
build_dir=$(mktemp -d)
cp "packaging/aur/$name/PKGBUILD" integrations/desktop/* "$build_dir/"
(cd "$build_dir" && makepkg -si)
```

The desktop files accompany both recipes because the original v0.1.0 archives
predate them. For submission, copy the same files into each AUR checkout and
run `makepkg --printsrcinfo > .SRCINFO` there. Commit only PKGBUILD, .SRCINFO
and the three desktop files. Check each release hash against the signed
SHA256SUMS before updating the recipes. Regenerate local file checksums when
changing the desktop files.
