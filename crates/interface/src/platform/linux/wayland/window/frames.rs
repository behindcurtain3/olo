//! Frame submission for producers that can switch between dma-buf and shm.
//! Import completion, page replacement and compositor release can arrive
//! in any order, including after the window has closed.
use super::{External, Globals, WaylandClientStatePtr, wl_buffer, zwp_linux_buffer_params_v1 as params};
use crate::{ExternalFrame, ExternalMemory, FramePresentation, platform::frame::PresentationCallback};
use std::{
    cell::OnceCell,
    os::fd::AsFd,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use wayland_backend::client::ObjectId;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child, protocol::wl_shm};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback as feedback};

// Bind only when a producer asks to trace this surface. Feedback belongs
// to a commit, so it never holds a frame or delays wl_buffer.release.
struct Presentation {
    manager: wp_presentation::WpPresentation,
    clock: Arc<OnceLock<u32>>,
    qh: QueueHandle<WaylandClientStatePtr>,
}

impl Presentation {
    fn bind(globals: &Globals) -> Option<Box<Self>> {
        let clock = Arc::new(OnceLock::new());
        let manager = globals.registry.bind(&globals.qh, 1..=1, clock.clone()).ok()?;
        Some(Box::new(Self { manager, clock, qh: globals.qh.clone() }))
    }
}

impl Drop for Presentation {
    fn drop(&mut self) {
        self.manager.destroy();
    }
}

impl Dispatch<wp_presentation::WpPresentation, Arc<OnceLock<u32>>> for WaylandClientStatePtr {
    fn event(_: &mut Self, _: &wp_presentation::WpPresentation, event: wp_presentation::Event, clock: &Arc<OnceLock<u32>>, _: &Connection, _: &QueueHandle<Self>) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            let _ = clock.set(clk_id);
        }
    }
}

struct Feedback {
    clock: Arc<OnceLock<u32>>,
    callback: Mutex<Option<PresentationCallback>>,
}

impl Dispatch<feedback::WpPresentationFeedback, Feedback> for WaylandClientStatePtr {
    fn event(_: &mut Self, _: &feedback::WpPresentationFeedback, event: feedback::Event, data: &Feedback, _: &Connection, _: &QueueHandle<Self>) {
        let outcome = match event {
            feedback::Event::Discarded => FramePresentation::Discarded,
            feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, flags, .. } => {
                if data.clock.get().copied() == Some(libc::CLOCK_MONOTONIC as u32) && tv_nsec < 1_000_000_000 {
                    let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                    let hardware = flags.into_result().is_ok_and(|kind| kind.contains(feedback::Kind::HwClock | feedback::Kind::HwCompletion));
                    FramePresentation::Presented { at: Duration::new(seconds, tv_nsec), hardware }
                } else {
                    FramePresentation::UnsupportedClock
                }
            }
            _ => return,
        };
        let callback = data.callback.lock().unwrap().take();
        if let Some(callback) = callback {
            callback(outcome);
        }
    }
}

struct Import {
    parent: ObjectId,
    key: u64,
    frame: Mutex<Option<ExternalFrame>>,
}

#[derive(Default)]
struct InUse {
    frame: Option<ExternalFrame>,
    retired: bool,
}

// Wayland holds the user data until the buffer is destroyed, even after
// its surface goes away. Keep a separate credit for each attachment.
#[derive(Default)]
struct Consumer(Mutex<InUse>);

impl Dispatch<wl_buffer::WlBuffer, Consumer> for WaylandClientStatePtr {
    fn event(_: &mut Self, buffer: &wl_buffer::WlBuffer, event: wl_buffer::Event, data: &Consumer, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_buffer::Event::Release = event {
            let mut use_ = data.0.lock().unwrap();
            let frame = use_.frame.take();
            if use_.retired {
                buffer.destroy();
            }
            drop(use_);
            drop(frame);
        }
    }
}

impl Dispatch<params::ZwpLinuxBufferParamsV1, Import> for WaylandClientStatePtr {
    fn event(this: &mut Self, params: &params::ZwpLinuxBufferParamsV1, event: params::Event, data: &Import, _: &Connection, _: &QueueHandle<Self>) {
        let buffer = match event {
            params::Event::Created { buffer } => Some(buffer),
            params::Event::Failed => None,
            _ => return,
        };
        let id = params.id();
        params.destroy();
        let mut frame = data.frame.lock().unwrap().take();
        if let Some(window) = this.external_window(&data.parent)
            && let Some(surface) = window.state.borrow_mut().externals.get_mut(&data.key)
            && surface.frames.import.as_ref().is_some_and(|pending| pending.id() == id)
        {
            surface.frames.import = None;
            if let Some(buffer) = buffer.as_ref()
                && frame.is_some()
            {
                surface.frames.next = frame.take();
                surface.accept(buffer.clone());
                return;
            }
        }
        if let Some(buffer) = buffer {
            // A later submission took its place while the driver imported it.
            buffer.destroy();
        } else if let Some(frame) = frame {
            frame.reject();
        }
    }

