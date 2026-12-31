#!/usr/bin/env bash
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

engine="$root/target/release/zhyn-voice-ime-engine"
cli="$root/target/release/zhyn-voice-ime"
settings="$root/gui/zhyn-voice-ime-settings.py"
component="$root/data/zhyn-voice-ime.xml"
desktop="$root/data/ibus-setup-zhyn-voice.desktop"
icon="$root/data/icons/zhyn-voice-ime.svg"
changelog="$root/packaging/debian/changelog"

if [[ ! -x "$engine" ]]; then
  echo "Engine binary not found: $engine" >&2
  echo "Build it first with Rust 1.87+ (for example cargo build --release)." >&2
  exit 1
fi
if [[ ! -x "$cli" ]]; then
  echo "CLI binary not found: $cli" >&2
  echo "Build it first with Rust 1.87+ (for example cargo build --release)." >&2
  exit 1
fi
if [[ ! -x "$settings" ]]; then
  echo "Preferences app not found or not executable: $settings" >&2
  exit 1
fi
if [[ ! -f "$component" ]]; then
  echo "IBus component descriptor not found: $component" >&2
  exit 1
fi
if [[ ! -f "$desktop" ]]; then
  echo "Preferences desktop file not found: $desktop" >&2
  exit 1
fi
if [[ ! -f "$icon" ]]; then
  echo "Application icon not found: $icon" >&2
  exit 1
fi
if ! command -v dpkg-deb >/dev/null 2>&1; then
  echo "dpkg-deb is required." >&2
  exit 1
fi

version="$(sed -n '1s/^[^ ]* (\([^)]*\)).*/\1/p' "$changelog")"
if [[ -z "$version" ]]; then
  echo "Could not parse the version from $changelog" >&2
  exit 1
fi
metadata_version="${version%-*}"
cargo_version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -n 1)"
component_version="$(sed -n 's:.*<version>\([^<]*\)</version>.*:\1:p' "$component" | head -n 1)"
man_version="$(sed -n '1s/.*"zhyn-voice-ime \([^"]*\)".*/\1/p' "$root/packaging/zhyn-voice-ime.1")"
settings_man_version="$(sed -n '1s/.*"zhyn-voice-ime \([^"]*\)".*/\1/p' "$root/packaging/zhyn-voice-ime-settings.1")"
cli_version="$("$cli" version 2>/dev/null | awk 'NR == 1 {print $2}')"
if [[ "$cargo_version" != "$metadata_version" ||
  "$component_version" != "$metadata_version" ||
  "$man_version" != "$metadata_version" ||
  "$settings_man_version" != "$metadata_version" ||
  "$cli_version" != "$metadata_version" ]]; then
  echo "Version metadata mismatch for package $version:" >&2
  echo "  Cargo.toml: $cargo_version" >&2
  echo "  component XML: $component_version" >&2
  echo "  zhyn-voice-ime(1): $man_version" >&2
  echo "  zhyn-voice-ime-settings(1): $settings_man_version" >&2
  echo "  CLI binary: $cli_version" >&2
  exit 1
fi
arch="$(dpkg --print-architecture)"

stage="$(mktemp -d "${TMPDIR:-/tmp}/zhyn-voice-ime-deb.XXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
chmod 755 "$stage"

install -Dm755 "$engine" "$stage/usr/libexec/zhyn-voice-ime-engine"
install -Dm755 "$cli" "$stage/usr/bin/zhyn-voice-ime"
install -Dm755 "$settings" "$stage/usr/bin/zhyn-voice-ime-settings"
install -Dm644 "$component" "$stage/usr/share/ibus/component/zhyn-voice-ime.xml"
install -Dm644 "$desktop" \
  "$stage/usr/share/applications/ibus-setup-zhyn-voice.desktop"
install -Dm644 "$icon" \
  "$stage/usr/share/icons/hicolor/scalable/apps/zhyn-voice-ime.svg"

docdir="$stage/usr/share/doc/zhyn-voice-ime"
install -Dm644 "$root/README.md" "$docdir/README.md"
install -Dm644 "$root/LICENSE" "$docdir/LICENSE"
for doc in "$root"/docs/*.md; do
  install -Dm644 "$doc" "$docdir/docs/$(basename "$doc")"
done
install -Dm644 "$root/packaging/debian/copyright" "$docdir/copyright"
install -Dm644 "$root/packaging/debian/README.Debian" "$docdir/README.Debian"
gzip -9nc "$root/packaging/debian/changelog" > "$docdir/changelog.Debian.gz"
chmod 644 "$docdir/changelog.Debian.gz"

install -Dm644 "$root/packaging/zhyn-voice-ime.1" \
  "$stage/usr/share/man/man1/zhyn-voice-ime.1"
gzip -9n "$stage/usr/share/man/man1/zhyn-voice-ime.1"
install -Dm644 "$root/packaging/zhyn-voice-ime-settings.1" \
  "$stage/usr/share/man/man1/zhyn-voice-ime-settings.1"
gzip -9n "$stage/usr/share/man/man1/zhyn-voice-ime-settings.1"

install -d "$stage/DEBIAN"
install -m755 "$root/packaging/debian/postinst" "$stage/DEBIAN/postinst"
install -m755 "$root/packaging/debian/postrm" "$stage/DEBIAN/postrm"

installed_size="$(du -sk "$stage/usr" | cut -f1)"
sed -e "s/@VERSION@/$version/g" \
    -e "s/@ARCH@/$arch/g" \
    -e "s/@INSTALLED_SIZE@/$installed_size/g" \
    "$root/packaging/debian/control.in" > "$stage/DEBIAN/control"
chmod 644 "$stage/DEBIAN/control"

(
  cd "$stage"
  find usr -type f -print0 | sort -z | xargs -0 md5sum
) > "$stage/DEBIAN/md5sums"
chmod 644 "$stage/DEBIAN/md5sums"

mkdir -p "$root/dist"
package="$root/dist/zhyn-voice-ime_${version}_${arch}.deb"
dpkg-deb --root-owner-group --build "$stage" "$package" >/dev/null

echo "Built: $package"
echo "Size:  $(du -h "$package" | cut -f1)"
sha256sum "$package"
