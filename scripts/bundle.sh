#!/bin/sh
# Build Codey.app from a release build: target/release/Codey.app.
#
#   scripts/bundle.sh            # build the bundle
#   scripts/bundle.sh --install  # also copy it to /Applications and link
#                                # `codey` on the PATH to the binary inside
#
# CODEY_APP_DIR (default /Applications) and CODEY_BIN_DIR (default
# ~/.cargo/bin) change where --install puts them.
set -eu
cd "$(dirname "$0")/.."

install=false
case "${1:-}" in
    --install) install=true ;;
    "") ;;
    *) echo "usage: $0 [--install]" >&2; exit 2 ;;
esac

. "$HOME/.cargo/env" 2>/dev/null || true
cargo build --release

app=target/release/Codey.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/codey "$app/Contents/MacOS/codey"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
sed "s/@VERSION@/$version/g" macos/Info.plist > "$app/Contents/Info.plist"
# The icon: every size macOS asks for, from the 1024-pixel source.
iconset=target/release/codey.iconset
rm -rf "$iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
    sips -z $size $size macos/icon.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double macos/icon.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/codey.icns"
# Ad hoc signature: enough for macOS to run a bundle built on this machine.
codesign --force --sign - "$app"
echo "built $app"

$install || exit 0

app_dir=${CODEY_APP_DIR:-/Applications}
bin_dir=${CODEY_BIN_DIR:-$HOME/.cargo/bin}
# The running app keeps the old binary. One that can restart in place
# (its Info.plist says so) is sent SIGUSR1 once the new bundle is in place:
# it becomes the new binary in the same process, keeping its terminals'
# shells. An older one is quit, so the next request starts the new one.
exe="$app_dir/Codey.app/Contents/MacOS/codey"
restart=false
if pgrep -qxf "$exe"; then
    if /usr/libexec/PlistBuddy -c 'Print :CodeyRestartsInPlace' "$app_dir/Codey.app/Contents/Info.plist" 2>/dev/null | grep -qx true; then
        restart=true
    else
        osascript -e 'tell application id "com.dooproductions.codey" to quit' >/dev/null 2>&1 || true
    fi
fi
rm -rf "$app_dir/Codey.app"
ditto "$app" "$app_dir/Codey.app"
# Register the codey:// scheme and document types with Launch Services.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app_dir/Codey.app"
mkdir -p "$bin_dir"
ln -sf "$app_dir/Codey.app/Contents/MacOS/codey" "$bin_dir/codey"
echo "installed $app_dir/Codey.app; $bin_dir/codey links to it"
if $restart && pkill -USR1 -xf "$exe"; then
    echo "restarted the running Codey into it; its terminals keep running"
fi
