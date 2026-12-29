//! Process-wide control loop for workers using the inherited supervisor channel.
use crate::{
    EndpointLifecycle, UsbBusEvent,
    control::{self, Kind, Record, WorkerEndpoint},
    unix::{self, STOP_REQUESTED},
};
use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

// Only one generation runs in the process at a time. Joining the previous
// generation precedes rearming this flag. Process shutdown is never cleared.
static QUIESCING: AtomicBool = AtomicBool::new(false);

pub fn stopping() -> bool {
    QUIESCING.load(Ordering::Relaxed) || STOP_REQUESTED.load(Ordering::Relaxed)
}

pub type EndpointThread = std::thread::JoinHandle<io::Result<()>>;

/// Wake the control loop on endpoint failure, preserving the error for shutdown.
pub fn spawn_endpoint(
    name: &'static str,
    serve: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> io::Result<EndpointThread> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || serve().inspect_err(|_| STOP_REQUESTED.store(true, Ordering::Relaxed)))
}

/// Join every endpoint even if an earlier one failed.
pub fn join_endpoints(threads: impl IntoIterator<Item = EndpointThread>) -> io::Result<()> {
    let mut result = Ok(());
    for thread in threads {
        let joined = thread
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("USB endpoint thread panicked")));
        result = result.and(joined);
    }
    result
}

/// Only the device knows the required endpoint layout and the state that
/// must survive a bus event or a new generation.
pub trait Worker {
    type Runtime;
    fn start(
        &self,
        endpoints: Record,
        lifecycle: Arc<EndpointLifecycle>,
    ) -> io::Result<Self::Runtime>;
    /// Join endpoint threads and flush durable state before Quiesced.
    fn stop(&self, runtime: Self::Runtime) -> io::Result<()>;
    fn bus_event(
        &self,
        runtime: &Self::Runtime,
        event: UsbBusEvent,
        activation: u64,
    ) -> io::Result<()>;
    fn control_request(&self, _setup: &[u8]) -> io::Result<Vec<u8>> {
        Ok(vec![0]) // Stall unsupported requests.
    }
    fn published(&self, _present: bool) -> io::Result<()> {
        Ok(())
    }
    fn ready(&self, _generation: u32) {}
    /// Checked on the control thread between events and on the 250 ms idle poll.
    /// Consume each request once. Signal only after the host's final transfer has completed.
    fn take_replacement_request(&self, _runtime: &Self::Runtime) -> bool {
        false
    }
}

fn send(channel: &WorkerEndpoint<'_>, record: &Record) -> io::Result<()> {
    control::send(channel, record, &[] as &[BorrowedFd<'_>])
}

fn receive(channel: &WorkerEndpoint<'_>) -> io::Result<Record> {
    let record = control::receive(channel)?;
    if record.descriptors.len() > 32 {
        return invalid("too many worker descriptors");
    }
    Ok(record)
}

pub fn required_path(name: &str) -> io::Result<PathBuf> {
    let path = std::env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| data_error(format!("missing inherited resource path {name}")))?;
    require_absolute_path(name, path)
}

fn require_absolute_path(name: &str, path: PathBuf) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return invalid(format!("{name} must be an absolute path"));
    }
    Ok(path)
}

/// Match a name (including any aliases) to each expected descriptor in order.
pub fn initial_resources<const N: usize>(expected: [&[&str]; N]) -> io::Result<[OwnedFd; N]> {
    if unix::is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to run the protocol worker as root",
        ));
    }
    resource_files(receive(&WorkerEndpoint::Inherited)?, expected)
}

fn resource_files<const N: usize>(
    record: Record,
    expected: [&[&str]; N],
) -> io::Result<[OwnedFd; N]> {
    if record.kind != Kind::InitialResources || record.generation != 0 || record.request_id != 0 {
        return invalid("expected initial worker resources");
    }
    let mut body = record.body.as_slice();
    let mut files = descriptor_slots::<N>(&mut body, &record.descriptors)?;
    for file in record.descriptors {
        let len = read_length(&mut body)?;
        let (bytes, rest) = body
            .split_at_checked(len)
            .ok_or_else(|| data_error("truncated initial resource name"))?;
        body = rest;
        let name = std::str::from_utf8(bytes).map_err(|_| data_error("invalid resource name"))?;
        let slot = expected
            .iter()
            .position(|names| names.contains(&name))
            .ok_or_else(|| data_error(format!("unexpected initial resource {name}")))?;
        if files[slot].replace(file).is_some() {
            return invalid(format!("duplicate initial resource {name}"));
        }
    }
    if !body.is_empty() {
        return invalid("initial resource-name table has trailing data");
    }
    // Exactly N distinct slots were filled.
    Ok(files.map(Option::unwrap))
}

