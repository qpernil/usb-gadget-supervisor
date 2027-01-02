fn main() {
    // The Pi targets use Cortex-A53 r0p4. Only the linker knows the final page layout.
    if std::env::var("TARGET").as_deref() == Ok("aarch64-unknown-linux-gnu") {
        println!("cargo::rustc-link-arg-bin=usb-gadget-supervisor=-Wl,--fix-cortex-a53-843419");
    }
}
