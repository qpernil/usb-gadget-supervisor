//! Process-lifetime supervisor/worker channel.

use std::ffi::c_void;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

pub const CONTROL_FD: i32 = 3;

/// The launcher installs the control socket at exec. Keeping the descriptor
/// number lets the kernel report a missing socket without fabricating a
/// process-lifetime borrow. Tests can lend a socket for a shorter lifetime.
pub enum WorkerEndpoint<'fd> {
    Inherited,
    Borrowed(BorrowedFd<'fd>),
}

impl AsRawFd for WorkerEndpoint<'_> {
    fn as_raw_fd(&self) -> RawFd {
        match self {
            Self::Inherited => CONTROL_FD,
            Self::Borrowed(socket) => socket.as_raw_fd(),
        }
    }
}

pub const STATE_DIRECTORY_ENV: &str = "STATE_DIRECTORY";
pub const RUNTIME_DIRECTORY_ENV: &str = "RUNTIME_DIRECTORY";
const MAGIC: [u8; 4] = *b"UGSP";
const VERSION: u8 = 1;
const HEADER_LENGTH: usize = 20;
const MAX_BODY_LENGTH: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Kind {
    InitialResources = 0x01,
    UsbEndpoints = 0x02,
    UsbBusEvent = 0x03,
    UsbControlRequest = 0x04,
    Quiesce = 0x11,
    ConfigurationRejected = 0x12,
    Configure = 0x80,
    UsbControlResponse = 0x81,
    Serving = 0x82,
    Quiesced = 0x84,
}

impl TryFrom<u8> for Kind {
    type Error = io::Error;
    fn try_from(value: u8) -> io::Result<Self> {
        match value {
            0x01 => Ok(Self::InitialResources),
            0x02 => Ok(Self::UsbEndpoints),
            0x03 => Ok(Self::UsbBusEvent),
            0x04 => Ok(Self::UsbControlRequest),
            0x11 => Ok(Self::Quiesce),
            0x12 => Ok(Self::ConfigurationRejected),
            0x80 => Ok(Self::Configure),
            0x81 => Ok(Self::UsbControlResponse),
            0x82 => Ok(Self::Serving),
            0x84 => Ok(Self::Quiesced),
            kind => invalid(format!("unknown worker-control message 0x{kind:02x}")),
        }
    }
}

#[derive(Debug)]
pub struct Record {
    pub kind: Kind,
    pub generation: u32,
    pub request_id: u32,
    pub body: Vec<u8>,
    pub descriptors: Vec<OwnedFd>,
}

impl Record {
    pub fn new(kind: Kind, generation: u32, request_id: u32, body: Vec<u8>) -> Self {
        Self {
            kind,
            generation,
            request_id,
            body,
            descriptors: Vec::new(),
        }
    }
}

pub fn send<T: AsRawFd>(channel: &impl AsRawFd, record: &Record, files: &[T]) -> io::Result<()> {
    if record.body.len() > MAX_BODY_LENGTH {
        return invalid("worker-control body is too large");
    }
    let descriptor_count = u16::try_from(files.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many transferred descriptors",
        )
    })?;
    let body_length = u32::try_from(record.body.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "worker-control body is too large",
        )
    })?;
    let mut packet = Vec::with_capacity(HEADER_LENGTH + record.body.len());
    packet.extend_from_slice(&MAGIC);
    packet.push(VERSION);
    packet.push(record.kind as u8);
    packet.extend_from_slice(&descriptor_count.to_be_bytes());
    packet.extend_from_slice(&record.generation.to_be_bytes());
    packet.extend_from_slice(&record.request_id.to_be_bytes());
    packet.extend_from_slice(&body_length.to_be_bytes());
    packet.extend_from_slice(&record.body);

    send_packet(channel, &mut packet, files)
}

/// Prepare a one-packet message with suitably aligned ancillary storage.
/// Keep iovec and control live and unmoved until sendmsg or recvmsg returns.
fn packet_header(
    iovec: &mut libc::iovec,
    control: &mut Vec<usize>,
    descriptors: usize,
) -> io::Result<libc::msghdr> {
    let count =
        u16::try_from(descriptors).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: zero initializes an empty msghdr with null pointers. A u16
    // descriptor count bounds the CMSG_SPACE argument and padding to c_uint.
    let (mut message, length) = unsafe {
        let length = if count == 0 {
            0
        } else {
            libc::CMSG_SPACE(
                (usize::from(count) * std::mem::size_of::<libc::c_int>()) as libc::c_uint,
            ) as usize
        };
        (std::mem::zeroed::<libc::msghdr>(), length)
    };
    message.msg_iov = iovec;
    message.msg_iovlen = 1;
    if length != 0 {
        control.resize(length.div_ceil(std::mem::size_of::<usize>()), 0);
        message.msg_control = control.as_mut_ptr().cast::<c_void>();
        message.msg_controllen = length as _;
    }
    Ok(message)
}

