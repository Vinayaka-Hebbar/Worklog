#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "Build the Worklog app bundle on macOS." >&2
    exit 1
fi

if [[ $# -gt 1 ]]; then
    echo "Usage: bash scripts/package-macos.sh [aarch64-apple-darwin|x86_64-apple-darwin]" >&2
    exit 1
fi

target="${1:-}"
if [[ -z "$target" ]]; then
    case "$(uname -m)" in
        arm64) target="aarch64-apple-darwin" ;;
        x86_64) target="x86_64-apple-darwin" ;;
    esac
fi
case "$target" in
    aarch64-apple-darwin) arch="arm64" ;;
    x86_64-apple-darwin) arch="x86_64" ;;
    *) echo "Unsupported macOS target: $target" >&2; exit 1 ;;
esac

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
cargo build --release --locked --target "$target" --target-dir "$root/target"

package_id="$(cargo pkgid --locked)"
version="${package_id##*#}"
version="${version##*@}"
version="${version%%[-+]*}"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Could not read the Worklog version from Cargo." >&2
    exit 1
fi

binary="$root/target/$target/release/Worklog"
xcrun lipo "$binary" -verify_arch "$arch"
minimum_os="$(xcrun vtool -show-build "$binary" | awk '($1 == "minos" || $1 == "version") && !found { print $2; found = 1 }')"
if [[ -z "$minimum_os" ]]; then
    echo "Could not read the executable's macOS deployment target." >&2
    exit 1
fi

output="$root/target/macos/$target"
app="$output/Worklog.app"
plist="$app/Contents/Info.plist"
archive="$output/Worklog-macos-$arch.zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$binary" "$app/Contents/MacOS/Worklog"
install -m 644 "$root/assets/worklog.icns" "$app/Contents/Resources/worklog.icns"
install -m 644 "$root/assets/Info.plist" "$plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $version" "$plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$plist"
/usr/libexec/PlistBuddy -c "Add :LSMinimumSystemVersion string $minimum_os" "$plist"
plutil -lint "$plist"

codesign --force --sign - "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" "$archive"
unzip -tqq "$archive"
printf 'App: %s\nArchive: %s\n' "$app" "$archive"
