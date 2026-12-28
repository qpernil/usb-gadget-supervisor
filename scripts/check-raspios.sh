#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
test "$(uname -m)" = aarch64
work=$(mktemp -d "$RUNNER_TEMP/supervisor-check.XXXXXXXX")
mkdir "$work/root" "$work/packages"
tar -xzf target/usb-gadget-supervisor-arm64.tar.gz -C "$work/packages"
pkg="$work/packages/usb-gadget-supervisor-arm64"
(cd "$pkg" && sha256sum --check --quiet SHA256SUMS)
LC_ALL=C readelf -h "$pkg/usb-gadget-supervisor" | grep -E 'Machine:[[:space:]]+AArch64$'
sed "s|^ExecStart=[^ ]*|ExecStart=$pkg/usb-gadget-supervisor|" \
  "$pkg/systemd/usb-gadget-supervisor@.service" > "$work/usb-gadget-supervisor@.service"
systemd-analyze verify "$work/usb-gadget-supervisor@.service"
sudo python3 tests/device_mode.py "$pkg/usb-gadget-supervisor"

# Only the profile templates are needed for schema checks. No worker is installed.
git -C ../virtual-trezor archive HEAD profiles | tar -x -C "$work/packages"
cp tests/raspios-probe.toml "$work/packages/"

# Official Raspberry Pi OS Lite 64-bit (Trixie). Verify even on a cache hit.
image="$RUNNER_TEMP/raspios-lite-arm64.img.xz"
digest=32c714792587ada27dc9fb56fce9fe6f5232705d2321635ee6866078427e8e34
if [[ ! -f "$image" ]]; then
  curl --fail --show-error --location --retry 3 --output "$image" \
    https://downloads.raspberrypi.com/raspios_lite_arm64/images/raspios_lite_arm64-2026-12-24/2026-12-24-raspios-trixie-arm64-lite.img.xz
fi
printf '%s  %s\n' "$digest" "$image" | sha256sum -c -
xz -dc "$image" > "$work/pi.img"
start=$(partx -g -n 2 -o START "$work/pi.img")

# All mounts disappear with this namespace. Only /dev/null crosses into the
# test root. State, runtime files and the installed profile live in tmpfs.
sudo unshare --mount --pid --fork --net bash -eu -s -- "$work" "$start" <<'MOUNTS'
root="$1/root"
mount -t ext4 -o "loop,ro,noload,offset=$(($2 * 512))" "$1/pi.img" "$root"
mount --bind "$1/packages" "$root/mnt"
mount -o remount,bind,ro "$root/mnt"
mount -t proc proc "$root/proc"
for dir in dev run var/lib opt; do
  mount -t tmpfs -o mode=0755 tmpfs "$root/$dir"
done
touch "$root/dev/null"
mount --bind /dev/null "$root/dev/null"
chroot "$root" /bin/sh -eu <<'CHECK'
export LD_BIND_NOW=1 LC_ALL=C
cat /etc/os-release
getconf GNU_LIBC_VERSION
cd /mnt/usb-gadget-supervisor-arm64
test -x /usr/bin/systemctl
test -x /usr/lib/systemd/systemd
test -x /bin/kill
base=/opt/usb-gadget-supervisor
install -d -m 0755 "$base/profiles"
install -m 0755 usb-gadget-supervisor "$base/"
install -m 0644 systemd/usb-gadget-supervisor@.service "$base/"
install -m 0644 /mnt/raspios-probe.toml "$base/profiles/"
test -s /mnt/profiles/virtual-trezor.toml
test -s /mnt/profiles/virtual-trezor-safe3.toml
for profile in /mnt/profiles/virtual-trezor*.toml; do
  "$base/usb-gadget-supervisor" --check-profile --profile "$profile"
done
"$base/usb-gadget-supervisor" --profile raspios-probe
test "$(cat /var/lib/raspios-probe/result)" = ready
test ! -e /run/raspios-probe
echo "Pi OS Lite device-mode launch, credentials, FD 3 and cleanup passed."
CHECK
MOUNTS
