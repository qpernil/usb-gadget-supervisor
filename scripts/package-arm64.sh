#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

name=usb-gadget-supervisor-arm64
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
dest="$stage/$name"
mkdir -p "$dest/systemd" "$dest/docs"
install -m 0755 target/release/usb-gadget-supervisor "$dest/"
cp systemd/usb-gadget-supervisor@.service "$dest/systemd/"
cp LICENSE-MIT LICENSE-APACHE README.md "$dest/"
cp docs/{profile-format,raspberry-pi-validation}.md "$dest/docs/"
for repo in usb-gadget-supervisor raspberry-pi-i2c-target display-backends; do
  revision=$(git -C "../$repo" rev-parse HEAD)
  printf 'https://github.com/qpernil/%s/tree/%s\n' "$repo" "$revision"
done > "$dest/SOURCES"
(
  cd "$dest"
  sha256sum usb-gadget-supervisor systemd/*.service docs/*.md LICENSE-* README.md SOURCES > SHA256SUMS
)
tar -czf "target/$name.tar.gz" -C "$stage" "$name"
