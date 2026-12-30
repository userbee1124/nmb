#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

cargo build --release

BIN="${CARGO_TARGET_DIR:-$ROOT/target}/release/nmb"
DIST="$ROOT/dist"
APPDIR="$DIST/AppDir"
OUT="$DIST/nmb-x86_64.AppImage"

rm -rf "$APPDIR"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps"

install -Dm755 "$BIN" "$APPDIR/usr/bin/nmb"

cat > "$APPDIR/usr/share/applications/nmb.desktop" <<'EOF'
[Desktop Entry]
Name=NMB
Comment=Lightweight desktop music player
Exec=nmb
Icon=nmb
Terminal=false
Type=Application
Categories=AudioVideo;Audio;Player;
EOF

cat > "$APPDIR/usr/share/icons/hicolor/scalable/apps/nmb.svg" <<'EOF'
<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256">
  <rect width="256" height="256" rx="40" fill="#16151A"/>
  <path d="M112 68l88-18v106a30 30 0 1 1-18-27V88l-52 11v66a30 30 0 1 1-18-27V68z" fill="#E09A74"/>
</svg>
EOF

cp "$APPDIR/usr/share/applications/nmb.desktop" "$APPDIR/nmb.desktop"
cp "$APPDIR/usr/share/icons/hicolor/scalable/apps/nmb.svg" "$APPDIR/nmb.svg"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/nmb" "$@"
EOF
chmod +x "$APPDIR/AppRun"

if command -v appimagetool >/dev/null 2>&1; then
    ARCH="${ARCH:-x86_64}" appimagetool "$APPDIR" "$OUT"
elif command -v linuxdeploy >/dev/null 2>&1; then
    (cd "$DIST" && linuxdeploy --appdir "$APPDIR" --output appimage)
else
    cat >&2 <<'EOF'
appimagetool / linuxdeploy not found.

Download appimagetool-x86_64.AppImage from:
  https://github.com/AppImage/appimagetool/releases

Then either add it to PATH or run:
  chmod +x appimagetool-x86_64.AppImage
  ARCH=x86_64 ./appimagetool-x86_64.AppImage dist/AppDir dist/nmb-x86_64.AppImage
EOF
    exit 1
fi

if [ -f "$OUT" ]; then
    echo "AppImage: $OUT"
else
    echo "AppImage created in $DIST"
fi