fn read_length(body: &mut &[u8]) -> io::Result<usize> {
    let (bytes, rest) = body
        .split_first_chunk::<2>()
        .ok_or_else(|| data_error("truncated descriptor table"))?;
    *body = rest;
    Ok(u16::from_be_bytes(*bytes) as usize)
}

fn descriptor_slots<const N: usize>(
    body: &mut &[u8],
    files: &[OwnedFd],
) -> io::Result<[Option<OwnedFd>; N]> {
    if read_length(body)? != N || files.len() != N {
        return invalid("unexpected descriptor count");
    }
    Ok([const { None }; N])
}

/// Validate the exact address, transfer type and packet size of every endpoint.
pub fn endpoint_files<const N: usize>(
    record: Record,
    expected: [(u8, u8, u16); N],
) -> io::Result<[OwnedFd; N]> {
    let mut body = record.body.as_slice();
    let mut files = descriptor_slots::<N>(&mut body, &record.descriptors)?;
    if body.len() != 4 * N {
        return invalid("USB endpoint map and descriptors differ");
    }
    for (entry, file) in body.as_chunks::<4>().0.iter().zip(record.descriptors) {
        let spec = (entry[0], entry[1], u16::from_be_bytes([entry[2], entry[3]]));
        let slot = expected
            .iter()
            .position(|value| *value == spec)
            .ok_or_else(|| data_error(format!("unexpected USB endpoint {spec:?}")))?;
        unix::set_nonblocking(&file)?;
        if files[slot].replace(file).is_some() {
            return invalid(format!("duplicate USB endpoint {:#04x}", spec.0));
        }
    }
    Ok(files.map(Option::unwrap))
}

enum Event {
    Record(Record),
    Button,
    Replace,
    Exit,
}

fn next_event(
    channel: &WorkerEndpoint<'_>,
    button: Option<&impl AsRawFd>,
    replace: impl Fn() -> bool,
) -> io::Result<Event> {
    let mut fds =
        [channel.as_raw_fd(), button.map_or(-1, AsRawFd::as_raw_fd)].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
    while !STOP_REQUESTED.load(Ordering::Relaxed) {
        if replace() {
            return Ok(Event::Replace);
        }
        if unix::poll(&mut fds[..if button.is_some() { 2 } else { 1 }], 250)?.is_none() {
            continue;
        }
        if fds[0].revents & libc::POLLIN != 0 {
            return match receive(channel) {
                Ok(record) => Ok(Event::Record(record)),
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(Event::Exit),
                Err(error) => Err(error),
            };
        }
        if fds[0].revents & libc::POLLHUP != 0 {
            return Ok(Event::Exit);
        }
        if fds[0].revents != 0 || fds[1].revents & !libc::POLLIN != 0 {
            return Err(io::Error::other(
                "worker control or reconnect descriptor failed",
            ));
        }
        if fds[1].revents & libc::POLLIN != 0 {
            return Ok(Event::Button);
        }
    }
    Ok(Event::Exit)
}

