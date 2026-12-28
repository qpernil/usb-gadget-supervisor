//! Compatible worker APIs selected at build time.
#![cfg(unix)]

pub mod options;
mod wire;
pub use wire::{
    HandleKind, MAX_TRANSFER_LENGTH, event, initialize, receive_transfer, send_transfer,
};

/// The actual Linux APIs; production worker builds use these directly.
#[cfg(target_os = "linux")]
pub mod linux {
    pub use display_backends as display;
    pub use gpiocdev_uapi as gpio;
    pub use std::fs::File;
}

#[cfg(any(not(target_os = "linux"), feature = "simulated", test))]
pub mod simulated;

#[cfg(all(target_os = "linux", not(feature = "simulated")))]
pub use linux::{File, display, gpio};
#[cfg(any(not(target_os = "linux"), feature = "simulated"))]
pub use simulated::{File, display, gpio};

#[cfg(test)]
mod tests;

use std::io::{self, Read};

/// Sample the logical level of a single GPIO input.
pub fn read_pressed(lines: &File) -> io::Result<bool> {
    let mut values = gpio::v2::LineValues { bits: 0, mask: 1 };
    gpio::v2::get_line_values(lines, &mut values)
        .map_err(|error| io::Error::other(format!("read button level: {error}")))?;
    values
        .get(0)
        .ok_or_else(|| io::Error::other("button level was not returned"))
}

/// Consume outstanding GPIO v2 edge events, then sample the current level.
/// A release during quiescence must not leave the device detached.
pub fn reconnect_pressed(lines: &mut File) -> io::Result<bool> {
    let mut event = [0u8; 48];
    loop {
        match lines.read(&mut event) {
            Ok(48) => {}
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "reconnect button closed",
                ));
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "partial GPIO edge event",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return read_pressed(lines),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}
