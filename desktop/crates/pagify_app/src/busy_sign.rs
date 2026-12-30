//! A loading bar for work that holds the window up, drawn by a thread that is not held up.
//!
//! **Asked for from use (2026-12-24): "app stopped responding for a few seconds and froze. add
//! the loading bar everywhere when ever the app takes times to do a task".** What is known to
//! take seconds is done aside ([`crate::waiting`]) and the window draws its own bar. Everything
//! else runs inside a frame, and a window inside a frame can draw nothing. So a thread watches
//! the frames: one that goes on for more than a moment, in a window that no longer answers, gets
//! this bar over it, whatever it is that takes the time. No list of slow tasks to keep.
//!
//! ponytail: Windows and X11 only, and the window itself still takes no clicks meanwhile. Work that
//! turns out to be slow on real files belongs in `PagifyApp::aside`.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Shorter than this is not worth a sign that flashes past.
const A_MOMENT: Duration = Duration::from_millis(400);

/// When the frame under way began, in milliseconds of [`now`]; 0 between frames.
static FRAME: AtomicU64 = AtomicU64::new(0);
/// The first window's `HWND`, once it has one.
static WINDOW: AtomicUsize = AtomicUsize::new(0);
/// What is being done in this frame, for the sign to say.
static WHAT: Mutex<String> = Mutex::new(String::new());

fn now() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Something that may take seconds starts, in this frame: "Opening the text".
pub(crate) fn doing(what: impl Into<String>) {
    *WHAT.lock().unwrap_or_else(|e| e.into_inner()) = what.into();
}

pub(crate) fn frame_begins() {
    doing("");
    FRAME.store(now(), Ordering::Relaxed);
}

pub(crate) fn frame_ends(window: Option<usize>) {
    FRAME.store(0, Ordering::Relaxed);
    WINDOW.store(window.unwrap_or(0), Ordering::Relaxed);
}

/// How long the frame under way has been going on.
fn held_up() -> Option<Duration> {
    let began = FRAME.load(Ordering::Relaxed);
    (began != 0).then(|| Duration::from_millis(now().saturating_sub(began)))
}

fn words(gone: Duration) -> String {
    let what = WHAT.lock().unwrap_or_else(|e| e.into_inner());
    let what = if what.is_empty() { "Working" } else { what.as_str() };
    format!("{what}, {} s", gone.as_secs())
}

/// The part of the bar that is filled: a piece that runs along it, for how far it is is not known.
pub(crate) fn running_piece(gone: Duration) -> std::ops::RangeInclusive<f32> {
    let at = gone.as_secs_f32() / 1.6 % 1.0 * 1.3;
    (at - 0.3).max(0.0)..=at.min(1.0)
}

/// How many pixels a point is on this screen, as bits.
#[cfg(target_os = "linux")]
static SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn drawn_at(_scale: f32) {
    #[cfg(target_os = "linux")]
    SCALE.store(_scale.to_bits(), Ordering::Relaxed);
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub(crate) fn watch() {}

/// Watch the frames from now on.
#[cfg(target_os = "linux")]
pub(crate) fn watch() {
    let _ = std::thread::Builder::new().name("busy sign".into()).spawn(|| {
        let mut worked = crate::x11::worked();
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let before = std::mem::replace(&mut worked, crate::x11::worked());
            // A file dialog holds its frame up too, and there Pagify does nothing meanwhile.
            let working = worked.saturating_sub(before) >= Duration::from_millis(20);
            if working && held_up().is_some_and(|gone| gone >= A_MOMENT) {
                if let Some(over) = crate::x11::active_window() {
                    show_until_it_answers(over);
                }
            }
        }
    });
}

