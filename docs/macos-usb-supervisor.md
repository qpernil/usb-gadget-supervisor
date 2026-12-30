# Native USB Device Emulation on macOS

**Design proposal.** The goal is to run an unmodified host application and a
software USB device on the same Mac, without a physical device or Raspberry Pi.
The first acceptance test is for Yubico Authenticator to discover one Virtual
YubiKey, use both its FIDO and smart-card interfaces, and rediscover it after
a configuration change.

The [Linux supervisor](architecture.md) presents devices to an external host
through a physical USB device controller (UDC). The [worker harness](worker-harness.md)
runs real workers on macOS and Linux with a test acting as the host. It creates
no system USB device. Native macOS enumeration and application compatibility
remain unverified and depend on [Apple authorization](#apple-entitlement-request).

## Architecture

Add a separate `macos-usb-supervisor` executable in this repository. Keep the
Linux executable and its privilege model intact. Both supervisors would consume
the same worker-owned USB personalities and [version 1 control records](worker-protocol.md).

```text
Linux, implemented
External host <-> physical UDC / FunctionFS <-> worker endpoint files
                         ^                            ^
               Linux supervisor <----- FD 3 ----------+

macOS, proposed
Host applications (Authenticator, YubiHSM Connector, Trezor Suite)
      |
macOS USB stack and class drivers
      |
IOUSBHostControllerInterface
      |
macos-usb-supervisor
      +-- port 1 <-> FD 3 + endpoint sockets <-> Virtual YubiKey
      +-- port 2 <-> FD 3 + endpoint sockets <-> Virtual YubiHSM
      +-- port 3 <-> FD 3 + endpoint sockets <-> Virtual Trezor
```

Start with one port. Each additional port would have an independent worker
process, control socket, USB generation, endpoint queues, input devices and
private state directory. FD 3 is local to each worker. Give each instance a
distinct, persistent test identity. Removing or restarting one worker must
leave the others attached. Test concurrent devices separately from the
single-device case, including two instances with the same product ID.

### Controller and worker responsibilities

Use Apple's [IOUSBHostControllerInterface](https://developer.apple.com/documentation/iousbhost/iousbhostcontrollerinterface)
to present a user-space controller to macOS. A small native adapter would own
the framework objects and buffer lifetimes. The supervisor would use the
controller, port, device and endpoint state machines to handle commands,
signal port changes and service endpoint doorbells. Device protocols and
credential state stay in the worker.

1. **Launch.** Reuse the harness's macOS Unix datagram transport, record
   codec and `SCM_RIGHTS` descriptor passing. Send `InitialResources` on FD 3.
   Provide explicit simulated inputs and a display where required. Keep state
   across launches independently of the harness's temporary test directories.
2. **Attach.** Validate the worker's `Configure` CBOR `UsbPersonality` against
   the supported USB features and local policy. Build descriptors and endpoint
   mappings from it. Pass fresh worker handles in `UsbEndpoints` and wait for
   `Serving` before advertising a connection. Report binding and configuration
   changes through `UsbBusEvent`. Enable data transfers only when configured.
3. **Enumerate.** Implement the standard control operations normally supplied
   by the Linux gadget stack, including descriptor reads, addressing and
   configuration selection. Preserve interface numbers, strings and optional
   descriptors. Forward delegated setup packets and OUT data on endpoint zero
   via `UsbControlRequest`. Match `UsbControlResponse` by generation and request
   ID, honor stalls and acknowledgments, and limit IN replies to `wLength`.
4. **Transfer.** For an active endpoint, move host OUT bytes to the worker
   and satisfy host IN requests from worker output. Respect host buffer limits,
   packet sizes, short transfers and zero-length packets (ZLPs). Keep bounded,
   ordered queues per endpoint and report actual byte counts and errors to
   macOS. A pending IN read must leave OUT and controller commands serviceable.
5. **Cancel.** Invalidate superseded control requests. On disable, cancel
   pending I/O and retire the activation before accepting another `Enable`.
   A late callback must never access a retired buffer or complete a transfer
   on a later activation. Suspend and resume retain the same configuration
   and generation. See the [lifecycle contract](usb-lifecycle.md).

### Re-enumeration and transfer completion

The Rust workers use the framed endpoint sockets in `usb-gadget-worker-io`.
A successful datagram write means the kernel accepted the data. The host may
still be waiting for its reply when the worker requests replacement on FD 3.
Preserve ordering across the separate control and endpoint sockets. Prototype
a completion acknowledgment in the portable endpoint adapter so that an IN
write can wait for host completion or cancellation. Bound waits and cancel
them on removal or host failure. The harness's raw datagram mode for direct
I/O also needs explicit cancellation and completion handling.

Validate a replacement before disturbing the live device. Send
`ConfigurationRejected` for an invalid request. For a valid replacement,
finish the triggering reply, report a port disconnect, cancel outstanding I/O,
exchange `Quiesce` and `Quiesced`, and discard the old handles. Reattach the
same worker with a fresh generation after `Serving`. Start with the Linux
minimum disconnect interval of 250 ms and measure macOS removal and discovery.
An empty `Configure` leaves the port disconnected until a new personality arrives.

## Device compatibility and validation

| Device | Reuse and remaining work | Host acceptance test |
| --- | --- | --- |
| [Virtual YubiKey](https://github.com/qpernil/virtual-yubikey) | The Rust worker runs in the macOS harness. Map FIDO HID interrupt and CCID bulk and interrupt traffic. Provide explicit touch input. | Verify HID and PC/SC discovery, then use unmodified Yubico Authenticator and `ykman` to read the same serial, exercise OATH and PIV with test data, and check browser WebAuthn separately. |
| [Virtual YubiHSM](https://github.com/qpernil/virtual-yubihsm) | The Rust worker runs in the macOS harness. Preserve vendor-specific bulk framing and packet-aligned ZLPs. | Use the USB path through YubiHSM Connector and a client to query device info and open a test session. Check aligned responses, disconnect and session cleanup. |
| [Virtual Trezor](https://github.com/qpernil/virtual-trezor) | The desktop emulators build on macOS. Port the Linux workers' control transport, direct endpoint I/O, cancellation, timers, display and buttons. Preserve firmware-derived vendor, HID and WebUSB descriptors where present. | Start with Trezor One feature queries and multi-packet pings via `trezorctl`. Check confirmation UI, reconnect and Suite discovery for One and Safe 3 separately. Existing firmware-integrity restrictions still apply. |

For [YubiKey re-enumeration](https://github.com/qpernil/virtual-yubikey/blob/main/docs/management.md#usb-re-enumeration),
start with HID and CCID (`1050:0406`). Request a Management reboot over the
interface being removed. Confirm the reply arrives before disconnect, reopen
by serial with HID only (`0402`) or CCID only (`0404`), then restore both.
Check that a write without reboot leaves the live descriptors intact. Also
test rejection, host sleep, unplug with pending transfers and worker failure.

## Security and scope

Only the controller executable would carry the entitlement. Restrict it to
explicitly selected local workers and allowed personalities. Validate descriptor
sizes and endpoint resources before attachment. Keep the controller local
and require deliberate user input for presence and confirmation.

The macOS bridge would have access to sensitive transfer buffers.
Keep payloads, PINs, credentials and wallet data out of logs. Use disposable
test secrets and clearly identify virtual instances in the launcher. Software
devices lack hardware protection. Isolate tests from physical authenticators
and verify serials before making changes. Review vendor ID, product ID and
branding permissions before distribution.

## Implementation sequence

1. Obtain authorization and verify a signed, single-port prototype can attach
   and remove a minimal device. Check the USB registry and driver matching.
2. Connect one real worker. Verify control requests, interrupt and bulk I/O,
   completion ordering, cancellation and re-enumeration with Virtual YubiKey.
3. Run the host tests above. Add Virtual YubiHSM, then port the Trezor workers.
   Record macOS, driver and application versions with the results.
4. Exercise simultaneous ports, repeated reconnects, resource limits and crash
   isolation. Qualify Developer ID distribution separately if Apple permits it.

## Apple entitlement request

**Draft only.** The macOS SDK's `IOUSBHostControllerInterface.h` requires
`com.apple.developer.usb.host-controller-interface`. [Apple Developer Technical
Support](https://developer.apple.com/forums/thread/802495) describes a managed
entitlement requested through [Feedback Assistant](https://feedbackassistant.apple.com/).
Use the USB host controller request route, distinct from DriverKit USB access.

1. Choose **macOS** → **USB** → **Other Bug**. If that feedback type is missing,
   a developer in the same thread reported using **Incorrect/Unexpected Behavior**.
2. Use the first line below as the descriptive title. Paste the remainder into
   the issue description. Replace the [Team ID](https://developer.apple.com/help/glossary/team-id/)
   placeholder privately and add any relevant company or product links.
3. Retain the feedback ID for follow-up. Confirm the approved signing and
   distribution scope with Apple. Verify the entitlement in both the provisioning
   profile and signed executable before testing. See Apple's
   [managed capability guidance](https://developer.apple.com/help/account/reference/provisioning-with-managed-capabilities/).

### Application text

```text
Request for Entitlement - com.apple.developer.usb.host-controller-interface

Team ID
<YOUR TEAM ID>

Product overview

I am developing an open-source USB device emulation framework for local
software development, interoperability testing and automated regression
testing on macOS. The goal is to test existing applications and system
integrations without dedicated peripheral hardware.

The Linux implementation uses ConfigFS, FunctionFS and a physical USB device
controller. A generic supervisor launches independent, unprivileged device
workers. The authentication key and HSM workers already run on macOS in a
process test harness. That harness cannot expose a USB device to macOS.

Technical justification

I am requesting access to IOUSBHostControllerInterface to implement a
user-space USB host controller that presents synthetic peripherals to the
native macOS USB stack. The first device is a composite authentication test
device with FIDO HID and CCID smart-card interfaces. I want to test discovery
and operation with unmodified applications such as Yubico Authenticator,
including FIDO2, WebAuthn, PIV, OATH and OpenPGP workflows.

Application-level mocks cannot exercise system USB enumeration, composite
interface association, driver matching, endpoint transfers or removal and
rediscovery after a device changes its interface configuration. The proposed
controller would let us test these behaviors on one Mac with the device
implementations used on external Linux USB gadget hardware. Further test
devices include a USB HSM and a hardware wallet emulator.

Security and intended use

The controller would run locally with explicitly configured virtual devices
and isolated test credentials. Only the controller process would hold the
entitlement. The workers would implement the device protocols. These software
test devices do not provide the security guarantees of physical hardware.

Requested authorization

Please authorize com.apple.developer.usb.host-controller-interface for
macOS development and Developer ID distribution of the controller executable.

Supporting material

https://github.com/qpernil/usb-gadget-supervisor
https://github.com/qpernil/usb-gadget-supervisor/blob/main/docs/macos-usb-supervisor.md
https://github.com/qpernil/usb-gadget-supervisor/blob/main/docs/worker-harness.md
https://github.com/qpernil/virtual-yubikey/blob/main/docs/usb-gadget-architecture.md
https://github.com/qpernil/virtual-yubikey
https://github.com/qpernil/virtual-yubihsm
https://github.com/qpernil/virtual-trezor
```
