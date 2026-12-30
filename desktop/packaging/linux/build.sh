#!/usr/bin/env bash
# Build Pagify for Linux: a .deb for Debian, Ubuntu and their relatives, and a .tar.gz, a
# folder that runs from anywhere, for the rest and for Pagify's own updates (`update.rs`).
#
# Both hold the same folder: Pagify, and beside it PDFium (opened at run time, so it has to
# travel along), the OCR models, and the fonts drawn to the widths of Windows' own.
#
# PAGIFY_BUILD names a program to run instead of `cargo build` (a container, say); it must
# leave the binary where PAGIFY_BINARY says.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
BINARY="${PAGIFY_BINARY:-$TARGET/release/pagify_app}"
LIB="$ROOT/third_party/pdfium/pdfium-linux-x64/lib/libpdfium.so"
OUT="$TARGET/linux"
VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml")"

[ -n "$VERSION" ] || { echo "no version in $ROOT/Cargo.toml" >&2; exit 1; }
[ -f "$LIB" ] || { echo "no Linux PDFium: run tools/fetch_pdfium.sh" >&2; exit 1; }

# The release gates every system's build runs first.
for gate in verify_third_party audit no_sockets; do
  echo "==> $gate"
  bash "$ROOT/tools/$gate.sh"
done

# `--locked`: exactly what the gates have just looked at.
if [ -n "${PAGIFY_BUILD:-}" ]; then "$PAGIFY_BUILD"; else (cd "$ROOT" && cargo build --release --locked -p pagify_app); fi

rm -rf "$OUT"
APP="$OUT/Pagify"
mkdir -p "$APP/ocr" "$APP/fonts" "$APP/licences"
install -m 755 "$BINARY" "$APP/Pagify"
strip "$APP/Pagify"
install -m 644 "$LIB" "$APP/libpdfium.so"
install -m 644 "$ROOT"/third_party/ocr/*.rten "$APP/ocr/"
install -m 644 "$ROOT"/third_party/fonts-linux/* "$APP/fonts/"
install -m 644 "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/packaging/linux/README.txt" "$APP/licences/"
mv "$APP/licences/README.txt" "$APP/README.txt"

tar -C "$OUT" --owner=0 --group=0 -czf "$OUT/pagify_${VERSION}_linux.tar.gz" Pagify

# The oldest C library it runs with: the newest one it asks something of.
GLIBC="$(objdump -T "$APP/Pagify" "$APP/libpdfium.so" | grep -v ' w ' | grep -o 'GLIBC_2\.[0-9]*' | sort -Vu | tail -1 | cut -d_ -f2)"

DEB="$OUT/deb"
mkdir -p "$DEB/DEBIAN" "$DEB/opt" "$DEB/usr/bin" "$DEB/usr/share/applications" \
  "$DEB/usr/share/icons/hicolor/512x512/apps" "$DEB/usr/share/doc/pagify"
cp -r "$APP" "$DEB/opt/pagify"
ln -s /opt/pagify/Pagify "$DEB/usr/bin/pagify"
tr -d '\r' < "$ROOT/packaging/linux/pagify.desktop" > "$DEB/usr/share/applications/pagify.desktop"
cp "$ROOT/assets/pagify-logo.png" "$DEB/usr/share/icons/hicolor/512x512/apps/pagify.png"
cp "$ROOT/THIRD_PARTY_NOTICES.md" "$DEB/usr/share/doc/pagify/copyright"
cat > "$DEB/DEBIAN/control" <<CONTROL
Package: pagify
Version: $VERSION
Architecture: amd64
Maintainer: HSI Lighting
Section: text
Priority: optional
Installed-Size: $(du -sk --exclude=DEBIAN "$DEB" | cut -f1)
Depends: libc6 (>= $GLIBC), libgcc-s1, libegl1, libgl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, curl
Recommends: libcups2t64 | libcups2, zenity, xdg-utils, xdg-desktop-portal, pkexec | policykit-1, fonts-dejavu-core, fonts-noto-cjk
Suggests: libreoffice
Description: Read, edit, sign and print PDF documents
CONTROL
# A package's files are root's and nobody else writes them, whatever the checkout's rights.
find "$DEB" -type f ! -name Pagify -exec chmod 644 {} +
chmod -R u=rwX,go=rX "$DEB"
dpkg-deb --build --root-owner-group "$DEB" "$OUT/pagify_${VERSION}_amd64.deb" >/dev/null
rm -rf "$DEB"
ls -l "$OUT"/*.deb "$OUT"/*.tar.gz
echo "runs with glibc $GLIBC and later"