/// The sign, near the bottom of `over`, where the window's own is, until its frame ends or
/// another program comes to the front.
#[cfg(target_os = "linux")]
fn show_until_it_answers(over: usize) {
    let scale = f32::from_bits(SCALE.load(Ordering::Relaxed)).clamp(1.0, 4.0);
    let px = |v: f32| (v * scale).round();
    let size = (px(264.0) as u16, px(50.0) as u16);
    let Some(sign) = crate::x11::Sign::over(over, size, px(64.0) as i32, px(6.0) as i32) else { return };
    let mut turn = 0u32;
    while let Some(gone) = held_up().filter(|gone| *gone >= A_MOMENT) {
        if turn % 8 == 7 && crate::x11::active_window() != Some(over) {
            break;
        }
        turn += 1;
        sign.show(&picture(size, scale, &words(gone), running_piece(gone)));
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The sign as pixels, red, green, blue and alpha.
#[cfg(target_os = "linux")]
fn picture((wide, tall): (u16, u16), scale: f32, words: &str, piece: std::ops::RangeInclusive<f32>) -> Vec<u8> {
    use crate::theme;
    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};
    struct Pen(PathBuilder);
    impl ttf_parser::OutlineBuilder for Pen {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.move_to(x, y);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.line_to(x, y);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.quad_to(x1, y1, x, y);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.cubic_to(x1, y1, x2, y2, x, y);
        }
        fn close(&mut self) {
            self.0.close();
        }
    }
    let ink = |c: egui::Color32| Color::from_rgba8(c.r(), c.g(), c.b(), 255);
    let paint = |c| {
        let mut paint = Paint::default();
        paint.set_color(ink(c));
        paint
    };
    let Some(mut sheet) = Pixmap::new(wide.into(), tall.into()) else { return Vec::new() };
    sheet.fill(ink(theme::raised()));
    let points = Transform::from_scale(scale, scale);
    let across = f32::from(wide) / scale - 24.0;
    for (from, to, colour) in [(0.0, 1.0, theme::void()), (*piece.start(), *piece.end(), theme::violet())] {
        if let Some(bar) = Rect::from_ltrb(12.0 + across * from, 36.0, 12.0 + across * to, 41.0) {
            sheet.fill_rect(bar, &paint(colour), points, None);
        }
    }
    if let Ok(face) = ttf_parser::Face::parse(include_bytes!("../../../third_party/fonts/PTSans-Regular.ttf"), 0) {
        let size = 14.0 / f32::from(face.units_per_em());
        let mut x = 12.0;
        for letter in words.chars() {
            let Some(glyph) = face.glyph_index(letter) else { continue };
            let advance = f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * size;
            if x + advance > 12.0 + across {
                break;
            }
            let mut pen = Pen(PathBuilder::new());
            face.outline_glyph(glyph, &mut pen);
            if let Some(outline) = pen.0.finish() {
                let at = points.pre_concat(Transform::from_row(size, 0.0, 0.0, -size, x, 24.0));
                sheet.fill_path(&outline, &paint(theme::ink()), FillRule::Winding, at, None);
            }
            x += advance;
        }
    }
    sheet.take()
}

/// Watch the windows of this thread from now on.
#[cfg(target_os = "windows")]
pub(crate) fn watch() {
    use windows::Win32::UI::WindowsAndMessaging::DisableProcessWindowsGhosting;
    // After five seconds Windows would put a white copy that says "Not Responding" over the
    // window, and over the sign.
    unsafe { DisableProcessWindowsGhosting() };
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    let ui_thread = unsafe { GetCurrentThreadId() };
    let _ = std::thread::Builder::new().name("busy sign".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        if held_up().is_some_and(|gone| gone >= A_MOMENT) {
            if let Some(over) = on_screen::stuck_window(ui_thread) {
                on_screen::show_until_it_answers(ui_thread, over);
            }
        }
    });
}

#[cfg(target_os = "windows")]
mod on_screen {
    use super::*;
    use crate::theme;
    use windows::core::w;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    #[link(name = "user32")]
    extern "system" {
        fn GetDpiForWindow(hwnd: *mut std::ffi::c_void) -> u32;
    }

    /// The window in use, if it is one of `ui_thread` and does not answer. A file or print
    /// dialog holds its frame up too, and answers, or is in front with a thread of its own.
    pub(super) fn stuck_window(ui_thread: u32) -> Option<HWND> {
        let front = unsafe { GetForegroundWindow() };
        let window = if front.is_invalid() { HWND(WINDOW.load(Ordering::Relaxed) as *mut _) } else { front };
        is_stuck(ui_thread, window).then_some(window)
    }

