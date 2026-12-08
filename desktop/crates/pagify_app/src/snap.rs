//! **Snap Layouts on Pagify's own maximise button.**
//!
//! Windows only offers its snap layouts (the flyout with halves, quarters and
//! so on) when the pointer is over a part of the window it considers the
//! maximise button — a `WM_NCHITTEST` answering `HTMAXBUTTON`. Pagify draws its
//! own chrome (`with_decorations(false)`), so every point is the client area and
//! Windows offers nothing.
//!
//! This subclasses each window so that the one point Windows needs to know
//! about — the rectangle the maximise/restore button was drawn in last frame —
//! answers `HTMAXBUTTON`, and Windows draws the flyout on the hover itself.
//! **Every other point keeps Windows' own answer** — the resize edges, the
//! 1 px non-client row eframe's shadow makes, the drag area, minimise and
//! close all still reach egui or Windows exactly as they did.
//!
//! The click on the button cannot stay with egui once the point is non-client:
//! the subclass swallows the press and toggles maximised on the release, the
//! same decision [`crate::chrome::window_buttons`] makes. Hover is kept here and
//! read back by the button, so it looks exactly as it did.

use egui::{Pos2, Rect};

/// What Windows' `WM_NCHITTEST` answers.
#[cfg(test)]
pub(crate) const HTCLIENT: i32 = 1;
pub(crate) const HTMAXBUTTON: i32 = 9;

/// The maximise/restore button's rectangle, in physical screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ButtonRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ButtonRect {
    pub(crate) fn contains(&self, at: (i32, i32)) -> bool {
        at.0 >= self.left && at.0 < self.right && at.1 >= self.top && at.1 < self.bottom
    }
}

/// **Points to physical screen pixels.** `inner` is the window's client area in
/// screen points (what egui's viewport reports); `button` is in the same
/// points, from the viewport's own top-left. The answer is what Windows compares
/// the pointer's physical screen position against.
pub(crate) fn screen_rect(inner: Rect, button: Rect, pixels_per_point: f32) -> ButtonRect {
    let to_physical = |p: Pos2| {
        (
            ((inner.min.x + p.x) * pixels_per_point).round() as i32,
            ((inner.min.y + p.y) * pixels_per_point).round() as i32,
        )
    };
    let (left, top) = to_physical(button.min);
    let (right, bottom) = to_physical(button.max);
    ButtonRect { left, top, right, bottom }
}

/// Whether `at` is over the maximise/restore button. This is the one place
/// that answers `HTMAXBUTTON`; everywhere else Windows answers its own hit
/// test, so its shadow row and resize edges keep working.
pub(crate) fn over_button(at: (i32, i32), button: Option<ButtonRect>) -> bool {
    button.is_some_and(|button| button.contains(at))
}

/// One message the subclass cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Message {
    HitTest { at: (i32, i32) },
    ButtonDown { hit: i32 },
    ButtonDoubleClick { hit: i32 },
    ButtonUp { hit: i32 },
    MouseMove { at: (i32, i32) },
    MouseLeave,
}

/// What the caller must do with the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Answer the hit test with this code.
    HitTest(i32),
    /// Do not pass the press on.
    Swallow,
    /// Maximise, or restore when already maximised.
    ToggleMaximised,
    /// Hover changed; repaint. `true` means the pointer is over the button.
    Hover(bool),
    /// Not ours: let Windows and egui have it as before.
    Pass,
}

