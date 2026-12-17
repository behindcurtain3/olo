//! One datagram and its descriptors describe one event. A truncated
//! datagram cannot donate a descriptor to the following frame.
use rustix::net::{self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType};
use std::{
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

// JSON may escape each of 16,000 clipboard bytes as six ASCII bytes.
// Allow room for the command header too. Connection::receive uses the same bound.
pub const LIMIT: usize = 96 * 1024;
pub const PLANES: usize = 4;

pub fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    Ok(net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?)
}

pub fn send(socket: impl AsFd, bytes: &[u8], files: &[BorrowedFd<'_>]) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > LIMIT || files.len() > crate::MAX_UPLOADS {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(crate::MAX_UPLOADS))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !files.is_empty() && !control.push(SendAncillaryMessage::ScmRights(files)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let n = rustix::io::retry_on_intr(|| net::sendmsg(&socket, &[IoSlice::new(bytes)], &mut control, SendFlags::NOSIGNAL))?;
    if n != bytes.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

pub fn receive(socket: impl AsFd, bytes: &mut [u8]) -> io::Result<(&[u8], Vec<OwnedFd>)> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(PLANES))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let msg = rustix::io::retry_on_intr(|| net::recvmsg(&socket, &mut [IoSliceMut::new(bytes)], &mut control, RecvFlags::CMSG_CLOEXEC))?;
    if msg.bytes == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if msg.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut files = Vec::new();
    for message in control.drain() {
        let RecvAncillaryMessage::ScmRights(rights) = message else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        files.extend(rights);
    }
    Ok((&bytes[..msg.bytes], files))
}

// Large document trees are the exception. The adapter has a single
// writer, so one length record can reserve the following packets. Only
// a complete, single packet can carry a frame or descriptors.
pub const EVENT_LIMIT: usize = 16 << 20;

pub fn send_event(socket: impl AsFd, bytes: &[u8], files: &[BorrowedFd<'_>]) -> io::Result<()> {
    if bytes.len() <= LIMIT {
        return send(socket, bytes, files);
    }
    if bytes.len() > EVENT_LIMIT || !files.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut header = [0; 5];
    header[1..].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    send(&socket, &header, &[])?;
    for block in bytes.chunks(LIMIT) {
        send(&socket, block, &[])?;
    }
    Ok(())
}

pub fn event(socket: impl AsFd, buffer: &mut [u8]) -> io::Result<(crate::Event, Vec<OwnedFd>)> {
    use zeroize::{Zeroize, Zeroizing};
    let (bytes, files) = receive(&socket, buffer)?;
    if let [0, size @ ..] = bytes {
        let length = u32::from_le_bytes(size.try_into().map_err(|_| io::ErrorKind::InvalidData)?) as usize;
        if !(LIMIT + 1..=EVENT_LIMIT).contains(&length) || !files.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut data = Zeroizing::new(vec![0; length]);
        for block in data.chunks_mut(LIMIT) {
            let expected = block.len();
            let (chunk, received) = receive(&socket, block)?;
            if chunk.len() != expected || !received.is_empty() {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        return Ok((serde_json::from_slice(&data)?, files));
    }
    let event: crate::Event = serde_json::from_slice(bytes)?;
    if matches!(
        event.change,
        crate::Change::ViewOfferLogin { .. } | crate::Change::ViewAskPasswords { .. } | crate::Change::ViewLoginField { .. } | crate::Change::ViewOtpImage { .. } | crate::Change::SecurityKey { .. }
    ) {
        let used = bytes.len();
        buffer[..used].zeroize();
    }
    Ok((event, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_security_key_image_does_not_stay_in_the_receive_buffer() {
        let (tx, rx) = pair().unwrap();
        let request = br#"{"type":"security_key","answer_id":1,"create":false,"rp_id":"example.test","qr":"0101"}"#;
        send_event(&tx, request, &[]).unwrap();
        let mut buffer = vec![0; LIMIT];
        let (message, _) = event(&rx, &mut buffer).unwrap();
        assert!(matches!(message.change, crate::Change::SecurityKey { qr, .. } if qr.as_str() == "0101"));
        assert!(buffer[..request.len()].iter().all(|b| *b == 0));
    }

    #[test]
    fn long_page_events_do_not_swallow_the_next_event_or_its_descriptors() {
        let (tx, rx) = pair().unwrap();
        let sender = std::thread::spawn(move || {
            let payload = serde_json::to_vec(&serde_json::json!({"type":"error","message":"ü".repeat(2 * LIMIT)})).unwrap();
            send_event(&tx, &payload, &[]).unwrap();
            let file = tempfile::tempfile().unwrap();
            send_event(&tx, br#"{"type":"pip_close"}"#, &[file.as_fd()]).unwrap();
        });
        let mut buffer = vec![0; LIMIT];
        let (first, files) = event(&rx, &mut buffer).unwrap();
        assert!(matches!(first.change, crate::Change::Error { message } if message == "ü".repeat(2 * LIMIT)));
        assert!(files.is_empty());
        let (last, files) = event(&rx, &mut buffer).unwrap();
        assert!(matches!(last.change, crate::Change::PipClose));
        assert_eq!(files.len(), 1);
        sender.join().unwrap();
    }
}
