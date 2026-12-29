# Raspberry Pi Validation

Hostnames and device/account identifiers below are illustrative; replace them with your own configured values.

This checklist is tested on both 64-bit Ubuntu and 64-bit Raspberry Pi OS.
It does not depend on a named deployment host or login account.

The USB checklist below applies to each USB profile on its target Pi kernel.
For `mode = "device"`, use the device-profile checks at the end.

## Sandbox validation without a USB controller

On a Raspberry Pi 3B+ with Linux `6.18.65+rpt-rpi-v8` and systemd 257.13,
`systemd-analyze verify` accepted both templates. With the same analyzer,
`systemd-analyze security --offline=yes` rated the unrestricted template
9.4 (UNSAFE) and the [sandboxed template](../systemd/usb-gadget-supervisor@.service)
5.5 (MEDIUM). This score measures the configured restrictions. USB behavior
requires separate tests.

The following checks passed with the template's sandbox directives applied
to transient services. The supervisor was the [ARM64 prebuilt](../prebuilt/aarch64/README.md)
from `7562838`. The tests used resource limits, a unique root-owned profile
and a disposable directory bind-mounted over `/var/lib` for isolation.
Verify a marker inside that mount **before** starting the supervisor.
`ReadWritePaths=/var/lib` alone exposes the host state directory.

- The process saw read-only `/etc`, `/usr` and `/opt`, masked home directories,
  writable `/run` and ConfigFS, and an active seccomp filter. Local
  `SOCK_SEQPACKET` traffic worked. IPv4 and IPv6 socket creation failed.
- In device mode the supervisor passed `/dev/null` on FD 3 to
  `/usr/bin/sleep` as `nobody`. The worker had no supplementary groups or
  effective capabilities, had `NoNewPrivs=1`, and shared the supervisor's
  mount namespace. Its state and runtime directories were mode `0700`.
  SIGHUP replaced only the worker. Restart replaced both processes and
  shutdown removed the runtime directory.
- A separate probe loaded `libcomposite`, created an unbound ConfigFS gadget
  and mounted FunctionFS with the supervisor's mount options. An unprivileged
  child saw the mount and could not read root-owned `ep0` (mode `0600`).
  Teardown removed the mount, gadget and temporary modules.

This board had no USB device controller and its kernel lacked
`CONFIG_USB_DUMMY_HCD`. The USB profile checks below still require a
gadget-capable target, including enumeration, traffic, reload, restart and
shutdown with both virtual devices.

## Preflight

```sh
/opt/usb-gadget-supervisor/usb-gadget-supervisor --check-profile \
  --profile /opt/usb-gadget-supervisor/profiles/virtual-yubikey.toml
ls /sys/class/udc
sudo systemctl stop usb-gadget-supervisor@virtual-yubikey.service
```

Confirm that no `g_*` gadget module or unrelated ConfigFS gadget owns the
controller. Preserve the device state directory unless the test explicitly
requires a factory reset.

## Start and enumerate

```sh
sudo systemctl start usb-gadget-supervisor@virtual-yubikey.service
systemctl --no-pager --full status \
  usb-gadget-supervisor@virtual-yubikey.service
journalctl -u usb-gadget-supervisor@virtual-yubikey.service -b --no-pager
cat /sys/class/udc/*/state
supervisor_pid=$(systemctl show -p MainPID --value usb-gadget-supervisor@virtual-yubikey.service)
sudo findmnt --task "$supervisor_pid" --types functionfs
```