    event_created_child!(WaylandClientStatePtr, params::ZwpLinuxBufferParamsV1, [
        params::EVT_CREATED_OPCODE => (wl_buffer::WlBuffer, Consumer::default()),
    ]);
}

#[derive(Default)]
pub(super) struct Frames {
    next: Option<ExternalFrame>,
    presentation: OnceCell<Option<Box<Presentation>>>,
    import: Option<params::ZwpLinuxBufferParamsV1>,
    buffers: Vec<(u64, wl_buffer::WlBuffer)>,
    size: Option<[u32; 2]>,
}

fn retire(buffer: wl_buffer::WlBuffer) {
    let mut use_ = buffer.data::<Consumer>().unwrap().0.lock().unwrap();
    if use_.frame.is_some() {
        use_.retired = true;
    } else {
        buffer.destroy();
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.cancel_import();
        for (_, buffer) in self.buffers.drain(..) {
            retire(buffer);
        }
    }
}

impl Frames {
    fn cancel_import(&mut self) {
        if let Some(params) = self.import.take() {
            // The server still owes created or failed. Suppress the
            // fallback for an obsolete frame and return its credit now.
            let frame = params.data::<Import>().unwrap().frame.lock().unwrap().take();
            drop(frame);
        }
    }

    pub(super) fn has_attachment(&self) -> bool {
        self.size.is_some()
    }

    pub(super) fn hide(&mut self) {
        self.cancel_import();
        self.next = None;
        self.size = None;
    }

    pub(super) fn waiting(&self) -> bool {
        self.next.is_some() || self.import.is_some()
    }
}

impl External {
    pub(super) fn queue(&mut self, globals: &Globals, parent: ObjectId, key: u64, frame: ExternalFrame) {
        self.frames.cancel_import();
        if frame.presentation.is_some() {
            self.frames.presentation.get_or_init(|| Presentation::bind(globals));
        }
        self.frames.next = Some(frame);
        if self.place.is_some() {
            self.try_attach(globals, parent, key);
        }
    }

    pub(super) fn try_attach(&mut self, globals: &Globals, parent: ObjectId, key: u64) {
        self.import_frame(&globals.shm, globals.linux_dmabuf.as_ref(), &globals.qh, parent, key);
    }

    fn import_frame(&mut self, shm: &wl_shm::WlShm, dmabuf: Option<&ZwpLinuxDmabufV1>, qh: &QueueHandle<WaylandClientStatePtr>, parent: ObjectId, key: u64) {
        let Some(frame) = self.frames.next.as_ref() else { return };
        if self.frames.import.is_some() {
            return;
        }
        let b = &frame.buffer;
        if let Some((_, buffer)) = self.frames.buffers.iter().find(|(id, _)| *id == b.id) {
            self.submit(buffer.clone());
            return;
        }
        match frame.memory {
            ExternalMemory::Bitmap => {
                let p = &b.planes[0];
                let bytes = p.offset + b.height * p.stride;
                let pool = shm.create_pool(p.fd.as_fd(), bytes as i32, qh, ());
                let format = if b.fourcc == u32::from_le_bytes(*b"AR24") { wl_shm::Format::Argb8888 } else { wl_shm::Format::Xrgb8888 };
                let buffer = pool.create_buffer(p.offset as i32, b.width as i32, b.height as i32, p.stride as i32, format, qh, Consumer::default());
                pool.destroy();
                self.accept(buffer);
            }
            ExternalMemory::DmaBuf => {
                let Some(dmabuf) = dmabuf else {
                    self.frames.next.take().unwrap().reject();
                    return;
                };
                let params = dmabuf.create_params(qh, Import { parent, key, frame: Mutex::new(None) });
                for (i, plane) in b.planes.iter().enumerate() {
                    params.add(plane.fd.as_fd(), i as u32, plane.offset, plane.stride, (b.modifier >> 32) as u32, b.modifier as u32);
                }
                params.create(b.width as i32, b.height as i32, b.fourcc, params::Flags::empty());
                *params.data::<Import>().unwrap().frame.lock().unwrap() = self.frames.next.take();
                self.frames.import = Some(params);
            }
        }
    }