/// **The message handling, as a plain function over the stored hover state.**
/// A press on `HTMAXBUTTON` is swallowed, a release toggles maximised, a move
/// sets hover and a leave clears it. Anything else is passed on.
pub(crate) fn handle(message: Message, button: Option<ButtonRect>, hovered: &mut bool) -> Outcome {
    match message {
        Message::HitTest { at } => {
            if over_button(at, button) {
                Outcome::HitTest(HTMAXBUTTON)
            } else {
                // **Not ours to answer.** `DefSubclassProc`'s own answer is
                // what keeps the shadow row, the resize edges and the drag area.
                Outcome::Pass
            }
        }
        Message::ButtonDown { hit } => {
            if hit == HTMAXBUTTON {
                Outcome::Swallow
            } else {
                Outcome::Pass
            }
        }
        Message::ButtonDoubleClick { hit } => {
            if hit == HTMAXBUTTON {
                Outcome::Swallow
            } else {
                Outcome::Pass
            }
        }
        Message::ButtonUp { hit } => {
            if hit == HTMAXBUTTON {
                Outcome::ToggleMaximised
            } else {
                Outcome::Pass
            }
        }
        Message::MouseMove { at } => {
            let on = over_button(at, button);
            if on == *hovered {
                Outcome::Pass
            } else {
                *hovered = on;
                Outcome::Hover(on)
            }
        }
        Message::MouseLeave => {
            if *hovered {
                *hovered = false;
                Outcome::Hover(false)
            } else {
                Outcome::Pass
            }
        }
    }
}

/// Remove a window's entry when Windows says it is being destroyed, so a
/// recycled handle is subclassed again rather than treated as already done.
pub(crate) fn forget_in<T>(live: &mut std::collections::HashMap<usize, T>, hwnd: usize) -> bool {
    live.remove(&hwnd).is_some()
}

// -- the subclass itself ------------------------------------------------------

/// **Install the subclass once per window**, when its `HWND` is first known.
/// Asking again is free.
#[cfg(windows)]
pub(crate) fn subclass(hwnd: usize, ctx: egui::Context) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::SetWindowSubclass;
    let Ok(mut live) = live().lock() else { return };
    if live.contains_key(&hwnd) {
        return;
    }
    let installed = unsafe {
        SetWindowSubclass(HWND(hwnd as *mut core::ffi::c_void), Some(proc_), SUBCLASS_ID, 0)
    };
    if installed.as_bool() {
        live.insert(hwnd, Live { button: None, hovered: false, ctx });
    }
}

/// Remember where the button was drawn this frame, for the hit test to use
/// until the next one. Nothing to do on a window with no client area.
#[cfg(windows)]
pub(crate) fn note_button(hwnd: usize, ctx: &egui::Context, button: Rect) {
    let Some(inner) = ctx.input(|i| i.viewport().inner_rect) else { return };
    let physical = screen_rect(inner, button, ctx.pixels_per_point());
    if let Ok(mut live) = live().lock() {
        if let Some(window) = live.get_mut(&hwnd) {
            window.button = Some(physical);
        }
    }
}

/// Whether the subclass last saw the pointer over the maximise button.
#[cfg(windows)]
pub(crate) fn hovered(hwnd: usize) -> Option<bool> {
    live().lock().ok()?.get(&hwnd).map(|window| window.hovered)
}

#[cfg(not(windows))]
pub(crate) fn subclass(_hwnd: usize, _ctx: egui::Context) {}

#[cfg(not(windows))]
pub(crate) fn note_button(_hwnd: usize, _ctx: &egui::Context, _button: Rect) {}

#[cfg(not(windows))]
pub(crate) fn hovered(_hwnd: usize) -> Option<bool> {
    None
}

#[cfg(windows)]
struct Live {
    button: Option<ButtonRect>,
    hovered: bool,
    ctx: egui::Context,
}

#[cfg(windows)]
fn live() -> &'static std::sync::Mutex<std::collections::HashMap<usize, Live>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static LIVE: OnceLock<Mutex<HashMap<usize, Live>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(windows)]
const SUBCLASS_ID: usize = 0x5041_4746; // "PAGF"

#[cfg(windows)]
fn point_from(lparam: isize) -> (i32, i32) {
    let x = (lparam & 0xffff) as u16 as i16 as i32;
    let y = ((lparam >> 16) & 0xffff) as u16 as i16 as i32;
    (x, y)
}

/// Track the non-client mouse so Windows sends `WM_NCMOUSELEAVE` when the
/// pointer leaves the button — the only way hover can be cleared if the pointer
/// moves straight off the window.
#[cfg(windows)]
fn track_leave(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TRACKMOUSEEVENT, TRACKMOUSEEVENT_FLAGS, TME_LEAVE, TME_NONCLIENT,
    };
    let mut track = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TRACKMOUSEEVENT_FLAGS(TME_LEAVE.0 | TME_NONCLIENT.0),
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut track);
    }
}

