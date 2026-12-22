//! Descriptor operations shared by the supervisor and Unix workers.
use std::io;
use std::os::fd::{AsFd, AsRawFd};

use std::sync::atomic::{AtomicBool, Ordering};

/// Process-wide shutdown request for a standalone USB worker.
pub static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Called by the worker executable before entering its event loop.
pub fn install_worker_signal_handlers() -> io::Result<()> {
    extern "C" fn stop(_: libc::c_int) {
        STOP_REQUESTED.store(true, Ordering::Relaxed);
    }

    for signal in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: stop has the C signal ABI, lives for the process lifetime
        // and does nothing except an atomic store.
        if unsafe { libc::signal(signal, stop as *const () as usize) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn is_root() -> bool {
    // SAFETY: geteuid takes no arguments and retains no state.
    unsafe { libc::geteuid() == 0 }
}

/// Poll once. None means the syscall was interrupted and the caller should
/// recheck its shutdown condition. Some(0) is an ordinary timeout.
pub fn poll(fds: &mut [libc::pollfd], timeout_ms: i32) -> io::Result<Option<usize>> {
    let count = fds
        .len()
        .try_into()
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: count covers exactly the writable slice. poll does not retain it.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), count, timeout_ms) };
    if ready < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            Ok(None)
        } else {
            Err(error)
        }
    } else {
        Ok(Some(ready as usize))
    }
}

/// Preserve existing status flags. On FunctionFS this avoids sleeping when
/// starting a transfer on a disabled endpoint.
pub fn set_nonblocking(file: &impl AsFd) -> io::Result<()> {
    let fd = file.as_fd();
    // SAFETY: the borrow keeps the descriptor live. F_GETFL takes no value
    // and F_SETFL takes an integer mask, preserving unrelated status flags.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixDatagram;

    #[test]
    fn nonblocking_and_poll_preserve_datagram_readiness() {
        let (tx, rx) = UnixDatagram::pair().unwrap();
        set_nonblocking(&rx).unwrap();
        let mut fds = [libc::pollfd {
            fd: rx.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        assert_eq!(poll(&mut fds, 0).unwrap(), Some(0));
        assert_eq!(
            rx.recv(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        tx.send(&[7]).unwrap();
        assert_eq!(poll(&mut fds, 1000).unwrap(), Some(1));
        assert_ne!(fds[0].revents & libc::POLLIN, 0);
        let mut data = [0];
        assert_eq!(rx.recv(&mut data).unwrap(), 1);
        assert_eq!(data, [7]);
    }
}
