"""Generate a makepkg recipe with the hashes of both final release archives."""

import hashlib
from pathlib import Path
import re
import sys

tag = sys.argv[1]
if not re.fullmatch(r"v[0-9]+[.][0-9]+[.][0-9]+(-[0-9A-Za-z.-]+)?", tag):
    raise SystemExit("invalid release tag")

print(f"""pkgname=aw-limiter-bin
pkgver={tag[1:].replace("-", "_")}
pkgrel=1
pkgdesc='Linux focus timer and application limiter with ActivityWatch integration'
arch=('x86_64' 'aarch64')
url='https://github.com/alefvanoon/aw-limiter'
license=('MPL-2.0')
depends=('glibc' 'gcc-libs' 'xdg-utils')
optdepends=('libnotify: timer notifications')
provides=("aw-limiter=$pkgver")
conflicts=('aw-limiter')
options=('!strip')
_tag={tag}""")

for arch in ("x86_64", "aarch64"):
    name = f"aw-limiter-{tag}-{arch}-unknown-linux-gnu.tar.gz"
    digest = hashlib.sha256((Path("dist") / name).read_bytes()).hexdigest()
    print(f'source_{arch}=("$url/releases/download/$_tag/{name}")')
    print(f"sha256sums_{arch}=('{digest}')")

print("""
package() {
    cd "$srcdir/aw-limiter-${_tag}-${CARCH}-unknown-linux-gnu"
    install -Dm755 -t "$pkgdir/usr/bin" bin/* integrations/desktop/aw-limiter-launch
    install -Dm644 -t "$pkgdir/usr/share/applications" integrations/desktop/aw-limiter.desktop
    install -Dm644 -t "$pkgdir/usr/share/icons/hicolor/scalable/apps" integrations/desktop/aw-limiter.svg
    install -Dm644 -t "$pkgdir/usr/share/licenses/$pkgname" LICENSE THIRD_PARTY_*
    install -Dm644 -t "$pkgdir/usr/share/doc/$pkgname" README.md docs/*.md
    install -d "$pkgdir/usr/share/aw-limiter" "$pkgdir/usr/lib/systemd/user"
    cp -r extensions "$pkgdir/usr/share/aw-limiter/"
    sed 's@%h/.local/bin/@/usr/bin/@' integrations/systemd/aw-limiter.service > "$pkgdir/usr/lib/systemd/user/aw-limiter.service"
}""")
