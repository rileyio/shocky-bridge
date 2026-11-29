#!/bin/sh
# Package a built release binary as an AppImage.
#
#   packaging/appimage.sh [BINARY] [OUTPUT]
#
# The binary defaults to target/bookworm/release/shocky-bridge, which is what
# the container build in docs/packaging.md produces; the output defaults to
# target/appimage/shocky-bridge-<version>-x86_64.AppImage.
#
# appimagetool must be on PATH, or named by APPIMAGETOOL.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(dirname "$here")

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)
binary=${1:-$root/target/bookworm/release/shocky-bridge}
output=${2:-$root/target/appimage/shocky-bridge-$version-x86_64.AppImage}
tool=${APPIMAGETOOL:-appimagetool}

if [ ! -f "$binary" ]; then
    echo "no binary at $binary; build it first (docs/packaging.md)" >&2
    exit 1
fi
if ! command -v "$tool" >/dev/null 2>&1; then
    echo "appimagetool not found; set APPIMAGETOOL or fetch it from" >&2
    echo "https://github.com/AppImage/appimagetool/releases (continuous)" >&2
    exit 1
fi

appdir=$root/target/appimage/AppDir
rm -rf "$appdir"

install -Dm755 "$binary" "$appdir/usr/bin/shocky-bridge"
install -Dm644 "$here/shocky-bridge.desktop" "$appdir/usr/share/applications/shocky-bridge.desktop"
install -Dm644 "$here/shocky-bridge.png" "$appdir/usr/share/icons/hicolor/256x256/apps/shocky-bridge.png"
install -Dm644 "$here/shocky-bridge.svg" "$appdir/usr/share/icons/hicolor/scalable/apps/shocky-bridge.svg"

# The AppImage runtime looks for these at the AppDir root.
install -m644 "$here/shocky-bridge.desktop" "$appdir/shocky-bridge.desktop"
install -m644 "$here/shocky-bridge.png" "$appdir/shocky-bridge.png"
ln -s shocky-bridge.png "$appdir/.DirIcon"

cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
exec "$APPDIR/usr/bin/shocky-bridge" "$@"
RUN
chmod 755 "$appdir/AppRun"

mkdir -p "$(dirname "$output")"
ARCH=x86_64 VERSION="$version" APPIMAGE_EXTRACT_AND_RUN=1 \
    "$tool" --no-appstream "$appdir" "$output"

sha256sum "$output"