    pub(super) fn is_stuck(ui_thread: u32, window: HWND) -> bool {
        let ours = !window.is_invalid() && unsafe { GetWindowThreadProcessId(window, None) } == ui_thread;
        let answers = || unsafe { SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, 60, None) }.0 != 0;
        ours && !unsafe { IsIconic(window) }.as_bool() && !answers()
    }

    fn ink(c: egui::Color32) -> COLORREF {
        COLORREF(u32::from_le_bytes([c.r(), c.g(), c.b(), 0]))
    }

    /// The sign, near the bottom of `over`, where the window's own is, until its frame ends or
    /// another program comes to the front.
    pub(super) fn show_until_it_answers(ui_thread: u32, over: HWND) {
        unsafe {
            let scale = (GetDpiForWindow(over.0).max(96)) as f32 / 96.0;
            let px = |v: f32| (v * scale).round() as i32;
            let (wide, tall) = (px(264.0), px(50.0));
            let mut on = RECT::default();
            if GetWindowRect(over, &mut on).is_err() {
                return;
            }
            let (x, y) = ((on.left + on.right - wide) / 2, on.bottom - px(64.0) - tall);
            // No owner: one on another thread would tie this thread to the window that is stuck.
            let made = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!("Pagify is working"),
                WS_POPUP,
                x,
                y,
                wide,
                tall,
                None,
                None,
                None,
                None,
            );
            let Ok(sign) = made else { return };
            let _ = SetWindowRgn(sign, Some(CreateRoundRectRgn(0, 0, wide + 1, tall + 1, px(12.0), px(12.0))), false);
            let _ = ShowWindow(sign, SW_SHOWNOACTIVATE);
            let font = CreateFontW(
                -px(14.0),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let mut turn = 0u32;
            while let Some(gone) = held_up().filter(|gone| *gone >= A_MOMENT) {
                // Now and then: whether a dialog has come up, or another program to the front.
                if turn % 8 == 7 && stuck_window(ui_thread) != Some(over) {
                    break;
                }
                turn += 1;
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                draw(sign, font, (wide, tall), scale, gone);
                std::thread::sleep(Duration::from_millis(30));
            }
            let _ = DestroyWindow(sign);
            let _ = DeleteObject(font.into());
        }
    }

    unsafe fn draw(sign: HWND, font: HFONT, (wide, tall): (i32, i32), scale: f32, gone: Duration) {
        let px = |v: f32| (v * scale).round() as i32;
        let screen = GetDC(Some(sign));
        // Drawn apart and copied over in one go, so that it does not flicker.
        let dc = CreateCompatibleDC(Some(screen));
        let sheet = CreateCompatibleBitmap(screen, wide, tall);
        let (was_sheet, was_font) = (SelectObject(dc, sheet.into()), SelectObject(dc, font.into()));
        let fill = |r: RECT, c: egui::Color32| {
            let brush = CreateSolidBrush(ink(c));
            FillRect(dc, &r, brush);
            let _ = DeleteObject(brush.into());
        };
        fill(RECT { left: 0, top: 0, right: wide, bottom: tall }, theme::raised());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, ink(theme::ink()));
        let mut line = RECT { left: px(12.0), top: px(8.0), right: wide - px(12.0), bottom: px(30.0) };
        let mut text: Vec<u16> = words(gone).encode_utf16().collect();
        DrawTextW(dc, &mut text, &mut line, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        let bar = RECT { left: px(12.0), top: px(36.0), right: wide - px(12.0), bottom: px(41.0) };
        fill(bar, theme::void());
        let piece = running_piece(gone);
        let at = |part: f32| bar.left + ((bar.right - bar.left) as f32 * part).round() as i32;
        fill(RECT { left: at(*piece.start()), right: at(*piece.end()), ..bar }, theme::violet());
        let _ = BitBlt(screen, 0, 0, wide, tall, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, was_sheet);
        SelectObject(dc, was_font);
        let _ = DeleteObject(sheet.into());
        let _ = DeleteDC(dc);
        ReleaseDC(Some(sign), screen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window held up inside a frame gets the sign over it, and loses it when the frame is
    /// over. With a window and a frame of the test's own.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_window_that_does_not_answer_is_seen_and_one_that_does_is_not() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let (made, window) = std::sync::mpsc::channel();
        let (go_on, held) = std::sync::mpsc::channel::<()>();
        let owner = std::thread::spawn(move || unsafe {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetCurrentThreadId() -> u32;
            }
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WS_POPUP, 0, 0, 9, 9, None, None, None, None).expect("window");
            made.send((GetCurrentThreadId(), hwnd.0 as usize)).ok();
            // Held up: no message is looked at.
            held.recv().ok();
            let until = Instant::now() + Duration::from_millis(1500);
            let mut message = MSG::default();
            while Instant::now() < until {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {}
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = DestroyWindow(hwnd);
        });
        let (thread, hwnd) = window.recv().expect("window");
        let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut _);
        assert!(on_screen::is_stuck(thread, hwnd));
        assert!(!on_screen::is_stuck(thread + 1, hwnd), "a window of another thread");
        go_on.send(()).ok();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!on_screen::is_stuck(thread, hwnd));
        owner.join().expect("owner");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_sign_has_its_words_and_its_piece() {
        let size = (264, 50);
        let count = |words: &str, piece| {
            let sheet = picture(size, 1.0, words, piece);
            assert_eq!(sheet.len(), 264 * 50 * 4);
            let is = |c: egui::Color32| sheet.chunks_exact(4).filter(|p| p[..3] == [c.r(), c.g(), c.b()]).count();
            (is(crate::theme::ink()), is(crate::theme::violet()))
        };
        assert_eq!(count("", 0.0..=0.0), (0, 0));
        let (ink, violet) = count("Opening the text, 3 s", 0.25..=0.5);
        assert!(ink > 50 && (295..=305).contains(&violet), "{ink} {violet}");
    }

    #[test]
    fn the_piece_stays_on_the_bar() {
        for ms in 0..5000 {
            let piece = running_piece(Duration::from_millis(ms));
            assert!(*piece.start() >= 0.0 && piece.start() <= piece.end() && *piece.end() <= 1.0);
        }
    }
}
