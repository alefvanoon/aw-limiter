#!/usr/bin/env bash
set -euo pipefail
arch=$(uname -m)
case "$arch" in
  x86_64) machine='Advanced Micro Devices X86-64' ;;
  aarch64) machine=AArch64 ;;
  *) exit 2 ;;
esac
: "${TAG_NAME:?}" "${GITHUB_SHA:?}"
[[ "$TAG_NAME" =~ ^v[0-9]+[.][0-9]+[.][0-9]+(-[0-9A-Za-z.-]+)?$ ]]
[[ "$(target/release/aw-limiter --version)" == "aw-limiter ${TAG_NAME#v}" ]]
package="aw-limiter-${TAG_NAME}-${arch}-unknown-linux-gnu"
test ! -e "dist/$package"
mkdir -p "dist/${package}/bin" "dist/${package}/extensions/brave" "dist/${package}/extensions/kwin/contents/code" "dist/${package}/docs" "dist/${package}/integrations/systemd" "dist/${package}/scripts"
install -m 755 target/release/aw-limiter "dist/${package}/bin/aw-limiter"
install -m 755 target/release/aw-limiter-native-host "dist/${package}/bin/aw-limiter-native-host"
{
  printf 'version=%s\n' "${TAG_NAME#v}"
  printf 'source_revision=%s\n' "$GITHUB_SHA"
  printf 'target=%s\n' "${arch}-unknown-linux-gnu"
  printf 'rustc=%s\n' "$(rustc --version)"
  printf 'cargo=%s\n' "$(cargo --version)"
} > "dist/${package}/BUILD_INFO.txt"
cp README.md CHANGELOG.md LICENSE ARCHITECTURE.md SECURITY.md RELEASING.md CONTRIBUTING.md "dist/${package}/"
install -m 644 THIRD_PARTY_LICENSES.tsv "dist/${package}/THIRD_PARTY_LICENSES.tsv"
install -m 644 THIRD_PARTY_NOTICES.html "dist/${package}/THIRD_PARTY_NOTICES.html"
cp docs/install.md docs/privacy.md docs/manual-test-matrix.md docs/dependencies.md "dist/${package}/docs/"
install -m 644 extensions/brave/manifest.json extensions/brave/service-worker.js extensions/brave/content-script.js extensions/brave/blocked.html extensions/brave/blocked.css extensions/brave/blocked.js "dist/${package}/extensions/brave/"
install -m 644 extensions/kwin/metadata.json "dist/${package}/extensions/kwin/"
install -m 644 extensions/kwin/contents/code/main.js "dist/${package}/extensions/kwin/contents/code/"
mkdir -p "dist/${package}/packaging"
cp -r packaging/aur "dist/${package}/packaging/"
cp -r docs/screenshots "dist/${package}/docs/"
cp -r integrations/desktop "dist/${package}/integrations/"
cp integrations/systemd/aw-limiter.service "dist/${package}/integrations/systemd/"
install -m 755 scripts/uninstall.sh "dist/${package}/scripts/uninstall.sh"
install -m 755 scripts/install.sh "dist/${package}/install.sh"
tar -C dist -czf "dist/${package}.tar.gz" "${package}"
(
  cd dist
  tar -tzf "${package}.tar.gz" > contents.txt
  for path in \
    install.sh bin/aw-limiter \
    bin/aw-limiter-native-host \
    extensions/brave/manifest.json \
    extensions/brave/service-worker.js \
    extensions/brave/content-script.js \
    extensions/brave/blocked.html \
    extensions/brave/blocked.css \
    extensions/brave/blocked.js \
    extensions/kwin/metadata.json \
    extensions/kwin/contents/code/main.js \
    docs/install.md \
    docs/privacy.md \
    docs/dependencies.md \
    docs/manual-test-matrix.md \
    integrations/systemd/aw-limiter.service \
    scripts/uninstall.sh \
    README.md LICENSE ARCHITECTURE.md SECURITY.md RELEASING.md CONTRIBUTING.md BUILD_INFO.txt THIRD_PARTY_LICENSES.tsv THIRD_PARTY_NOTICES.html
  do
    grep -qx "${package}/${path}" contents.txt
  done
  test -s "${package}/THIRD_PARTY_LICENSES.tsv"
  test -s "${package}/THIRD_PARTY_NOTICES.html"
  grep -q 'Permission is hereby granted, free of charge' "${package}/THIRD_PARTY_NOTICES.html"
  grep -q 'TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION' "${package}/THIRD_PARTY_NOTICES.html"
  if grep -qE "^${package}/extensions/.*\.test\.mjs$" contents.txt; then
    echo "Development test files must not be included in the release archive" >&2
    exit 1
  fi
  for binary in ../target/release/aw-limiter ../target/release/aw-limiter-native-host; do
    readelf -h "$binary" | grep -Eq 'Class:[[:space:]]+ELF64'
    readelf -h "$binary" | grep -Eq "Machine:[[:space:]]+$machine"
    required_glibc="$(readelf --version-info "$binary" | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | sort -Vu | tail -n 1)"
    if [ -n "$required_glibc" ] && [ "$(printf '%s\n' GLIBC_2.35 "$required_glibc" | sort -Vu | tail -n 1)" != GLIBC_2.35 ]; then
      echo "$binary requires $required_glibc; archive floor is glibc 2.35" >&2
      exit 1
    fi
  done
  if grep -q "^${package}/extensions/gnome/" contents.txt; then
    echo "Unverified GNOME prototype must not be included in the release archive" >&2
    exit 1
  fi
)


extracted=$(mktemp -d)
trap 'rm -rf -- "$extracted"' EXIT
tar -xzf "dist/$package.tar.gz" -C "$extracted"
sh scripts/test-install.sh "$extracted/$package"
if [[ "$arch" == x86_64 ]]; then
    for extension in brave kwin; do
        suffix=zip
        if [[ "$extension" == kwin ]]; then suffix=kwinscript; fi
        archive="$PWD/dist/aw-limiter-$extension-$TAG_NAME.$suffix"
        (cd "$extracted/$package/extensions/$extension" && zip -qr "$archive" .)
        unzip -tq "$archive"
    done
fi
