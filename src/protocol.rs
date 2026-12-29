//! Shared process-lifetime supervisor/worker channel.

#[allow(unused_imports)] // The privileged runtime is Linux-only.
pub(crate) use usb_gadget_worker::control::*;

/// A single worker publication may cross an outstanding control request.
/// Keep the declaration for the main loop. The caller validates both records.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn control_reply(
    mut receive: impl FnMut() -> std::io::Result<Record>,
    pending: &mut Option<Record>,
) -> std::io::Result<Record> {
    let first = receive()?;
    if first.kind != Kind::Configure {
        return Ok(first);
    }
    *pending = Some(first);
    receive()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_configuration_preserves_control_reply() {
        for crossed in [false, true] {
            let mut records = Vec::new();
            if crossed {
                records.push(Record::new(Kind::Configure, 3, 7, vec![1]));
            }
            records.push(Record::new(Kind::UsbControlResponse, 3, 11, vec![0]));
            let mut iter = records.into_iter();
            let mut pending = None;
            let reply = control_reply(|| Ok(iter.next().unwrap()), &mut pending).unwrap();
            assert_eq!(reply.kind, Kind::UsbControlResponse);
            assert_eq!(reply.request_id, 11);
            assert_eq!(
                pending.map(|record| record.request_id),
                crossed.then_some(7)
            );
        }
    }
}