#[cfg(windows)]
unsafe extern "system" fn proc_(
    hwnd: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, ShowWindow, SW_MAXIMIZE, SW_RESTORE};

    const WM_NCDESTROY: u32 = 0x0082;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_NCMOUSEMOVE: u32 = 0x00A0;
    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const WM_NCLBUTTONUP: u32 = 0x00A2;
    const WM_NCLBUTTONDBLCLK: u32 = 0x00A3;
    const WM_NCMOUSELEAVE: u32 = 0x02A2;

    let key = hwnd.0 as usize;

    // **A destroyed window is forgotten**, or Windows giving that handle to the
    // next window would be told it is already subclassed and it never would be.
    if message == WM_NCDESTROY {
        if let Ok(mut live) = live().lock() {
            forget_in(&mut live, key);
        }
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(proc_), SUBCLASS_ID);
        }
        return DefSubclassProc(hwnd, message, wparam, lparam);
    }

    let at = point_from(lparam.0);
    let Some(ours) = (match message {
        WM_NCHITTEST => Some(Message::HitTest { at }),
        WM_NCMOUSEMOVE => Some(Message::MouseMove { at }),
        WM_NCLBUTTONDOWN => Some(Message::ButtonDown { hit: wparam.0 as i32 }),
        WM_NCLBUTTONDBLCLK => Some(Message::ButtonDoubleClick { hit: wparam.0 as i32 }),
        WM_NCLBUTTONUP => Some(Message::ButtonUp { hit: wparam.0 as i32 }),
        WM_NCMOUSELEAVE => Some(Message::MouseLeave),
        _ => None,
    }) else {
        return DefSubclassProc(hwnd, message, wparam, lparam);
    };

    let (outcome, ctx) = {
        let Ok(mut live) = live().lock() else {
            return DefSubclassProc(hwnd, message, wparam, lparam);
        };
        let Some(window) = live.get_mut(&key) else {
            return DefSubclassProc(hwnd, message, wparam, lparam);
        };
        (handle(ours, window.button, &mut window.hovered), window.ctx.clone())
    };

    match outcome {
        Outcome::HitTest(code) => LRESULT(code as isize),
        Outcome::Swallow => LRESULT(0),
        Outcome::ToggleMaximised => {
            let command = if unsafe { IsZoomed(hwnd) }.as_bool() { SW_RESTORE } else { SW_MAXIMIZE };
            unsafe {
                let _ = ShowWindow(hwnd, command);
            }
            ctx.request_repaint();
            LRESULT(0)
        }
        Outcome::Hover(true) => {
            track_leave(hwnd);
            ctx.request_repaint();
            DefSubclassProc(hwnd, message, wparam, lparam)
        }
        Outcome::Hover(false) => {
            ctx.request_repaint();
            DefSubclassProc(hwnd, message, wparam, lparam)
        }
        Outcome::Pass => DefSubclassProc(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button() -> Option<ButtonRect> {
        Some(ButtonRect { left: 1200, top: 90, right: 1269, bottom: 150 })
    }

    /// **Points to physical screen pixels at a scale and from a window that is
    /// not at the screen's corner.**
    #[test]
    fn the_button_rectangle_is_converted_from_points_to_physical_screen_pixels() {
        let inner = Rect::from_min_size(Pos2::new(100.0, 50.0), egui::vec2(800.0, 600.0));
        let drawn = Rect::from_min_size(Pos2::new(700.0, 10.0), egui::vec2(46.0, 40.0));
        assert_eq!(screen_rect(inner, drawn, 1.5), ButtonRect { left: 1200, top: 90, right: 1269, bottom: 150 });
    }

    /// **Only the maximise rectangle is over the button**; close, minimise,
    /// the drag area and the resize band are not.
    #[test]
    fn only_the_maximise_rectangle_is_over_the_button() {
        assert!(over_button((1200, 90), button()));
        assert!(over_button((1268, 149), button()));
        assert!(!over_button((1269, 149), button()), "one pixel past the right edge");
        assert!(!over_button((1199, 90), button()), "one pixel past the left edge");
        assert!(!over_button((1300, 120), button()), "close");
        assert!(!over_button((1100, 120), button()), "minimise or drag");
        assert!(!over_button((2, 2), button()), "the resize band");
        assert!(!over_button((1200, 90), None), "no button seen yet");
    }

    /// **A point off the button is not ours to answer.** Windows' own hit test
    /// decides it — the 1 px non-client row eframe's shadow makes, the resize
    /// edges, the drag area — and a whole answer of `HTCLIENT` would remove them.
    #[test]
    fn points_outside_the_button_go_back_to_windows_own_hit_test() {
        let mut hovered = false;
        assert_eq!(
            handle(Message::HitTest { at: (1200, 90) }, button(), &mut hovered),
            Outcome::HitTest(HTMAXBUTTON),
            "the button itself is ours"
        );
        assert_eq!(
            handle(Message::HitTest { at: (2, 2) }, button(), &mut hovered),
            Outcome::Pass,
            "the 1 px shadow row and the resize edges must keep Windows' answer"
        );
        assert_eq!(
            handle(Message::HitTest { at: (1300, 120) }, button(), &mut hovered),
            Outcome::Pass,
            "close is not ours to answer"
        );
        assert_eq!(
            handle(Message::HitTest { at: (1200, 90) }, None, &mut hovered),
            Outcome::Pass,
            "no button seen yet: Windows decides"
        );
    }

    /// **A double-click is swallowed like the press it follows**, so the second
    /// release toggles again: down, up (maximise), double-click (swallowed), up
    /// (restore) — the same two toggles egui's button made.
    #[test]
    fn a_double_click_on_the_button_is_swallowed_like_the_press() {
        let mut hovered = false;
        assert_eq!(
            handle(Message::ButtonDoubleClick { hit: HTMAXBUTTON }, button(), &mut hovered),
            Outcome::Swallow
        );
        assert_eq!(
            handle(Message::ButtonDoubleClick { hit: HTCLIENT }, button(), &mut hovered),
            Outcome::Pass
        );
    }

    /// **A destroyed window's entry is gone**, so the next window given that
    /// `HWND` is subclassed rather than skipped.
    #[test]
    fn a_destroyed_window_is_forgotten() {
        let mut live = std::collections::HashMap::new();
        live.insert(7usize, 0u8);
        assert!(forget_in(&mut live, 7), "the entry was not reported as removed");
        assert!(!live.contains_key(&7), "the entry is still there");
        assert!(!forget_in(&mut live, 7), "forgetting a second time said it removed something");
    }

    /// A press is swallowed, a release toggles maximised, a move sets hover and
    /// a leave clears it.
    #[test]
    fn the_messages_swallow_the_press_toggle_on_release_and_track_hover() {
        let mut hovered = false;
        assert_eq!(handle(Message::HitTest { at: (1200, 90) }, button(), &mut hovered), Outcome::HitTest(HTMAXBUTTON));
        assert_eq!(
            handle(Message::ButtonDown { hit: HTMAXBUTTON }, button(), &mut hovered),
            Outcome::Swallow
        );
        assert_eq!(
            handle(Message::ButtonUp { hit: HTMAXBUTTON }, button(), &mut hovered),
            Outcome::ToggleMaximised
        );
        assert_eq!(handle(Message::MouseMove { at: (1200, 90) }, button(), &mut hovered), Outcome::Hover(true));
        assert!(hovered, "a move onto the button did not set hover");
        assert_eq!(
            handle(Message::MouseMove { at: (1200, 90) }, button(), &mut hovered),
            Outcome::Pass,
            "a second move over the button need not repaint"
        );
        assert_eq!(handle(Message::MouseLeave, button(), &mut hovered), Outcome::Hover(false));
        assert!(!hovered, "leaving did not clear hover");
        assert_eq!(handle(Message::MouseLeave, button(), &mut hovered), Outcome::Pass);
        // Off the button, a press and release are not ours.
        assert_eq!(handle(Message::ButtonDown { hit: HTCLIENT }, button(), &mut hovered), Outcome::Pass);
        assert_eq!(handle(Message::ButtonUp { hit: HTCLIENT }, button(), &mut hovered), Outcome::Pass);
    }
}