    fn accept(&mut self, buffer: wl_buffer::WlBuffer) {
        let Some(frame) = self.frames.next.as_ref() else {
            buffer.destroy();
            return;
        };
        let limit = if frame.memory == ExternalMemory::Bitmap { 2 } else { 3 };
        while self.frames.buffers.len() >= limit {
            let (_, old) = self.frames.buffers.remove(0);
            retire(old);
        }
        self.frames.buffers.push((frame.buffer.id, buffer.clone()));
        self.submit(buffer);
    }

    fn submit(&mut self, buffer: wl_buffer::WlBuffer) {
        let mut frame = self.frames.next.take().unwrap();
        let mut use_ = buffer.data::<Consumer>().unwrap().0.lock().unwrap();
        if use_.frame.is_some() {
            drop(use_);
            frame.reject();
            return;
        }
        let [w, h] = frame.size;
        let [x, y, width, height] = if self.frames.size == Some(frame.size) && self.attached {
            frame.damage
        } else {
            self.viewport.set_source(0.0, 0.0, w as f64, h as f64);
            self.frames.size = Some(frame.size);
            [0, 0, w as i32, h as i32]
        };
        let id = frame.buffer.id;
        let submitted = frame.submitted.take();
        let mut presentation = frame.presentation.take();
        use_.frame = Some(frame);
        drop(use_);
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage_buffer(x, y, width, height);
        if let Some(Some(source)) = self.frames.presentation.get()
            && let Some(callback) = presentation.take()
        {
            let feedback = Feedback { clock: source.clock.clone(), callback: Mutex::new(Some(callback)) };
            source.manager.feedback(&self.surface, &source.qh, feedback);
        }
        self.surface.commit();
        if let Some(submitted) = submitted {
            submitted(id);
        }
        if let Some(unavailable) = presentation {
            unavailable(FramePresentation::Unavailable);
        }
        self.attached = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExternalBuffer, ExternalPlane};
    use std::{
        fs::File,
        io::{self, Read, Write},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::net::UnixStream,
        },
        sync::{Arc, mpsc},
    };
    use wayland_client::{
        EventQueue, delegate_noop,
        protocol::{wl_compositor, wl_registry, wl_subcompositor, wl_surface},
    };
    use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

    delegate_noop!(WaylandClientStatePtr: ignore wl_registry::WlRegistry);

    /// A private peer receives the kit's actual wire requests. It can hold
    /// a buffer across window close and inject a late release or failure.
    struct Display {
        client: Connection,
        queue: EventQueue<WaylandClientStatePtr>,
        peer: UnixStream,
        parent: wl_surface::WlSurface,
        shm: wl_shm::WlShm,
        dma: ZwpLinuxDmabufV1,
    }

    impl Display {
        fn open() -> (Self, External) {
            let (client, peer) = UnixStream::pair().unwrap();
            peer.set_nonblocking(true).unwrap();
            let client = Connection::from_socket(client).unwrap();
            let queue = client.new_event_queue();
            let qh = queue.handle();
            let registry = client.display().get_registry(&qh, ());
            let compositor: wl_compositor::WlCompositor = registry.bind(1, 4, &qh, ());
            let subs: wl_subcompositor::WlSubcompositor = registry.bind(2, 1, &qh, ());
            let viewporter: wp_viewporter::WpViewporter = registry.bind(3, 1, &qh, ());
            let shm = registry.bind(4, 1, &qh, ());
            let dma = registry.bind(5, 3, &qh, ());
            let parent = compositor.create_surface(&qh, ());
            let surface = compositor.create_surface(&qh, ());
            let sub = subs.get_subsurface(&surface, &parent, &qh, ());
            let viewport = viewporter.get_viewport(&surface, &qh, ());
            let external = External {
                surface,
                sub,
                viewport,
                place: Some(crate::Bounds::new(crate::point(7, 9), crate::size(5, 4))),
                imported: Vec::new(),
                frames: Frames::default(),
                shown: None,
                attached: false,
            };
            (Self { client, queue, peer, parent, shm, dma }, external)
        }

        fn submit(&self, external: &mut External, frame: ExternalFrame) {
            external.frames.next = Some(frame);
            external.import_frame(&self.shm, Some(&self.dma), &self.queue.handle(), self.parent.id(), 17);
        }

        fn event(&mut self, id: u32, opcode: u16) {
            self.event_args(id, opcode, &[]);
        }

        fn event_args(&mut self, id: u32, opcode: u16, args: &[u32]) {
            let length = 8 + 4 * args.len() as u32;
            self.peer.write_all(&id.to_ne_bytes()).unwrap();
            self.peer.write_all(&((length << 16) | u32::from(opcode)).to_ne_bytes()).unwrap();
            for word in args {
                self.peer.write_all(&word.to_ne_bytes()).unwrap();
            }
            self.queue.prepare_read().unwrap().read().unwrap();
            self.queue.dispatch_pending(&mut WaylandClientStatePtr::detached()).unwrap();
        }

        fn messages(&mut self) -> Vec<(u32, u16, Vec<u32>)> {
            self.client.flush().unwrap();
            let mut bytes = Vec::new();
            assert_eq!(self.peer.read_to_end(&mut bytes).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            let (words, tail) = bytes.as_chunks::<4>();
            assert!(tail.is_empty());
            let mut words = words.iter().copied().map(u32::from_ne_bytes);
            let mut messages = Vec::new();
            while let Some(id) = words.next() {
                let header = words.next().unwrap();
                let args = words.by_ref().take((header >> 18) as usize - 2).collect();
                messages.push((id, header as u16, args));
            }
            messages
        }
    }

    fn buffer(id: u64, bytes: u64, seal: bool, tx: mpsc::Sender<u64>) -> ExternalBuffer {
        // SAFETY: The C string lives through the call and memfd_create
        // returns a new file descriptor on success.
        let fd = unsafe { libc::memfd_create(c"frame".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
        assert!(fd >= 0);
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(bytes).unwrap();
        if seal {
            // SAFETY: F_ADD_SEALS takes this descriptor and an integer mask.
            assert_eq!(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK) }, 0);
        }
        ExternalBuffer {
            id,
            width: 8,
            height: 8,
            fourcc: u32::from_le_bytes(*b"XR24"),
            modifier: 0,
            planes: vec![ExternalPlane { fd: Arc::new(file.into()), offset: 16, stride: 32 }],
            released: Arc::new(move |key| {
                let _ = tx.send(key);
            }),
        }
    }

    #[test]
    fn display_feedback_follows_each_commit_even_after_the_buffer_is_reused() {
        let (mut display, mut external) = Display::open();
        let qh = display.queue.handle();
        let clock = Arc::new(OnceLock::new());
        let manager: wp_presentation::WpPresentation = display.client.display().get_registry(&qh, ()).bind(6, 1, &qh, clock.clone());
        let source = manager.id().protocol_id();
        external.frames.presentation.get_or_init(|| Some(Box::new(Presentation { manager, clock, qh })));
        display.messages();
        display.event_args(source, wp_presentation::EVT_CLOCK_ID_OPCODE, &[libc::CLOCK_MONOTONIC as u32]);

        let (release, released) = mpsc::channel();
        let (send, outcomes) = mpsc::channel();
        let bitmap = buffer(1, 272, true, release);
        let surface = external.surface.id().protocol_id();
        let [first, second] = [1, 2].map(|ticket| {
            let frame = ExternalFrame::checked(bitmap.clone(), ExternalMemory::Bitmap, [5, 4], [0; 4], Arc::new(|_| panic!())).unwrap();
            let reply = send.clone();
            display.submit(&mut external, frame.on_presentation(move |result| reply.send((ticket, result)).unwrap()));
            let requests = display.messages();
            let mut attached = 0;
            let mut report = 0;
            for (object, opcode, args) in requests {
                match (object, opcode) {
                    (id, wl_surface::REQ_ATTACH_OPCODE) if id == surface => attached = args[0],
                    (id, wp_presentation::REQ_FEEDBACK_OPCODE) if id == source => {
                        assert_eq!(args[0], surface);
                        report = args[1];
                    }
                    (id, wl_surface::REQ_COMMIT_OPCODE) if id == surface => assert_ne!(report, 0),
                    _ => {}
                }
            }
            display.event(attached, wl_buffer::EVT_RELEASE_OPCODE);
            assert_eq!(released.try_recv(), Ok(1));
            assert!(outcomes.try_recv().is_err());
            report
        });

        display.event(second, feedback::EVT_DISCARDED_OPCODE);
        assert!(matches!(outcomes.try_recv(), Ok((2, FramePresentation::Discarded))));
        let flags = (feedback::Kind::HwClock | feedback::Kind::HwCompletion).bits();
        display.event_args(first, feedback::EVT_PRESENTED_OPCODE, &[1, 42, 567, 0, 0, 0, flags]);
        let (1, FramePresentation::Presented { at, hardware: true }) = outcomes.try_recv().unwrap() else { panic!("Wrong frame or clock") };
        assert_eq!(at, Duration::new((1 << 32) + 42, 567));
    }

    #[test]
    fn a_bitmap_cannot_shrink_or_run_off_the_end_of_its_pool_or_crop() {
        let (tx, rx) = mpsc::channel();
        for (index, (bytes, seal, width)) in [(272, false, 5), (271, true, 5), (272, true, 9)].into_iter().enumerate() {
            let id = index as u64;
            let frame = ExternalFrame::checked(buffer(id, bytes, seal, tx.clone()), ExternalMemory::Bitmap, [width, 4], [0; 4], Arc::new(|_| panic!()));
            assert!(frame.is_err());
            assert_eq!(rx.try_recv(), Ok(id));
        }
    }

    #[test]
    fn a_cropped_bitmap_damages_only_visible_pixels_and_survives_close_until_release() {
        let (mut display, mut external) = Display::open();
        let (tx, rx) = mpsc::channel();
        let (submitted, commits) = mpsc::channel();
        let surface = external.surface.id().protocol_id();
        let viewport = external.viewport.id().protocol_id();
        for id in 1..=2 {
            let frame = ExternalFrame::checked(buffer(id, 272, true, tx.clone()), ExternalMemory::Bitmap, [5, 4], [-2, 1, 5, 15], Arc::new(|_| panic!())).unwrap();
            let signal = submitted.clone();
            display.submit(&mut external, frame.on_submit(move |key| signal.send(key).unwrap()));
            assert_eq!(commits.try_recv(), Ok(id));
            let messages = display.messages();
            if id == 1 {
                assert!(messages.contains(&(viewport, wp_viewport::REQ_SET_SOURCE_OPCODE, vec![0, 0, 5 << 8, 4 << 8])));
            }
            let expected = if id == 1 { vec![0, 0, 5, 4] } else { vec![0, 1, 3, 3] };
            assert!(messages.contains(&(surface, wl_surface::REQ_DAMAGE_BUFFER_OPCODE, expected)));
        }
        let ids = external.frames.buffers.iter().map(|(_, buffer)| buffer.id().protocol_id()).collect::<Vec<_>>();
        let sub = external.sub.id().protocol_id();
        external.destroy();
        assert!(rx.try_recv().is_err());
        let close = display.messages();
        assert!(!close.iter().any(|(id, _, _)| ids.contains(id)));
        // No parent commit follows. The compositor can now apply the
        // detach even if the last resize was still synchronized.
        assert!(close.starts_with(&[
            (sub, wayland_client::protocol::wl_subsurface::REQ_SET_DESYNC_OPCODE, vec![]),
            (surface, wl_surface::REQ_ATTACH_OPCODE, vec![0, 0, 0]),
            (surface, wl_surface::REQ_COMMIT_OPCODE, vec![]),
        ]));
        for (index, &id) in ids.iter().enumerate().rev() {
            display.event(id, wl_buffer::EVT_RELEASE_OPCODE);
            assert_eq!(rx.try_recv(), Ok(index as u64 + 1));
            assert!(display.messages().contains(&(id, wl_buffer::REQ_DESTROY_OPCODE, vec![])));
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn driver_rejection_requests_a_bitmap_and_releases_the_import_without_a_disconnect() {
        let (mut display, mut external) = Display::open();
        let (tx, rx) = mpsc::channel();
        let frame = ExternalFrame::checked(buffer(10, 272, true, tx.clone()), ExternalMemory::DmaBuf, [5, 4], [0; 4], Arc::new(move |id| tx.send(id + 1).unwrap())).unwrap();
        display.submit(&mut external, frame.on_submit(|_| panic!("the driver refused this buffer")));
        let params = external.frames.import.as_ref().unwrap().id().protocol_id();
        assert!(display.messages().iter().any(|(id, opcode, _)| *id == params && *opcode == params::REQ_CREATE_OPCODE));
        assert!(rx.try_recv().is_err());
        display.event(params, params::EVT_FAILED_OPCODE);
        assert_eq!(rx.try_recv(), Ok(11));
        assert_eq!(rx.try_recv(), Ok(10));
        assert!(display.messages().contains(&(params, params::REQ_DESTROY_OPCODE, vec![])));
        assert!(display.client.protocol_error().is_none());
    }
}