With a data-capable cable attached, the selected UDC should reach
`configured`. For a factory Virtual YubiKey, confirm full-speed `1050:0406`, product
`YubiKey Gadget FIDO+CCID`, no USB serial string, FIDO HID as
interface 0, and CCID as interface 1.
For [Management re-enumeration](https://github.com/qpernil/virtual-yubikey/blob/main/docs/management.md#usb-re-enumeration),
use an isolated virtual key and record the initial USB mask. Disable both
FIDO protocols with a reboot request and check for CCID alone (`1050:0404`).
Enable FIDO2 alone and check for HID alone (`1050:0402`). Restore the initial
mask over HID. After each change confirm the same Management serial, fresh
endpoint handles, unchanged worker PID and rediscovery in Yubico Authenticator.
Capture `lsusb -v` and verify the device, configuration, interface, endpoint,
CCID, and HID descriptors against the worker's accepted CBOR personality in
`/run/usb-gadget-supervisor`.

Exercise host-level FIDO registration/assertion and CCID Management, PIV,
OpenPGP, YubiHSM Auth, and Issuer Security Domain operations, including
GlobalPlatform secure messaging. Use isolated virtual/test devices for
provisioning and reset workflows.
For Virtual Trezor, exercise enumeration and wallet commands with `trezorctl`
and Trezor Suite.

## Worker transport and activity checks

For Virtual YubiKey, exercise consecutive PIV key-generation and certificate
operations through Yubico Authenticator, including packet-aligned CCID commands.
The worker uses the CCID header's declared length rather than waiting for an OUT
ZLP, tolerates an optional OUT ZLP, and terminates packet-aligned IN responses.
Response writes run independently of command reception. See
[CCID framing](https://github.com/qpernil/virtual-yubikey/blob/main/docs/usb-gadget-architecture.md#functionfs-implement-a-usb-function-in-userspace).
Generating a normal PIV key replaces the key alone; provisioning software must
explicitly replace or delete a previously stored certificate.

For Virtual YubiHSM, use the explicitly selected virtual-device
[read-only USB Echo matrix](https://github.com/qpernil/pkcs11rs/blob/master/docs/connector.md#usb-echo-qualification)
to verify packet boundaries, exact-fit caller buffers, and a following command.
The native YubiHSM transport is not CCID; aligned OUT commands and IN replies
both carry ZLPs.

Where a display is installed, verify the worker's policy without introducing
command delays:

| Worker | Activity off gap | Minimum short-command on pulse | Sustained cadence | Background behavior |
| --- | --- | --- | --- | --- |
| Virtual YubiKey | 20 ms minimum; elapsed off time counts | 33.5 ms | 67 ms on / 33 ms off | Idle off; blocking touch waits and U2F polling use 384 ms on / 384 ms off |
| Virtual YubiHSM | 20 ms minimum; elapsed off time counts | 33.5 ms | 67 ms on / 33 ms off | Idle 1.5 s on / 1.5 s off; activity recovery starts with the full off phase |

Commands coalesce into the current indication without extending its minimum on
time or replaying queued pulses. After activity, an 8 ms off boundary precedes
background recovery. Renderer time counts toward all intervals; a slower display
limits the visible cadence. These are worker policies; the supervisor only
supplies display-resource capabilities.

For Virtual YubiKey, repeat the [browser FIDO checks](https://github.com/qpernil/virtual-yubikey/blob/main/docs/fido-browser-test.md)
with U2F and FIDO2 enabled separately. U2F samples the button once per eligible
poll and returns immediately; its blink phase survives retries and ends on a
successful presence-authorized operation or 768 ms without another poll. FIDO2
waits at most 30 seconds for touch, and HID cancellation ends that wait. Command
activity must not interrupt either presence indication.

## Resource boundary

Inspect the worker process and confirm:

- it runs as the configured non-root account;
- it has the control socket and expected direction-specific FunctionFS/HID FDs;
- it uses fixed descriptor 3 for control and has no descriptor-number or USB
  path environment variables;
- FunctionFS mounts and HID nodes have not been made worker-owned; and
- required I2C/SPI/GPIO access exists only through the configured pre-bind FDs.

## Reconfiguration and process recovery

While attached, send `SIGKILL` to only the worker. The same supervisor process
must:

1. detect worker exit or control EOF;
2. unbind the UDC promptly;
3. remove the old FunctionFS and ConfigFS objects;
4. start a fresh worker incarnation; and
5. re-enumerate without a systemd service restart.

Also verify:

- an initial empty `Configure` leaves the healthy worker running indefinitely
  with no gadget generation, and its first nonempty `Configure` attaches
  generation one;
- a valid worker reconfiguration quiesces the old endpoint generation,
  re-enumerates, and leaves the worker process alive;
- every replacement remains detached for at least 250 ms before the next UDC
  bind, while initial service startup has no artificial dwell;
- an empty `Configure` quiesces and removes the active generation without
  stopping the worker, remains detached indefinitely, and a later nonempty
  `Configure` binds without adding the replacement dwell;
- an invalid CBOR replacement receives `ConfigurationRejected` while the
  current USB generation continues serving;
- firmware `usbReconnect()` uses the live-worker reconfiguration path;
- stopping the service produces a host-visible disconnect and final teardown;
- a second supervisor fails on the global UDC lifecycle lock;
- malformed descriptors and wrong FD counts fail before exposure; and
- repeated stop/start and worker-crash cycles leave no stale gadget tree or
  FunctionFS mount.

## Host power management

With the Pi independently powered, suspend and resume the attached host. The
worker PID and USB generation must remain unchanged, endpoint traffic must
continue after wake, and the log must show `SUSPEND`/`RESUME` or the valid
reset-like `SUSPEND`/`DISABLE`/`ENABLE` sequence. Unplug/replug while the Pi
stays powered and confirm `DISABLE` followed by fresh enumeration. If the host
also supplies the Pi's only power, repeat only after accepting that VBUS loss
will cold-boot the Pi rather than produce a software lifecycle event.

## Device profiles

The generic privileged integration test uses `/dev/null` and requires no USB
or I2C hardware:

```sh
sudo python3 tests/device_mode.py target/release/usb-gadget-supervisor
```

It checks inherited FD 3, non-root credentials with no supplementary groups,
`no_new_privs`, private state directories, root-owned profile permissions,
symlink rejection, worker failure, graceful stop, and supervisor parent death.

The hardware launch path is also exercised with `virtual-yubihsm-i2c` on two
Pi 3B+ targets, `i2c-target-1` and `i2c-target-2` (1 GiB RAM each). Each worker runs as the configured unprivileged user and continues serving through FD 3
while `/dev/bsc-target0` is root-owned mode `0600`. SIGHUP stops the worker, unloads the BSC resource, reloads the profile, and
starts its replacement. Stopping the supervisor stops the worker and closes FD
3 before unloading the module and overlay. Protocol qualification is documented
in the [HSM hardware validation](https://github.com/qpernil/virtual-yubihsm/blob/main/docs/i2c.md#hardware-validation).
