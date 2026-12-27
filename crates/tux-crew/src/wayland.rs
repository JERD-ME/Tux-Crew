// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the window needs from Wayland and winit has no function for. It uses winit's own connection, with a queue of its own.

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;

use egui::IconData;
use nix::sys::memfd::{MFdFlags, memfd_create};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::{self, XdgActivationV1};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1};
use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_v1::{self, XdgToplevelIconV1};
use winit::platform::wayland::WindowExtWayland;
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

/// Nothing that is asked here has an answer that matters.
struct Nobody;

impl Dispatch<WlRegistry, GlobalListContents> for Nobody {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

macro_rules! no_answers {
    ($($of:ident :: $event:path),+ $(,)?) => { $(impl Dispatch<$of, ()> for Nobody {
        fn event(_: &mut Self, _: &$of, _: $event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
    })+ };
}
no_answers!(
    XdgActivationV1::xdg_activation_v1::Event,
    XdgToplevelIconManagerV1::xdg_toplevel_icon_manager_v1::Event,
    XdgToplevelIconV1::xdg_toplevel_icon_v1::Event,
    WlShm::wl_shm::Event,
    WlShmPool::wl_shm_pool::Event,
    WlBuffer::wl_buffer::Event,
);

pub struct Wayland {
    connection: Connection,
    queue: EventQueue<Nobody>,
    offers: GlobalList,
}

impl Wayland {
    /// None on X11.
    pub fn of(display: &impl HasDisplayHandle) -> Option<Wayland> {
        let RawDisplayHandle::Wayland(handle) = display.display_handle().ok()?.as_raw() else { return None };
        // SAFETY: winit's connection stays open for as long as its event loop, and that ends after the window, which has this
        let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (offers, queue) = registry_queue_init::<Nobody>(&connection).ok()?;
        Some(Wayland { connection, queue, offers })
    }

    /// Does the desktop draw frames around windows that ask for one? GNOME doesn't.
    pub fn draws_frames(&self) -> bool {
        self.offers.contents().with_list(|all| all.iter().any(|one| one.interface == "zxdg_decoration_manager_v1"))
    }

    /// Gives the window its picture, for the desktops that take one from the window itself, such as Plasma. All others only show the one of the entry
    /// in the app menu. It comes into view with what the window draws next. None: this desktop doesn't take it.
    pub fn wear(&self, window: &impl WindowExtWayland, pictures: &[IconData]) -> Option<()> {
        // SAFETY: it belongs to the window, which is there now, and to the same connection
        let id = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), window.xdg_toplevel()?.as_ptr().cast()) }.ok()?;
        self.dress(&XdgToplevel::from_id(&self.connection, id).ok()?, pictures)
    }

    fn dress(&self, window: &XdgToplevel, pictures: &[IconData]) -> Option<()> {
        let queue = self.queue.handle();
        let manager: XdgToplevelIconManagerV1 = self.offers.bind(&queue, 1..=1, ()).ok()?;
        let shared: WlShm = self.offers.bind(&queue, 1..=1, ()).ok()?;
        // blue, green, red and how much of it covers what is behind, which the colours are already multiplied with
        let shade = |c: u8, cover: u8| ((u16::from(c) * u16::from(cover) + 127) / 255) as u8;
        let dots = |one: &IconData| {
            one.rgba.chunks_exact(4).flat_map(|p| [shade(p[2], p[3]), shade(p[1], p[3]), shade(p[0], p[3]), p[3]]).collect::<Vec<u8>>()
        };
        let bytes: Vec<u8> = pictures.iter().flat_map(dots).collect();
        let mut memory = File::from(memfd_create(c"icon", MFdFlags::MFD_CLOEXEC).ok()?);
        memory.write_all(&bytes).ok()?;
        let pool = shared.create_pool(memory.as_fd(), i32::try_from(bytes.len()).ok()?, &queue, ());
        let icon = manager.create_icon(&queue, ());
        let (mut buffers, mut at) = (vec![], 0);
        for one in pictures {
            let side = one.width as i32;
            let buffer = pool.create_buffer(at, side, side, side * 4, wl_shm::Format::Argb8888, &queue, ());
            icon.add_buffer(&buffer, 1);
            buffers.push(buffer);
            at += side * side * 4;
        }
        manager.set_icon(window, Some(&icon));
        icon.destroy();
        buffers.iter().for_each(WlBuffer::destroy);
        pool.destroy();
        manager.destroy();
        self.connection.flush().ok()
    }

    /// Brings the window to the front, with the permission that someone got when they were clicked.
    pub fn activate(&self, window: &impl HasWindowHandle, token: &str) -> Option<()> {
        let RawWindowHandle::Wayland(handle) = window.window_handle().ok()?.as_raw() else { return None };
        // SAFETY: the surface belongs to the window, which is there now, and to the same connection
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }.ok()?;
        let surface = WlSurface::from_id(&self.connection, id).ok()?;
        let activation: XdgActivationV1 = self.offers.bind(&self.queue.handle(), 1..=1, ()).ok()?;
        activation.activate(token.to_string(), &surface);
        activation.destroy();
        self.connection.flush().ok()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::FileExt;
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};

    use wayland_client::protocol::wl_compositor::{self, WlCompositor};
    use wayland_client::protocol::wl_surface;
    use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
    use wayland_protocols::xdg::shell::client::xdg_toplevel;
    use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

    use super::*;

    no_answers!(
        WlCompositor::wl_compositor::Event,
        WlSurface::wl_surface::Event,
        XdgWmBase::xdg_wm_base::Event,
        XdgSurface::xdg_surface::Event,
        XdgToplevel::xdg_toplevel::Event,
    );

    /// A desktop that takes a window and its picture, and writes down what it gets.
    mod desktop {
        use std::os::fd::OwnedFd;
        use std::sync::{Arc, Mutex};

        use wayland_protocols::xdg::shell::server::{xdg_surface, xdg_toplevel, xdg_wm_base};
        use wayland_protocols::xdg::toplevel_icon::v1::server::{xdg_toplevel_icon_manager_v1 as manager, xdg_toplevel_icon_v1 as icon};
        use wayland_server::protocol::{wl_buffer, wl_compositor, wl_region, wl_shm, wl_shm_pool, wl_surface};
        use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New};

        #[derive(Default)]
        pub struct Seen {
            pub memory: Option<OwnedFd>,
            pub buffers: Vec<(i32, i32, i32, i32)>,
            pub scales: Vec<i32>,
            pub set: bool,
        }
        pub struct Desktop(pub Arc<Mutex<Seen>>);

        macro_rules! offers {
            ($($of:path),+ $(,)?) => { $(impl GlobalDispatch<$of, ()> for Desktop {
                fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, one: New<$of>, (): &(), init: &mut DataInit<'_, Self>) {
                    init.init(one, ());
                }
            })+ };
        }
        offers!(wl_compositor::WlCompositor, wl_shm::WlShm, xdg_wm_base::XdgWmBase, manager::XdgToplevelIconManagerV1);

        macro_rules! hears {
            ($($of:path, $asked:path, |$me:ident, $what:ident, $init:ident| $then:expr;)+) => { $(impl Dispatch<$of, ()> for Desktop {
                fn request($me: &mut Desktop, _: &Client, _: &$of, $what: $asked, (): &(), _: &DisplayHandle, $init: &mut DataInit<'_, Self>) {
                    $then
                }
            })+ };
        }
        hears!(
            wl_compositor::WlCompositor, wl_compositor::Request, |_me, what, init| match what {
                wl_compositor::Request::CreateSurface { id } => drop(init.init(id, ())),
                wl_compositor::Request::CreateRegion { id } => drop(init.init(id, ())),
                _ => {}
            };
            wl_region::WlRegion, wl_region::Request, |_me, _what, _init| {};
            wl_surface::WlSurface, wl_surface::Request, |_me, _what, _init| {};
            xdg_wm_base::XdgWmBase, xdg_wm_base::Request, |_me, what, init| if let xdg_wm_base::Request::GetXdgSurface { id, .. } = what {
                init.init(id, ());
            };
            xdg_surface::XdgSurface, xdg_surface::Request, |_me, what, init| if let xdg_surface::Request::GetToplevel { id } = what {
                init.init(id, ());
            };
            xdg_toplevel::XdgToplevel, xdg_toplevel::Request, |_me, _what, _init| {};
            wl_shm::WlShm, wl_shm::Request, |me, what, init| if let wl_shm::Request::CreatePool { id, fd, .. } = what {
                me.0.lock().unwrap().memory = Some(fd);
                init.init(id, ());
            };
            wl_shm_pool::WlShmPool, wl_shm_pool::Request, |me, what, init| {
                if let wl_shm_pool::Request::CreateBuffer { id, offset, width, height, stride, .. } = what {
                    me.0.lock().unwrap().buffers.push((offset, width, height, stride));
                    init.init(id, ());
                }
            };
            wl_buffer::WlBuffer, wl_buffer::Request, |_me, _what, _init| {};
            manager::XdgToplevelIconManagerV1, manager::Request, |me, what, init| match what {
                manager::Request::CreateIcon { id } => drop(init.init(id, ())),
                manager::Request::SetIcon { icon, .. } => me.0.lock().unwrap().set = icon.is_some(),
                _ => {}
            };
            icon::XdgToplevelIconV1, icon::Request, |me, what, _init| if let icon::Request::AddBuffer { scale, .. } = what {
                me.0.lock().unwrap().scales.push(scale);
            };
        );
    }

    #[test]
    fn the_desktop_gets_the_picture_of_the_window() {
        use wayland_protocols::xdg::shell::server::xdg_wm_base::XdgWmBase as Shell;
        use wayland_protocols::xdg::toplevel_icon::v1::server::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1 as Manager;
        use wayland_server::protocol::{wl_compositor::WlCompositor as Compositor, wl_shm::WlShm as Shared};

        let seen = Arc::new(Mutex::new(desktop::Seen::default()));
        let (here, there) = UnixStream::pair().unwrap();
        let mut display = wayland_server::Display::<desktop::Desktop>::new().unwrap();
        let mut handle = display.handle();
        handle.create_global::<desktop::Desktop, Compositor, ()>(4, ());
        handle.create_global::<desktop::Desktop, Shared, ()>(1, ());
        handle.create_global::<desktop::Desktop, Shell, ()>(1, ());
        handle.create_global::<desktop::Desktop, Manager, ()>(1, ());
        handle.insert_client(there, Arc::new(())).unwrap();
        let mut state = desktop::Desktop(seen.clone());
        std::thread::spawn(move || {
            loop {
                display.dispatch_clients(&mut state).unwrap();
                display.flush_clients().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        let connection = Connection::from_socket(here).unwrap();
        let (offers, queue) = registry_queue_init::<Nobody>(&connection).unwrap();
        let mut wayland = Wayland { connection, queue, offers };
        let handle = wayland.queue.handle();
        let compositor: WlCompositor = wayland.offers.bind(&handle, 1..=4, ()).unwrap();
        let shell: XdgWmBase = wayland.offers.bind(&handle, 1..=1, ()).unwrap();
        let window = shell.get_xdg_surface(&compositor.create_surface(&handle, ()), &handle, ()).get_toplevel(&handle, ());

        let small = IconData { rgba: [200, 100, 50, 255, 200, 100, 50, 0].repeat(2), width: 2, height: 2 };
        let one = IconData { rgba: vec![255, 0, 10, 128], width: 1, height: 1 };
        assert_eq!(wayland.dress(&window, &[small, one]), Some(()));
        wayland.queue.roundtrip(&mut Nobody).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!((&seen.buffers[..], &seen.scales[..], seen.set), (&[(0, 2, 2, 8), (16, 1, 1, 4)][..], &[1, 1][..], true));
        let mut bytes = [0; 20];
        File::from(seen.memory.as_ref().unwrap().try_clone().unwrap()).read_exact_at(&mut bytes, 0).unwrap();
        assert_eq!(bytes, [50, 100, 200, 255, 0, 0, 0, 0, 50, 100, 200, 255, 0, 0, 0, 0, 5, 0, 128, 128]);
    }
}