/// Publish, serve and quiesce consecutive generations. The caller supplies
/// the current GPIO level reader for its real or simulated input handle.
pub fn run<W: Worker, F: AsFd + AsRawFd>(
    worker: &W,
    personality: &[u8],
    button: F,
    pressed: fn(&mut F) -> io::Result<bool>,
) -> io::Result<()> {
    run_dynamic(worker, |_| Ok(personality.to_vec()), button, pressed)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Publication {
    Insertion,
    Replacement,
}

/// Build each personality at publication time. A replacement is published
/// while the old generation still serves control requests. Its Configure ID
/// spans Quiesce, Quiesced, UsbEndpoints and Serving.
pub fn run_dynamic<W: Worker, F: AsFd + AsRawFd>(
    worker: &W,
    mut personality: impl FnMut(Publication) -> io::Result<Vec<u8>>,
    mut button: F,
    pressed: fn(&mut F) -> io::Result<bool>,
) -> io::Result<()> {
    let channel = WorkerEndpoint::Inherited;
    unix::set_nonblocking(&button)?;
    let mut generation = 0;
    let mut request = 0_u32;
    if pressed(&mut button)? {
        request = next_request(request)?;
        publish(&channel, worker, generation, request, &[])?;
        if !wait_for_release(&channel, &mut button, pressed)? {
            return Ok(());
        }
    }
    let mut replacing = false;
    while !STOP_REQUESTED.load(Ordering::Relaxed) {
        if !replacing {
            request = next_request(request)?;
            publish(
                &channel,
                worker,
                generation,
                request,
                &personality(Publication::Insertion)?,
            )?;
        }
        let record = match next_event(&channel, None::<&F>, || false)? {
            Event::Exit => return Ok(()),
            Event::Record(record) => record,
            Event::Button | Event::Replace => unreachable!(),
        };
        if record.kind == Kind::ConfigurationRejected {
            return invalid(format!(
                "supervisor rejected USB personality: {}",
                String::from_utf8_lossy(&record.body)
            ));
        }
        if record.kind != Kind::UsbEndpoints
            || Some(record.generation) != generation.checked_add(1)
            || record.request_id != request
        {
            return invalid("expected USB endpoints for the published personality");
        }
        generation = record.generation;
        replacing = false;
        QUIESCING.store(false, Ordering::Relaxed);
        let lifecycle = Arc::new(EndpointLifecycle::new());
        let runtime = worker.start(record, lifecycle.clone())?;
        let result = (|| {
            send(
                &channel,
                &Record::new(Kind::Serving, generation, request, Vec::new()),
            )?;
            worker.ready(generation);
            let mut ejecting = false;
            loop {
                let record = match next_event(&channel, (!ejecting).then_some(&button), || {
                    !ejecting && worker.take_replacement_request(&runtime)
                })? {
                    Event::Replace => {
                        request = next_request(request)?;
                        publish(
                            &channel,
                            worker,
                            generation,
                            request,
                            &personality(Publication::Replacement)?,
                        )?;
                        replacing = true;
                        ejecting = true;
                        continue;
                    }
                    Event::Exit => return Ok(None),
                    Event::Button => {
                        if pressed(&mut button)? {
                            request = next_request(request)?;
                            publish(&channel, worker, generation, request, &[])?;
                            ejecting = true;
                        }
                        continue;
                    }
                    Event::Record(record) => record,
                };
                if record.generation != generation || !record.descriptors.is_empty() {
                    return invalid("supervisor sent a mismatched runtime record");
                }
                let id = record.request_id;
                match record.kind {
                    Kind::ConfigurationRejected if replacing && id == request => {
                        eprintln!(
                            "supervisor rejected replacement USB personality: {}",
                            String::from_utf8_lossy(&record.body)
                        );
                        replacing = false;
                        ejecting = false;
                    }
                    Kind::UsbBusEvent if id == 0 => {
                        let (event, activation) = UsbBusEvent::decode(&record.body)?;
                        if event == UsbBusEvent::Enable {
                            lifecycle.activate(activation);
                        }
                        worker.bus_event(&runtime, event, activation)?;
                    }
                    Kind::UsbControlRequest if id != 0 => {
                        let response = worker.control_request(&record.body)?;
                        send(
                            &channel,
                            &Record::new(Kind::UsbControlResponse, generation, id, response),
                        )?;
                    }
                    Kind::Quiesce
                        if record.body.is_empty() && (id == 0 || (ejecting && id == request)) =>
                    {
                        return Ok(Some(id));
                    }
                    _ => return invalid(format!("unexpected runtime record {:?}", record.kind)),
                }
            }
        })();
        QUIESCING.store(true, Ordering::Relaxed);
        lifecycle.stop();
        let stopped = worker.stop(runtime);
        let outcome = result?;
        stopped?;
        let Some(id) = outcome else {
            return Ok(());
        };
        send(
            &channel,
            &Record::new(Kind::Quiesced, generation, id, Vec::new()),
        )?;
        if id == 0 || (!replacing && !wait_for_release(&channel, &mut button, pressed)?) {
            return Ok(());
        }
    }
    Ok(())
}

fn publish(
    channel: &WorkerEndpoint<'_>,
    worker: &impl Worker,
    generation: u32,
    request: u32,
    body: &[u8],
) -> io::Result<()> {
    send(
        channel,
        &Record::new(Kind::Configure, generation, request, body.to_vec()),
    )?;
    worker.published(!body.is_empty())
}

fn next_request(current: u32) -> io::Result<u32> {
    current
        .checked_add(1)
        .ok_or_else(|| io::Error::other("USB configuration request overflow"))
}

fn wait_for_release<F: AsRawFd>(
    channel: &WorkerEndpoint<'_>,
    button: &mut F,
    pressed: fn(&mut F) -> io::Result<bool>,
) -> io::Result<bool> {
    // Release may have happened while endpoints were being retired.
    while pressed(button)? {
        match next_event(channel, Some(button), || false)? {
            Event::Replace => unreachable!(),
            Event::Exit => return Ok(false),
            Event::Button => {}
            Event::Record(record) => {
                return invalid(format!(
                    "unexpected supervisor message while USB is ejected: {:?}",
                    record.kind
                ));
            }
        }
    }
    Ok(!STOP_REQUESTED.load(Ordering::Relaxed))
}

fn invalid<T>(message: impl Into<String>) -> io::Result<T> {
    Err(data_error(message))
}
fn data_error(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs::File;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixDatagram;

    #[test]
    fn shutdown_preserves_endpoint_failure_and_joins_remaining_threads() {
        let failed = std::thread::spawn(|| Err(io::Error::other("transport error")));
        let done = Arc::new(AtomicBool::new(false));
        let other = spawn_endpoint("other", {
            let done = Arc::clone(&done);
            move || {
                done.store(true, Ordering::Relaxed);
                Ok(())
            }
        })
        .unwrap();
        let error = join_endpoints([failed, other]).unwrap_err();
        assert_eq!(error.to_string(), "transport error");
        assert!(done.load(Ordering::Relaxed));
    }

    #[test]
    fn sends_the_current_twenty_byte_header() {
        let (sender, receiver) = UnixDatagram::pair().unwrap();
        let channel = WorkerEndpoint::Borrowed(sender.as_fd());
        send(&channel, &Record::new(Kind::Serving, 7, 9, vec![1, 2])).unwrap();
        let mut packet = [0_u8; 22];
        assert_eq!(receiver.recv(&mut packet).unwrap(), 22);
        assert_eq!(&packet[..8], b"UGSP\x01\x82\0\0");
        assert_eq!(&packet[8..12], &7_u32.to_be_bytes());
        assert_eq!(&packet[12..16], &9_u32.to_be_bytes());
        assert_eq!(&packet[16..20], &2_u32.to_be_bytes());
        assert_eq!(&packet[20..], &[1, 2]);
    }

    #[test]
    fn receives_current_records_and_real_descriptors() {
        let (sender, receiver) = UnixDatagram::pair().unwrap();
        let source = File::open("/dev/null").unwrap();
        let record = Record::new(Kind::UsbEndpoints, 4, 11, vec![0, 1, 3, 0, 64]);
        control::send(&sender, &record, &[source.as_raw_fd()]).unwrap();
        let channel = WorkerEndpoint::Borrowed(receiver.as_fd());
        let received = receive(&channel).unwrap();
        assert_eq!(received.kind, Kind::UsbEndpoints);
        assert_eq!(received.generation, 4);
        assert_eq!(received.request_id, 11);
        assert_eq!(received.descriptors.len(), 1);
        assert_ne!(received.descriptors[0].as_raw_fd(), source.as_raw_fd());
    }

    fn record_with_fds(kind: Kind, body: &[u8], count: usize) -> Record {
        let mut record = Record::new(kind, 0, 0, body.to_vec());
        record.descriptors = (0..count)
            .map(|_| File::open("/dev/null").unwrap().into())
            .collect();
        record
    }

    #[test]
    fn resource_names_must_match_exactly_once() {
        let parse = |body: &[u8]| {
            resource_files(
                record_with_fds(Kind::InitialResources, body, 2),
                [&["spi", "i2c"], &["key"]],
            )
        };
        assert!(parse(b"\x00\x02\x00\x03key\x00\x03spi").is_ok());
        assert!(parse(b"\x00\x02\x00\x03i2c\x00\x03spi").is_err());
        assert!(parse(b"\x00\x02\x00\x03key\x00\x03sp").is_err());
        assert!(parse(b"\x00\x02\x00\x03key\x00\x03spi!").is_err());
    }

    #[test]
    fn endpoint_layout_checks_address_type_size_and_count() {
        let parse = |body: &[u8]| {
            endpoint_files(
                record_with_fds(Kind::UsbEndpoints, body, 2),
                [(1, 2, 64), (129, 2, 64)],
            )
        };
        let mut body = [0, 2, 129, 2, 0, 64, 1, 2, 0, 64];
        assert!(parse(&body).is_ok());
        for offset in [1, 2, 3, 5] {
            body[offset] ^= if offset == 2 { 128 } else { 1 };
            assert!(parse(&body).is_err());
            body[offset] ^= if offset == 2 { 128 } else { 1 };
        }
        assert!(parse(&body[..9]).is_err());
    }

    #[test]
    fn rejects_relative_state_directories() {
        let name = "STATE_DIRECTORY";
        assert_eq!(
            require_absolute_path(name, PathBuf::from("relative"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
