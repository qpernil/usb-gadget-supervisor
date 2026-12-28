//! Arguments common to USB workers using the display HAT.
use crate::display::Backend;
use std::{io, time::Duration};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayKind {
    St7789Spi,
    Sh1106Spi,
    Sh1106I2c,
}

impl DisplayKind {
    pub const fn backend(self) -> Backend {
        match self {
            Self::St7789Spi => Backend::St7789Spi,
            Self::Sh1106Spi => Backend::Sh1106Spi,
            Self::Sh1106I2c => Backend::Sh1106I2c,
        }
    }

    pub fn name(self) -> &'static str {
        self.backend().name()
    }

    fn parse(value: &str) -> io::Result<Self> {
        [Self::St7789Spi, Self::Sh1106Spi, Self::Sh1106I2c]
            .into_iter()
            .find(|kind| kind.name() == value)
            .ok_or_else(|| {
                invalid(format!(
                    "invalid display {value:?}; use st7789-spi, sh1106-spi, or sh1106-i2c"
                ))
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkerOptions {
    pub serial: u32,
    pub display: DisplayKind,
    /// None selects immediate persistence.
    pub batch_interval: Option<Duration>,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            serial: 12_345_678,
            display: DisplayKind::St7789Spi,
            batch_interval: Some(Duration::from_millis(500)),
        }
    }
}

impl WorkerOptions {
    /// Consume one common option. Device-specific flags are handled by the caller.
    pub fn parse_option(
        &mut self,
        argument: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> io::Result<()> {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| invalid(format!("{name} needs a value")))
        };
        match argument {
            "--serial" => {
                let number = value(argument)?;
                self.serial = number
                    .parse()
                    .map_err(|_| invalid(format!("invalid decimal serial number: {number}")))?;
            }
            "--display" => self.display = DisplayKind::parse(&value(argument)?)?,
            "--persistence" => self.set_persistence(&value(argument)?)?,
            _ => match argument.split_once('=') {
                Some(("--display", v)) => self.display = DisplayKind::parse(v)?,
                Some(("--persistence", v)) => self.set_persistence(v)?,
                _ => return Err(invalid(format!("unknown argument: {argument}"))),
            },
        }
        Ok(())
    }

    fn set_persistence(&mut self, mode: &str) -> io::Result<()> {
        self.batch_interval = match mode {
            "batched" => Self::default().batch_interval,
            "immediate" => None,
            _ => {
                return Err(invalid(format!(
                    "invalid persistence mode {mode:?}; use batched or immediate"
                )));
            }
        };
        Ok(())
    }
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_options_validate_values_and_allow_overrides() {
        let mut opts = WorkerOptions::default();
        for arg in [
            "--display",
            "--serial",
            "--persistence",
            "--display=invalid",
            "--persistence=delayed",
            "--unknown",
        ] {
            assert!(opts.parse_option(arg, &mut std::iter::empty()).is_err());
        }
        let mut args = [
            "--persistence=immediate",
            "--persistence",
            "batched",
            "--display",
            "sh1106-i2c",
        ]
        .into_iter()
        .map(String::from);
        while let Some(arg) = args.next() {
            opts.parse_option(&arg, &mut args).unwrap();
        }
        assert_eq!(opts.batch_interval, Some(Duration::from_millis(500)));
        assert_eq!(opts.display, DisplayKind::Sh1106I2c);
    }
}