fn send_packet<T: AsRawFd>(
    channel: &impl AsRawFd,
    packet: &mut [u8],
    files: &[T],
) -> io::Result<()> {
    let mut iovec = libc::iovec {
        iov_base: packet.as_mut_ptr().cast::<c_void>(),
        iov_len: packet.len(),
    };
    let raw = files.iter().map(AsRawFd::as_raw_fd).collect::<Vec<_>>();
    let mut control = Vec::new();
    let message = packet_header(&mut iovec, &mut control, raw.len())?;
    if !raw.is_empty() {
        // SAFETY: The aligned control buffer has CMSG_SPACE for all raw descriptors and is disjoint from raw.
        unsafe {
            let ancillary = libc::CMSG_FIRSTHDR(&message);
            (*ancillary).cmsg_level = libc::SOL_SOCKET;
            (*ancillary).cmsg_type = libc::SCM_RIGHTS;
            (*ancillary).cmsg_len =
                libc::CMSG_LEN((raw.len() * std::mem::size_of::<libc::c_int>()) as libc::c_uint)
                    as _;
            std::ptr::copy_nonoverlapping(
                raw.as_ptr(),
                libc::CMSG_DATA(ancillary).cast::<libc::c_int>(),
                raw.len(),
            );
        }
    }
    // SAFETY: The iovec, packet, control data and borrowed descriptors remain live through sendmsg.
    let length = unsafe { libc::sendmsg(channel.as_raw_fd(), &message, libc::MSG_NOSIGNAL) };
    if length < 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize != packet.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "worker-control record was not sent atomically",
        ));
    }
    Ok(())
}

pub fn receive(channel: &impl AsRawFd) -> io::Result<Record> {
    receive_with_flags(channel, 0)
}

pub fn receive_nonblocking(channel: &impl AsRawFd) -> io::Result<Record> {
    receive_with_flags(channel, libc::MSG_DONTWAIT)
}

fn receive_with_flags(channel: &impl AsRawFd, extra_flags: libc::c_int) -> io::Result<Record> {
    receive_into(
        channel,
        extra_flags,
        vec![0_u8; HEADER_LENGTH + MAX_BODY_LENGTH + 1],
    )
}

fn receive_into(
    channel: &impl AsRawFd,
    extra_flags: libc::c_int,
    mut packet: Vec<u8>,
) -> io::Result<Record> {
    let mut control = Vec::new();
    let mut iovec = libc::iovec {
        iov_base: packet.as_mut_ptr().cast::<c_void>(),
        iov_len: packet.len(),
    };
    let mut message = packet_header(&mut iovec, &mut control, 256)?;
    #[cfg(target_os = "linux")]
    let receive_flags = libc::MSG_CMSG_CLOEXEC | extra_flags;
    #[cfg(not(target_os = "linux"))]
    let receive_flags = extra_flags;
    // SAFETY: Both buffers are writable for the advertised sizes and remain live during recvmsg.
    let length = unsafe { libc::recvmsg(channel.as_raw_fd(), &mut message, receive_flags) };
    if length < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut descriptors = Vec::new();
    let mut ancillary_error = None;
    // SAFETY: recvmsg initialized the aligned ancillary buffer. Adopt all
    // delivered descriptors before rejecting any part of this record.
    unsafe {
        let mut ancillary = libc::CMSG_FIRSTHDR(&message);
        while !ancillary.is_null() {
            if (*ancillary).cmsg_level != libc::SOL_SOCKET
                || (*ancillary).cmsg_type != libc::SCM_RIGHTS
            {
                ancillary_error = Some("unexpected worker-control ancillary data");
                ancillary = libc::CMSG_NXTHDR(&message, ancillary);
                continue;
            }
            let base = libc::CMSG_LEN(0) as usize;
            let size = (*ancillary).cmsg_len as usize;
            if size < base || !(size - base).is_multiple_of(std::mem::size_of::<libc::c_int>()) {
                ancillary_error = Some("malformed SCM_RIGHTS payload");
            }
            let count = size.saturating_sub(base) / std::mem::size_of::<libc::c_int>();
            let source = libc::CMSG_DATA(ancillary).cast::<libc::c_int>();
            for index in 0..count {
                descriptors.push(OwnedFd::from_raw_fd(*source.add(index)));
            }
            ancillary = libc::CMSG_NXTHDR(&message, ancillary);
        }
    }
    if let Some(error) = ancillary_error {
        return invalid(error);
    }
    #[cfg(not(target_os = "linux"))]
    for descriptor in &descriptors {
        // SAFETY: received descriptors are owned here and remain valid.
        if unsafe { libc::fcntl(descriptor.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    if length == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "worker-control channel closed",
        ));
    }
    if message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0
        || (length as usize) < HEADER_LENGTH
    {
        return invalid("truncated worker-control record");
    }
    packet.truncate(length as usize);
    if packet[..4] != MAGIC || packet[4] != VERSION {
        return invalid("invalid worker-control header");
    }
    let kind = Kind::try_from(packet[5])?;
    let declared_descriptors = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let generation = u32::from_be_bytes(packet[8..12].try_into().unwrap());
    let request_id = u32::from_be_bytes(packet[12..16].try_into().unwrap());
    let body_length = u32::from_be_bytes(packet[16..20].try_into().unwrap()) as usize;
    if body_length > MAX_BODY_LENGTH || packet.len() != HEADER_LENGTH + body_length {
        return invalid("worker-control body length does not match its record");
    }
    if descriptors.len() != declared_descriptors {
        return invalid(format!(
            "record declared {declared_descriptors} descriptors but carried {}",
            descriptors.len()
        ));
    }
    Ok(Record {
        kind,
        generation,
        request_id,
        body: packet[HEADER_LENGTH..].to_vec(),
        descriptors,
    })
}

