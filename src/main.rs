//! Generic privileged lifecycle supervisor for Linux device workers.

mod cli;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod functionfs;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod profile;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod protocol;
#[cfg(target_os = "linux")]
mod runtime;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod usb_personality;

use std::env;
#[cfg(target_os = "linux")]
use std::fs::File;
use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

#[cfg(target_os = "linux")]
pub(crate) static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
pub(crate) static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static SIGNAL_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

#[cfg(target_os = "linux")]
struct SignalWakeup {
    read: File,
    _write: File,
}

#[cfg(target_os = "linux")]
impl SignalWakeup {
    fn read_fd(&self) -> i32 {
        self.read.as_raw_fd()
    }
}

#[cfg(target_os = "linux")]
impl Drop for SignalWakeup {
    fn drop(&mut self) {
        SIGNAL_WRITE_FD.store(-1, Ordering::Relaxed);
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("usb-gadget-supervisor: {error}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let options = cli::parse(env::args().skip(1))?;
    #[cfg(target_os = "linux")]
    if !options.check_profile {
        runtime::validate_root_owned_file(&options.profile, "profile")?;
    }
    let profile = profile::Profile::load(&options.profile)?;
    if options.check_profile {
        println!("profile {} is valid", profile.name);
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        let signals = install_signal_handlers()?;
        if profile.mode == profile::Mode::Device {
            return runtime::run_device(options.profile, profile, signals.read_fd());
        }
        let mut runtime = runtime::Runtime::setup(options.profile, profile)?;
        let serve_result = runtime.serve(signals.read_fd());
        let cleanup_result = runtime.cleanup();
        serve_result.and(cleanup_result)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (options, profile);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "USB gadget supervision is Linux-only",
        ))
    }
}

#[cfg(target_os = "linux")]
fn install_signal_handlers() -> io::Result<SignalWakeup> {
    fn wake_supervisor() {
        let descriptor = SIGNAL_WRITE_FD.load(Ordering::Relaxed);
        if descriptor >= 0 {
            let byte = 1_u8;
            // SAFETY: errno is local to the interrupted thread. The live
            // byte is valid for the duration of the signal-safe write.
            unsafe {
                let errno = libc::__errno_location();
                let saved = *errno;
                libc::write(descriptor, (&byte as *const u8).cast(), 1);
                *errno = saved;
            }
        }
    }
    unsafe extern "C" fn stop(_signal: i32) {
        STOP_REQUESTED.store(true, Ordering::Relaxed);
        wake_supervisor();
    }
    unsafe extern "C" fn restart(_signal: i32) {
        RESTART_REQUESTED.store(true, Ordering::Relaxed);
        wake_supervisor();
    }
    unsafe extern "C" fn child_changed(_signal: i32) {
        wake_supervisor();
    }

    let mut descriptors = [-1; 2];
    // SAFETY: pipe2 fills the two slots on success and transfers each
    // descriptor exactly once into a separate File.
    let [read, write] = unsafe {
        if libc::pipe2(descriptors.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) != 0 {
            return Err(io::Error::last_os_error());
        }
        descriptors.map(|fd| File::from_raw_fd(fd))
    };
    SIGNAL_WRITE_FD.store(write.as_raw_fd(), Ordering::Relaxed);

    for (signal, handler) in [
        (libc::SIGINT, stop as unsafe extern "C" fn(i32)),
        (libc::SIGTERM, stop),
        (libc::SIGHUP, restart),
        (libc::SIGCHLD, child_changed),
    ] {
        // SAFETY: these C handlers only access atomics and issue an
        // async-signal-safe write while preserving the interrupted errno.
        if unsafe { libc::signal(signal, handler as *const () as usize) } == libc::SIG_ERR {
            SIGNAL_WRITE_FD.store(-1, Ordering::Relaxed);
            return Err(io::Error::last_os_error());
        }
    }
    Ok(SignalWakeup {
        read,
        _write: write,
    })
}
