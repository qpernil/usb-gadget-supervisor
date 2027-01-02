# USB Gadget Supervisor

Hostnames and device/account identifiers below are illustrative; replace them with your own configured values.

[![CI](https://github.com/qpernil/usb-gadget-supervisor/actions/workflows/ci.yml/badge.svg)](https://github.com/qpernil/usb-gadget-supervisor/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Status: alpha](https://img.shields.io/badge/status-alpha-orange.svg)](#status)

`usb-gadget-supervisor` is a privilege-separated Linux service for running
unprivileged device workers. Its primary use is protocol-compatible USB
devices on a USB Device Controller (UDC), especially on Raspberry Pi 4 and
Raspberry Pi 5. Device mode also supports typed local resources such as the
Raspberry Pi 3/4 BSC I2C target.

Deployment is tested on both 64-bit Ubuntu and 64-bit Raspberry Pi OS. On
either system, the normal board-specific prerequisite is to enable DWC2 in
peripheral mode; the supervisor then uses the resulting UDC through ConfigFS
and FunctionFS.

The supervisor owns only privileged Linux mechanics: ConfigFS, FunctionFS
mounts, UDC binding, typed device resources, process credentials, lifecycle,
and cleanup. Device behavior belongs to separate unprivileged workers such as
`virtual-yubikey`, `virtual-trezor`, and `virtual-yubihsm`.

The goal is a deliberately small privileged boundary: the supervisor performs
the Linux operations that require root, while each device implementation stays
in its own independently testable process.

A profile can select `mode = "device"` to run an ordinary executable with one
plain or supervisor-managed character device inherited as FD 3, using the same
authorization and credential drop without USB setup. Both modes accept an
installed profile name:

```sh
sudo /opt/usb-gadget-supervisor/usb-gadget-supervisor --profile virtual-yubihsm-i2c
```

See [profile modes](docs/profile-format.md#selecting-a-profile-and-mode).

## Architecture

```text
                         USB-C device port
                                |
                     usb-gadget-supervisor
                (small, generic, privileged process)
                                |
                +---------------+---------------+
                |               |               |
        virtual-yubikey  virtual-trezor   virtual-yubihsm
          Rust worker      C worker       Rust/C worker
```

Only one profile can own a Raspberry Pi 4/5 UDC at a time. Switching profiles
is an intentional USB disconnect followed by re-enumeration with a different
device identity. Combining unrelated devices behind one composite VID/PID is
not a compatibility goal.

A worker publishes its typed USB personality as CBOR. The supervisor validates
it, projects it into ConfigFS and FunctionFS, retains `ep0`, and passes the
opened FunctionFS data endpoints directly to the worker. It forwards
control/lifecycle events but stays out of the packet path. Typed Microsoft OS
1.0/WinUSB and WebUSB declarations travel in the same object.

## Worker process tests

The separate [`usb-gadget-harness`](crates/usb-gadget-harness) crate launches
real worker executables on macOS and Linux with the normal FD 3 control channel,
named initial resources, and fresh endpoint handles. It is a test provider;
the privileged supervisor and physical USB gadget setup remain Linux-only.
The harness contains no device protocol implementation. Device repositories
own their request/response scenarios and run them in both operating systems' CI.

Workers use the same command and control protocol with either provider.
Production Linux links the real I/O APIs. A build feature selects compatible
fake APIs for Linux process tests; macOS uses those compatible APIs. There is
no runtime backend selection, worker-mode flag, or authentication bypass.
Embedded devices continue to use their cores directly.

See [the harness API and limits](docs/worker-harness.md).

## Project boundaries

| Project | Responsibility |
| --- | --- |
| `usb-gadget-supervisor` | CBOR USB schema/discovery helper, ConfigFS, FunctionFS, typed local-resource ownership, privilege dropping, bind/unbind/reconfiguration, cleanup |
| [`virtual-yubikey`](https://github.com/qpernil/virtual-yubikey) | Native YubiKey personality publisher, FIDO HID, CCID, Management, U2F/FIDO2, PIV, OpenPGP, YubiHSM Auth, Issuer Security Domain, shared SCP03/SCP11 secure messaging, display, touch, and shared applet storage |
| [`virtual-trezor`](https://github.com/qpernil/virtual-trezor) | Upstream firmware build and descriptor discovery, Pi HAL, OLED/buttons, state |
| `virtual-yubihsm` | YubiHSM protocol, sessions, objects, capabilities, audit, state |

## Design principles

- The privileged process contains no cryptographic keys or device-protocol
  implementation.
- Workers run as an explicitly selected non-root account with no path back to
  root.
- Root-owned profiles declare only the worker and privileged local resources;
  the worker remains the source of truth for USB identity and descriptors.
- Workers communicate lifecycle and control state over a small versioned local
  channel. Data packets use transferred FunctionFS endpoint capabilities;
  the supervisor never receives their device protocol.
- Invalid replacement USB configuration is rejected before the serving
  generation is disturbed.
- A worker crash causes UDC unbind before teardown and process restart.
- Every replacement keeps the UDC detached for at least 250 ms before rebind;
  initial attachment has no artificial delay.
- An empty worker configuration explicitly removes the USB generation and
  remains detached until that worker publishes a nonempty personality.
- An initial empty configuration declares a healthy, intentionally absent USB
  device and lets the worker publish generation one later.
- `systemctl reload` requests the same clean incarnation rebuild without
  restarting the supervisor process.
- The supervisor does not pretend that one UDC can expose multiple independent
  USB device identities simultaneously.
- Software-backed devices are compatibility and development tools, not
  substitutes for tamper-resistant hardware.

Reload a running instance through its unit so systemd executes the template's
`ExecReload` action and signals only the supervisor main process:

```sh
sudo systemctl reload usb-gadget-supervisor@virtual-trezor-st7789.service
```

Do not substitute plain `systemctl kill -s HUP`: its default target is the
unit cgroup, so it can signal the worker as well as the supervisor. The
supervisor's SIGHUP path intentionally keeps its own PID, retires the old USB
generation and worker cleanly, reloads the profile, and creates a fresh
generation.

## Scope

The supervisor:

- load one strictly validated, root-owned device profile;
- create and tear down ConfigFS gadgets and FunctionFS mounts;
- open declared local character devices and claim exact GPIO line groups before
  dropping privileges;
- start one worker with the control socket and inherited local resources;
- drop the worker to a configured unprivileged account;
- validate the worker's CBOR USB personality, build FunctionFS, transfer its
  data endpoints, and bind only after the worker reports readiness; and
- unbind immediately if the worker exits or violates the control protocol.

It will not implement FIDO, CCID, Trezor, YubiHSM, cryptography, key storage, or
device UI. Those concerns stay in the worker repositories.

## Download for 64-bit Raspberry Pi OS

Download `usb-gadget-supervisor-arm64.tar.gz` from a trusted
[CI run on main](https://github.com/qpernil/usb-gadget-supervisor/actions/workflows/ci.yml?query=branch%3Amain)
within 90 days. The archive contains the Linux release executable, matching
systemd template, licenses, profile documentation and exact source revisions
in `SOURCES`. Verify it in a clean directory before installing.

```sh
tar -xzf usb-gadget-supervisor-arm64.tar.gz
cd usb-gadget-supervisor-arm64
sha256sum --check --quiet SHA256SUMS
```

Continue with [installation](#installation) from that directory. For Virtual
Trezor, download the [worker archive and profiles](https://github.com/qpernil/virtual-trezor/blob/main/docs/deployment.md#download-an-arm64-worker)
for the desired model. These packages require no compilation on the Pi.
They do not include board configuration, user accounts or optional BSC
kernel modules. The Virtual Trezor USB profiles do not require those modules.

CI checks the extracted supervisor on the official 64-bit Raspberry Pi OS
Lite (Debian 13) filesystem using the ARM64 runner's kernel. It validates
the Virtual Trezor profile templates and launches an unprivileged test
worker in device mode with `/dev/null` on FD 3. This exercises privilege
dropping, descriptor inheritance and cleanup. USB mode uses a control socket
on FD 3 and requires the [hardware checks](docs/raspberry-pi-validation.md).

## Build from source

Rust 1.95 or later is required. The binary is Linux-only, while profile and
wire-format tests, the separate worker I/O compatibility library, and the separate
`usb-gadget-harness` crate also run on macOS. Keep
`usb-gadget-supervisor`, `raspberry-pi-i2c-target`, and `display-backends`
as sibling checkouts; the
supervisor uses the target repository's lifecycle library through a sibling
path dependency:

```sh
cargo build --release --locked
cargo test --locked --workspace
```

For `aarch64-unknown-linux-gnu`, [build.rs](build.rs) passes
`-Wl,--fix-cortex-a53-843419` to the supervisor's final link. This covers
both native and cross builds for the Pi 3 without requiring global
`RUSTFLAGS`. Other targets and workspace binaries are unaffected.

The memory-constrained lab hosts `i2c-target-1` and `i2c-target-2` use the
[checksummed ARM64 prebuilt](prebuilt/aarch64/README.md). Build it on
`build-host` or cross-compile on the Mac, then publish it through the
canonical Mac repository. On those Pis, verify the checksum and substitute
`prebuilt/aarch64/usb-gadget-supervisor` for `./usb-gadget-supervisor` below.
Other lab hosts build locally.

## Installation

Run these commands from the verified archive directory or the source tree.
For a source build, replace `./usb-gadget-supervisor` with
`target/release/usb-gadget-supervisor`. Keep the executable and systemd
template in a root-owned directory.

```sh
sudo install -d -o root -g root -m 0755 \
  /opt/usb-gadget-supervisor/profiles
sudo install -o root -g root -m 0755 \
  ./usb-gadget-supervisor \
  /opt/usb-gadget-supervisor/usb-gadget-supervisor
sudo install -o root -g root -m 0644 \
  systemd/usb-gadget-supervisor@.service \
  /opt/usb-gadget-supervisor/usb-gadget-supervisor@.service
sudo systemctl link \
  /opt/usb-gadget-supervisor/usb-gadget-supervisor@.service
sudo systemctl daemon-reload
```

The template retries a failed profile up to five times within one minute. A
persistent startup error then leaves the unit failed instead of creating an
unbounded restart loop. After correcting the cause, restart the unit normally;
use `systemctl reset-failed` first if systemd still reports the start limit.

Install each worker executable in a root-owned directory such as
`/opt/usb-gadget-supervisor`. Set its absolute installed path in the
root-owned profile. Every parent of the executable and profile must be
root-owned, free of symlinks and protected against group and other writes.
The service hides home directories. A profile pointing into a developer
checkout usually fails these checks.

For example, from the extracted Trezor One worker directory or the
`virtual-trezor` checkout, configure the profile for the installed worker.

```sh
cp profiles/virtual-trezor.toml /tmp/virtual-trezor.toml
editor /tmp/virtual-trezor.toml
sudo install -o root -g root -m 0644 \
  /tmp/virtual-trezor.toml \
  /opt/usb-gadget-supervisor/profiles/virtual-trezor.toml
sudo /opt/usb-gadget-supervisor/usb-gadget-supervisor --check-profile \
  --profile /opt/usb-gadget-supervisor/profiles/virtual-trezor.toml
sudo systemctl enable --now \
  usb-gadget-supervisor@virtual-trezor.service
```

Set `worker.command` and `worker.run_as` in the local profile for that host.
On updates, install the rebuilt executable at the same trusted path and
restart the service. Reinstall the profile when it changes. One UDC can
expose only one identity, so stop the active profile before starting another.

The worker file may be owned by root or by `run_as`. It may also be writable by
the `run_as` primary group, which accommodates a normal collaborative build
umask. Set-ID, world-writable, and unrelated-group-writable workers are
rejected. This does not cross the root boundary because the worker is executed
only after the supervisor has dropped to that identity.

The same profile can be run manually after stopping its service:

```sh
sudo /opt/usb-gadget-supervisor/usb-gadget-supervisor \
  --profile /opt/usb-gadget-supervisor/profiles/virtual-yubikey.toml
```

All launch settings come from the root-owned profile. Its optional top-level
`udc = "fe980000.usb"` selects an exact controller; omitting it selects the first
sorted entry in `/sys/class/udc`. There are no command-line launch overrides.

Profiles can be schema-checked without root or USB hardware:

```sh
/opt/usb-gadget-supervisor/usb-gadget-supervisor \
  --check-profile --profile /absolute/path/to/profile.toml
```

The selected worker receives a private `AF_UNIX/SOCK_SEQPACKET` control socket,
state/runtime directory paths, generation-scoped FunctionFS endpoint files
transferred with `SCM_RIGHTS`, and any profile-approved local-hardware file
descriptors. FunctionFS paths are never exposed to the worker. This lets
I2C and GPIO device nodes remain root-only while display and button semantics
stay entirely inside the device worker. See the
[worker protocol](docs/worker-protocol.md) for the exact contract.

## Documents

- [Architecture](docs/architecture.md)
- [Native USB Device Emulation on macOS (proposal)](docs/macos-usb-supervisor.md)
- [Worker protocol](docs/worker-protocol.md)
- [USB lifecycle and host sleep](docs/usb-lifecycle.md)
- [Profile format](docs/profile-format.md)
- [Trezor One worker](docs/trezor-one.md)
- [Raspberry Pi validation](docs/raspberry-pi-validation.md)

## Status

The supervisor, Virtual Trezor, and Virtual YubiKey implement the version-1
generation protocol. Trezor's legacy firmware answers real control requests
through the shared discovery parser; Virtual YubiKey constructs the same typed
object natively. Their resulting CBOR personalities drive ConfigFS and
FunctionFS, and both workers use transferred endpoint files directly. Unit
tests and Raspberry Pi hardware validation pass; run the checklist for each
new profile or target kernel before treating it as deployable.

## Contributing

This project is currently alpha quality. Design reviews, Linux USB gadget
experience, and Raspberry Pi hardware reports are welcome. Please read
[CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

Security-sensitive reports should follow [SECURITY.md](SECURITY.md).

## License

Licensed under either the [MIT License](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.