fn invalid<T>(message: impl Into<String>) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}

/// Create the Linux worker control channel used in production and the harness.
#[cfg(target_os = "linux")]
pub fn seqpacket_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    // SAFETY: socketpair fills two descriptor slots. Only on success do
    // we adopt each fresh descriptor, once, with close-on-exec already set.
    unsafe {
        if libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixDatagram;
    #[test]
    fn round_trip_preserves_record_and_descriptor() {
        let (left, right) = UnixDatagram::pair().unwrap();
        let file = File::open("/dev/null").unwrap();
        send(
            &left,
            &Record::new(Kind::UsbEndpoints, 7, 41, vec![1, 2, 3]),
            &[file.as_fd()],
        )
        .unwrap();
        let actual = receive(&right).unwrap();
        assert_eq!(
            (actual.kind, actual.generation, actual.request_id),
            (Kind::UsbEndpoints, 7, 41)
        );
        assert_eq!(actual.body, [1, 2, 3]);
        assert_eq!(actual.descriptors.len(), 1);
    }

    #[test]
    fn records_preserve_body_and_header_across_byte_boundaries() {
        let (left, right) = UnixDatagram::pair().unwrap();
        for length in [0, 1, 127, 128, 255, 256, 1024] {
            let body = (0..length).map(|n| n as u8).collect();
            let sent = Record::new(Kind::Configure, u32::MAX, length, body);
            send(&left, &sent, &[] as &[std::os::fd::BorrowedFd<'_>]).unwrap();
            let received = receive(&right).unwrap();
            assert_eq!(received.body, sent.body);
            assert_eq!(received.request_id, length);
            assert_eq!(received.generation, u32::MAX);
            assert_eq!(received.kind, Kind::Configure);
            assert!(received.descriptors.is_empty());
        }
    }

    #[test]
    fn malformed_records_drop_transferred_pipe_writers() {
        use std::io::Read;
        for case in ["magic", "truncated", "overflow", "length", "count"] {
            let (left, right) = UnixDatagram::pair().unwrap();
            let (mut reader, writer) = std::io::pipe().unwrap();
            let mut packet = vec![0; HEADER_LENGTH];
            packet[..4].copy_from_slice(&MAGIC);
            packet[4] = VERSION;
            packet[5] = Kind::UsbEndpoints as u8;
            packet[7] = 1;
            match case {
                "magic" => packet[0] = 0,
                "truncated" => packet.truncate(8),
                // Deliver a valid header with an extra byte beyond the receive buffer.
                // Only MSG_TRUNC distinguishes this from a valid empty record.
                "overflow" => packet.push(1),
                "length" => packet[19] = 1,
                _ => packet[7] = 0,
            }
            send_packet(&left, &mut packet, &[writer]).unwrap();
            assert_eq!(
                receive_into(&right, 0, vec![0; HEADER_LENGTH])
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            crate::unix::set_nonblocking(&reader).unwrap();
            assert_eq!(reader.read(&mut [0]).unwrap(), 0, "{case}");
        }
    }

    #[test]
    fn nonblocking_receive_does_not_wait_for_a_record() {
        let (_left, right) = UnixDatagram::pair().unwrap();
        let error = receive_nonblocking(&right).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }
}
