//! What Pagify asks of an X11 desktop itself, beside what winit does: which window is in
//! use, bringing one to the front, and the sign over a window that is held up.
//!
//! On a Wayland desktop this is Xwayland, which `main` asks winit for: Wayland tells no
//! program where its windows are, and carrying a tab to another window needs that.

use std::sync::OnceLock;
use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_WM_PID,
        _NET_WM_PING,
        WM_PROTOCOLS,
    }
}

struct Desk {
    conn: RustConnection,
    root: Window,
    depth: u8,
    atoms: Atoms,
}

/// The desktop, over a connection beside winit's. None where there is no X server.
fn desk() -> Option<&'static Desk> {
    static DESK: OnceLock<Option<Desk>> = OnceLock::new();
    DESK.get_or_init(|| {
        let (conn, at) = x11rb::connect(None).ok()?;
        let atoms = Atoms::new(&conn).ok()?.reply().ok()?;
        let screen = &conn.setup().roots[at];
        let (root, depth) = (screen.root, screen.root_depth);
        Some(Desk { conn, root, depth, atoms })
    })
    .as_ref()
}

impl Desk {
    fn numbers(&self, of: Window, name: Atom, kind: AtomEnum) -> Vec<u32> {
        let asked = self.conn.get_property(false, of, name, kind, 0, 4096).ok();
        let reply = asked.and_then(|asked| asked.reply().ok());
        reply.and_then(|r| r.value32().map(Iterator::collect)).unwrap_or_default()
    }

    fn active(&self) -> Option<Window> {
        self.numbers(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW).first().copied().filter(|w| *w != 0)
    }

    fn is_ours(&self, window: Window) -> bool {
        self.numbers(window, self.atoms._NET_WM_PID, AtomEnum::CARDINAL).first() == Some(&std::process::id())
    }
}

/// The window in use, if it is one of Pagify's.
pub(crate) fn active_window() -> Option<usize> {
    let desk = desk()?;
    desk.active().filter(|w| desk.is_ours(*w)).map(|w| w as usize)
}

/// Bring `window` to the front, out of the panel if it was minimised. False when it is no
/// longer a window. Asked as a taskbar asks, which a desktop does without a click to show.
pub(crate) fn raise(window: usize) -> bool {
    let Some(desk) = desk() else { return false };
    let window = window as Window;
    if !desk.conn.get_window_attributes(window).is_ok_and(|asked| asked.reply().is_ok()) {
        return false;
    }
    let ask = ClientMessageEvent::new(32, window, desk.atoms._NET_ACTIVE_WINDOW, [2, x11rb::CURRENT_TIME, 0, 0, 0]);
    let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    desk.conn.send_event(false, desk.root, to, ask).is_ok() && desk.conn.sync().is_ok()
}

/// Take Pagify's windows off the screen, for an update as it closes: they are no longer
/// drawn, and a click on one put it over what the update says or asks.
pub(crate) fn hide_ours() {
    let Some(desk) = desk() else { return };
    for window in desk.numbers(desk.root, desk.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW) {
        if desk.is_ours(window) {
            let _ = desk.conn.unmap_window(window);
        }
    }
    let _ = desk.conn.sync();
}

/// No "Pagify is not responding" from the desktop over work that takes long: the sign says
/// what it is doing. Windows is told the same (`DisableProcessWindowsGhosting`).
pub(crate) fn never_called_stuck(window: usize) {
    let Some(desk) = desk() else { return };
    let window = window as Window;
    let mut answers = desk.numbers(window, desk.atoms.WM_PROTOCOLS, AtomEnum::ATOM);
    let had = answers.len();
    answers.retain(|a| *a != desk.atoms._NET_WM_PING);
    if answers.len() != had {
        let _ = desk.conn.change_property32(PropMode::REPLACE, window, desk.atoms.WM_PROTOCOLS, AtomEnum::ATOM, &answers);
        let _ = desk.conn.flush();
    }
}

/// How much work this program has done, of all its threads. One that waits — for a file
/// dialog, say — does none.
pub(crate) fn worked() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // Safety: it only fills in what it is given.
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// The sign's window, over one of Pagify's. Gone when dropped.
pub(crate) struct Sign {
    window: Window,
    gc: Gcontext,
    size: (u16, u16),
}

impl Sign {
    /// `size` pixels, its lower edge `up` above that of `over`, in the middle.
    pub(crate) fn over(over: usize, size: (u16, u16), up: i32, corner: i32) -> Option<Sign> {
        let desk = desk()?;
        let conn = &desk.conn;
        let on = conn.get_geometry(over as Window).ok()?.reply().ok()?;
        let at = conn.translate_coordinates(over as Window, desk.root, 0, 0).ok()?.reply().ok()?;
        let x = at.dst_x + (on.width as i16 - size.0 as i16) / 2;
        let y = at.dst_y as i32 + on.height as i32 - up - size.1 as i32;
        let (window, gc) = (conn.generate_id().ok()?, conn.generate_id().ok()?);
        // Past the window manager: it takes no focus and gets no frame.
        let how = CreateWindowAux::new().override_redirect(1).border_pixel(0);
        conn.create_window(desk.depth, window, desk.root, x, y as i16, size.0, size.1, 0, WindowClass::INPUT_OUTPUT, 0, &how).ok()?;
        conn.create_gc(gc, window, &CreateGCAux::new()).ok()?;
        let rows: Vec<Rectangle> = (0..size.1 as i32)
            .map(|row| {
                let from_edge = row.min(size.1 as i32 - 1 - row);
                let deep = (corner - from_edge).max(0) as f32;
                let cut = (corner as f32 - ((corner * corner) as f32 - deep * deep).max(0.0).sqrt()).round() as i16;
                Rectangle { x: cut, y: row as i16, width: size.0 - 2 * cut as u16, height: 1 }
            })
            .collect();
        let _ = conn.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::UNSORTED, window, 0, 0, &rows);
        // The pointer goes through it.
        let _ = conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, window, 0, 0, &[]);
        conn.map_window(window).ok()?;
        conn.flush().ok()?;
        Some(Sign { window, gc, size })
    }

    /// `rgba` is the whole sign, row by row.
    pub(crate) fn show(&self, rgba: &[u8]) {
        let Some(desk) = desk() else { return };
        // As every X server in use takes it: blue, green, red, nothing.
        let bytes: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 0]).collect();
        let _ = desk.conn.put_image(ImageFormat::Z_PIXMAP, self.window, self.gc, self.size.0, self.size.1, 0, 0, 0, desk.depth, &bytes);
        let _ = desk.conn.sync();
        while let Ok(Some(_)) = desk.conn.poll_for_event() {}
    }
}

impl Drop for Sign {
    fn drop(&mut self) {
        if let Some(desk) = desk() {
            let _ = desk.conn.free_gc(self.gc);
            let _ = desk.conn.destroy_window(self.window);
            let _ = desk.conn.flush();
        }
    }
}
