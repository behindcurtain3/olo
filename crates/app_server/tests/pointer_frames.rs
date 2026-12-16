//! A client's own pointer and the icon it drags get their frame
//! callbacks. A client that animates either one draws its next picture
//! when the callback of the last has come, so without it the pointer
//! stays at its first picture.

#[path = "../../../tools/dev/test_dir.rs"]
pub mod test_dir;

mod headless;
use headless::{Server, pump_until};

use std::{
    fs::File,
    os::{fd::AsFd, unix::net::UnixStream},
    time::Instant,
};

use olo_protocol::{Reply, Request, SyntheticEvent};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    protocol::{wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

const APP: &str = "olo.test.pointer-frames";
const BTN_LEFT: u32 = 0x110;
/// The window's size and the size of its pointer and drag icon, in pixels.
const WINDOW: i32 = 400;
const PICTURE: i32 = 24;

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    data: Option<wl_data_device_manager::WlDataDeviceManager>,
    configured: bool,
    /// The serials of the pointer's last entry and last press.
    entered: Option<u32>,
    pressed: Option<u32>,
    /// The surfaces whose frame callbacks have come.
    framed: Vec<Picture>,
    synced: bool,
}

/// Whose frame callback it is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Picture {
    Window,
    Pointer,
    DragIcon,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(c: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => c.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_shm" => c.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => c.wm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => c.seat = Some(registry.bind(name, version.min(5), qh, ())),
                "wl_data_device_manager" => c.data = Some(registry.bind(name, version.min(3), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(_: &mut Self, wm: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(c: &mut Self, xdg: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            c.configured = true;
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(c: &mut Self, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter { serial, .. } => c.entered = Some(serial),
            wl_pointer::Event::Button { serial, .. } => c.pressed = Some(serial),
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, Picture> for Client {
    fn event(c: &mut Self, _: &wl_callback::WlCallback, _: wl_callback::Event, picture: &Picture, _: &Connection, _: &QueueHandle<Self>) {
        c.framed.push(*picture);
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Client {
    fn event(c: &mut Self, _: &wl_callback::WlCallback, _: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        c.synced = true;
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Client {
    fn event(_: &mut Self, _: &wl_data_device::WlDataDevice, _: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}

    wayland_client::event_created_child!(Client, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(Client: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(Client: ignore wl_data_source::WlDataSource);
delegate_noop!(Client: ignore wl_data_offer::WlDataOffer);

/// Draws on `surface` and asks when to draw its next picture, as an
/// animated pointer does. Then asks the same for `window`: the display's
/// frame that answers the window is one `surface` was in too.
fn draw(surface: &wl_surface::WlSurface, picture: Picture, window: &wl_surface::WlSurface, pool: &wl_shm_pool::WlShmPool, qh: &QueueHandle<Client>) {
    let buffer = pool.create_buffer(0, PICTURE, PICTURE, PICTURE * 4, wl_shm::Format::Xrgb8888, qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, PICTURE, PICTURE);
    surface.frame(qh, picture);
    surface.commit();
    window.damage_buffer(0, 0, WINDOW, WINDOW);
    window.frame(qh, Picture::Window);
    window.commit();
}

/// Waits for the window's frame callback and a round trip after it, then
/// takes the callbacks that came.
fn framed(conn: &Connection, queue: &mut EventQueue<Client>, client: &mut Client, deadline: Instant) -> Vec<Picture> {
    pump_until(deadline, queue, client, "the window's frame callback", |c| c.framed.contains(&Picture::Window));
    client.synced = false;
    let _cb = conn.display().sync(&queue.handle(), ());
    pump_until(deadline, queue, client, "a round trip", |c| c.synced);
    std::mem::take(&mut client.framed)
}

#[test]
fn a_clients_pointer_and_drag_icon_are_told_when_to_draw() {
    let server = Server::start();
    let conn = Connection::from_socket(UnixStream::connect(&server.wayland).unwrap()).unwrap();
    let mut queue: EventQueue<Client> = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
    let _registry = conn.display().get_registry(&qh, ());
    let _registered = conn.display().sync(&qh, ());
    pump_until(server.deadline, &mut queue, &mut client, "the Wayland globals", |c| c.synced);

    let compositor = client.compositor.clone().unwrap();
    let file: File = tempfile::tempfile_in(server.dir.path()).unwrap();
    let bytes = WINDOW * WINDOW * 4;
    file.set_len(bytes as u64).unwrap();
    let pool = client.shm.as_ref().unwrap().create_pool(file.as_fd(), bytes, &qh, ());
    let seat = client.seat.clone().unwrap();
    let pointer = seat.get_pointer(&qh, ());

    let window = compositor.create_surface(&qh, ());
    let xdg = client.wm.as_ref().unwrap().get_xdg_surface(&window, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id(APP.into());
    window.commit();
    pump_until(server.deadline, &mut queue, &mut client, "the window's first configure", |c| c.configured);
    let buffer = pool.create_buffer(0, WINDOW, WINDOW, WINDOW * 4, wl_shm::Format::Xrgb8888, &qh, ());
    window.attach(Some(&buffer), 0, 0);
    window.commit();
    client.synced = false;
    let _shown = conn.display().sync(&qh, ());
    pump_until(server.deadline, &mut queue, &mut client, "the window to show", |c| c.synced);
    let Reply::Windows { windows } = server.request(&Request::ListWindows) else { panic!("no windows") };
    let id = windows.iter().find(|w| w.app_id == APP).expect("the test's window").id;

    // The pointer comes over the window, which gives it a picture.
    server.ask(Request::Synthetic { events: vec![SyntheticEvent::MoveOn { window: id, x: 60.0, y: 60.0 }] });
    pump_until(server.deadline, &mut queue, &mut client, "the pointer to enter the window", |c| c.entered.is_some());
    let own_pointer = compositor.create_surface(&qh, ());
    pointer.set_cursor(client.entered.unwrap(), Some(&own_pointer), 0, 0);
    // The first callback alone can come from Smithay's fallback for an
    // off-screen surface. Each new picture needs the next display frame.
    for frame in 1..=4 {
        draw(&own_pointer, Picture::Pointer, &window, &pool, &qh);
        let told = framed(&conn, &mut queue, &mut client, server.deadline);
        assert!(told.contains(&Picture::Pointer), "pointer missed frame {frame}: {told:?}");
    }

    pointer.set_cursor(client.entered.unwrap(), None, 0, 0);
    draw(&own_pointer, Picture::Pointer, &window, &pool, &qh);
    assert_eq!(framed(&conn, &mut queue, &mut client, server.deadline), [Picture::Window], "the old pointer is hidden");

    // A press there starts a drag with an icon.
    let device = client.data.as_ref().unwrap().get_data_device(&seat, &qh, ());
    let source = client.data.as_ref().unwrap().create_data_source(&qh, ());
    source.offer("text/plain".into());
    server.ask(Request::Synthetic { events: vec![SyntheticEvent::Button { button: BTN_LEFT, pressed: true }] });
    pump_until(server.deadline, &mut queue, &mut client, "the press", |c| c.pressed.is_some());
    let icon = compositor.create_surface(&qh, ());
    device.start_drag(Some(&source), &window, Some(&icon), client.pressed.unwrap());
    for frame in 1..=4 {
        draw(&icon, Picture::DragIcon, &window, &pool, &qh);
        let told = framed(&conn, &mut queue, &mut client, server.deadline);
        assert!(told.contains(&Picture::DragIcon), "drag icon missed frame {frame}: {told:?}");
    }
}
