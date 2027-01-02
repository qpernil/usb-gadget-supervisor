# ARM64 supervisor binary

The low-memory Raspberry Pi targets `i2c-target-1` and `i2c-target-2` use
this release build for USB and device profiles, including managed BSC
targets. Hostnames are illustrative. Other lab hosts build locally.

## Build inputs

Cross-compiled on macOS for `aarch64-unknown-linux-gnu` with Rust and Cargo
1.101.0, Apple Clang 21, a Debian 13 ARM64 sysroot and Rust LLD from these
clean source revisions:

| Build input | Commit |
| --- | --- |
| `usb-gadget-supervisor` | `bf4cb263ac32f04e862074068b2cc6bb142049e1` |
| `raspberry-pi-i2c-target` | `95ea92deb23c30e97cdf5126362c201c2ccbf27b` |

The source commit's `Cargo.lock` records the dependency versions. The AArch64
PIE executable requires at most `GLIBC_2.39`, compatible with Raspberry Pi OS
Debian 13 using glibc 2.41.

Both targets have Cortex-A53 r0p4 cores with bit 8 clear in `REVIDR_EL1`.
The [supervisor build script](../../build.rs) passes
`-Wl,--fix-cortex-a53-843419` directly through the compiler driver to GNU ld
or LLD for `aarch64-unknown-linux-gnu`. The linker checks instruction
sequences against their final page offsets. A change in code layout can
change which sequences need patching.

## Rebuild and install

Use a capable build host. For a cross build, install the Rust target and
configure `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER` to use a compiler
driver with an ARM64 GNU/Linux sysroot and a linker supporting the workaround.
For a native ARM64 GNU/Linux build, omit `--target aarch64-unknown-linux-gnu`.

```sh
cargo build --release --locked --target aarch64-unknown-linux-gnu \
  --bin usb-gadget-supervisor
```

Publish the binary, checksum and build inputs together through the canonical
Mac repository. Update the target checkouts through Git and verify on each Pi
before [installation](../../README.md#installation).

```sh
(cd prebuilt/aarch64 && sha256sum -c SHA256SUMS)
```

Install the supervisor and matching systemd template. Keep worker binaries
and BSC artifacts under trusted system paths such as
`/opt/usb-gadget-supervisor`. The service hides home directories. Preserve
profile enablement and state, and restart only active profiles that need
the updated executable.
