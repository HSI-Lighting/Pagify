//! This machine's own fonts for PDFium, on Linux: what Windows does for it.
//!
//! PDFium there looks through a few folders for a font of the very name a file asks for
//! and else draws its built-in one, which has no program anybody can edit with. Windows
//! gives a real font for Helvetica, Arial, Calibri. So the host is asked first, and
//! PDFium's own search has what it does not know.

use std::ffi::{c_char, c_int, c_uchar, c_uint, c_ulong, c_void, CStr, CString};
use std::sync::{Mutex, OnceLock};

use pdfium_render::prelude::{PdfiumLibraryBindingsAccessor, FPDF_BOOL, FPDF_SYSFONTINFO};

/// A font for a name, a weight (400 is regular) and whether it slants. The whole file.
pub type Finder = fn(&str, i32, bool) -> Option<&'static [u8]>;

static FINDER: OnceLock<Finder> = OnceLock::new();

/// Say where fonts come from, before the first document is opened.
pub fn set_finder(finder: Finder) {
    let _ = FINDER.set(finder);
}

#[repr(C)]
struct Ours {
    /// First: PDFium has a pointer to this, which is one to the whole.
    info: FPDF_SYSFONTINFO,
    theirs: *mut FPDF_SYSFONTINFO,
}

struct Font {
    bytes: &'static [u8],
    name: CString,
}

/// Every font handed out, by its address: PDFium gives back a bare handle, ours or its own.
static GIVEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

unsafe fn ours(handle: *mut c_void) -> Option<&'static Font> {
    let given = GIVEN.lock().ok()?;
    given.contains(&(handle as usize)).then(|| &*(handle as *const Font))
}

unsafe fn theirs(this: *mut FPDF_SYSFONTINFO) -> (*mut FPDF_SYSFONTINFO, &'static FPDF_SYSFONTINFO) {
    let theirs = (*(this as *mut Ours)).theirs;
    (theirs, &*theirs)
}

fn handle(name: &str, bytes: &'static [u8]) -> Option<*mut c_void> {
    let mut given = GIVEN.lock().ok()?;
    // The same file is the same handle: PDFium keeps what it read of it by that.
    let known = given.iter().copied().find(|&at| std::ptr::eq(unsafe { (*(at as *const Font)).bytes }, bytes));
    let at = match known {
        Some(at) => at,
        None => {
            let font: &'static Font = Box::leak(Box::new(Font { bytes, name: CString::new(name).ok()? }));
            given.push(font as *const Font as usize);
            font as *const Font as usize
        }
    };
    Some(at as *mut c_void)
}

unsafe extern "C" fn enum_fonts(this: *mut FPDF_SYSFONTINFO, mapper: *mut c_void) {
    let (this, info) = theirs(this);
    if let Some(call) = info.EnumFonts {
        call(this, mapper);
    }
}

unsafe extern "C" fn map_font(
    this: *mut FPDF_SYSFONTINFO,
    weight: c_int,
    italic: FPDF_BOOL,
    charset: c_int,
    pitch: c_int,
    face: *const c_char,
    exact: *mut FPDF_BOOL,
) -> *mut c_void {
    if let (Some(find), false) = (FINDER.get(), face.is_null()) {
        let name = CStr::from_ptr(face).to_string_lossy();
        // A panic may not cross into PDFium.
        let found = std::panic::catch_unwind(|| find(&name, weight, italic != 0)).ok().flatten();
        if let Some(font) = found.and_then(|bytes| handle(&name, bytes)) {
            return font;
        }
    }
    let (this, info) = theirs(this);
    info.MapFont.map_or(std::ptr::null_mut(), |call| call(this, weight, italic, charset, pitch, face, exact))
}

unsafe extern "C" fn get_font(this: *mut FPDF_SYSFONTINFO, face: *const c_char) -> *mut c_void {
    let (this, info) = theirs(this);
    info.GetFont.map_or(std::ptr::null_mut(), |call| call(this, face))
}

/// A table of a font file by its tag, or all of it for 0.
fn table(bytes: &[u8], tag: u32) -> Option<&[u8]> {
    if tag == 0 {
        return Some(bytes);
    }
    let long = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let count = u16::from_be_bytes(bytes.get(4..6)?.try_into().ok()?) as usize;
    let at = (0..count).map(|i| 12 + i * 16).find(|&at| long(at) == Some(tag))?;
    let from = long(at + 8)? as usize;
    bytes.get(from..from.checked_add(long(at + 12)? as usize)?)
}

unsafe extern "C" fn font_data(
    this: *mut FPDF_SYSFONTINFO,
    font: *mut c_void,
    tag: c_uint,
    buffer: *mut c_uchar,
    size: c_ulong,
) -> c_ulong {
    if let Some(font) = ours(font) {
        return table(font.bytes, tag).map_or(0, |data| {
            if !buffer.is_null() && size as usize >= data.len() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), buffer, data.len());
            }
            data.len() as c_ulong
        });
    }
    let (this, info) = theirs(this);
    info.GetFontData.map_or(0, |call| call(this, font, tag, buffer, size))
}

unsafe extern "C" fn face_name(this: *mut FPDF_SYSFONTINFO, font: *mut c_void, buffer: *mut c_char, size: c_ulong) -> c_ulong {
    if let Some(font) = ours(font) {
        let name = font.name.as_bytes_with_nul();
        if !buffer.is_null() && size as usize >= name.len() {
            std::ptr::copy_nonoverlapping(name.as_ptr().cast(), buffer, name.len());
        }
        return name.len() as c_ulong;
    }
    let (this, info) = theirs(this);
    info.GetFaceName.map_or(0, |call| call(this, font, buffer, size))
}

unsafe extern "C" fn font_charset(this: *mut FPDF_SYSFONTINFO, font: *mut c_void) -> c_int {
    if ours(font).is_some() {
        return 0; // Latin
    }
    let (this, info) = theirs(this);
    info.GetFontCharset.map_or(0, |call| call(this, font))
}

unsafe extern "C" fn delete_font(this: *mut FPDF_SYSFONTINFO, font: *mut c_void) {
    if ours(font).is_some() {
        return; // kept: the next page asks for the same one
    }
    let (this, info) = theirs(this);
    if let Some(call) = info.DeleteFont {
        call(this, font);
    }
}

/// Put the host's fonts in front of PDFium's own search. Nothing without a finder.
pub(super) fn install(pdfium: &pdfium_render::prelude::Pdfium) {
    if FINDER.get().is_none() {
        return;
    }
    // Safety: PDFium keeps the pointer for as long as it is loaded, and both are leaked.
    unsafe {
        let theirs = pdfium.bindings().FPDF_GetDefaultSystemFontInfo();
        if theirs.is_null() {
            return;
        }
        let info = FPDF_SYSFONTINFO {
            version: 1,
            Release: None,
            EnumFonts: Some(enum_fonts),
            MapFont: Some(map_font),
            GetFont: Some(get_font),
            GetFontData: Some(font_data),
            GetFaceName: Some(face_name),
            GetFontCharset: Some(font_charset),
            DeleteFont: Some(delete_font),
        };
        let ours = Box::leak(Box::new(Ours { info, theirs }));
        pdfium.bindings().FPDF_SetSystemFontInfo((ours as *mut Ours).cast());
    }
}
