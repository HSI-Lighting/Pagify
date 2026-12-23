//! A PDF as a Word, Excel or PowerPoint file. The files are written here, letter by
//! letter, so no Office program is needed to make one.

pub mod layout;
mod docx;
mod pptx;
mod xlsx;

use std::io::Write as _;

use pdf_core::document::Rect;
use pdf_core::ocr::RecognisedWord;
use pdf_core::render::bitmap::{Bitmap, PixelOrder};
use pdf_core::render::export::{encode, ImageFormat};

use crate::{PageRaster, Session};
use layout::Page;
pub use layout::For;

impl For {
    pub fn extension(self) -> &'static str {
        match self {
            For::Word | For::WordAsPage => "docx",
            For::Excel => "xlsx",
            For::Slides => "pptx",
        }
    }
}

/// `pages` of a document as an Office file. `scanned` is asked for the words of a page
/// that has none of its own, and `step` before each page; an error from it stops the work.
pub fn write(
    session: &Session,
    pages: &[usize],
    to: For,
    scanned: &mut dyn FnMut(usize) -> Option<Vec<RecognisedWord>>,
    step: &mut dyn FnMut() -> Result<(), String>,
) -> Result<Vec<u8>, String> {
    let mut file = match to {
        For::Word | For::WordAsPage => Writer::Word(docx::Docx::default()),
        For::Excel => Writer::Excel(xlsx::Xlsx::default()),
        For::Slides => Writer::Slides(pptx::Pptx::default()),
    };
    for &page in pages {
        step()?;
        let words = scanned(page);
        let read = |to| layout::read(session, page, to, words.as_deref()).map_err(|e| format!("page {}: {e}", page + 1));
        let mut read_page = read(to)?;
        if to == For::Word && words.is_none() && read_page.is_design() {
            read_page = read(For::WordAsPage)?;
        }
        match &mut file {
            Writer::Word(f) => f.page(&read_page)?,
            Writer::Excel(f) => f.page(&read_page, page + 1),
            Writer::Slides(f) => f.page(&read_page)?,
        }
    }
    match file {
        Writer::Word(f) => f.finish(),
        Writer::Excel(f) => f.finish(),
        Writer::Slides(f) => f.finish(),
    }
}

enum Writer {
    Word(docx::Docx),
    Excel(xlsx::Xlsx),
    Slides(pptx::Pptx),
}

/// The files inside an Office file, which is a zip.
struct Zip {
    out: Vec<u8>,
    list: Vec<u8>,
    count: u16,
}

impl Zip {
    fn new() -> Self {
        Zip { out: Vec::new(), list: Vec::new(), count: 0 }
    }

    fn add(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let mut packed = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        packed.write_all(data).map_err(|e| e.to_string())?;
        let packed = packed.finish().map_err(|e| e.to_string())?;
        let too_big = |_| "that is too much for one Office file. Choose fewer pages.".to_string();
        let at = u32::try_from(self.out.len()).map_err(too_big)?;
        let (small, big) = (u32::try_from(packed.len()).map_err(too_big)?, u32::try_from(data.len()).map_err(too_big)?);
        self.count = self.count.checked_add(1).ok_or("that is too many pages for one Office file.")?;
        // Version, flags, deflate, and 1 January 1980: the file says nothing about when it was made.
        let mut about = Vec::new();
        for n in [20u16, 0, 8, 0, 0x21] {
            about.extend(n.to_le_bytes());
        }
        for n in [crc.sum(), small, big] {
            about.extend(n.to_le_bytes());
        }
        about.extend((name.len() as u16).to_le_bytes());
        about.extend([0; 2]);
        self.out.extend(b"PK\x03\x04");
        self.out.extend(&about);
        self.out.extend(name.as_bytes());
        self.out.extend(packed);
        self.list.extend(b"PK\x01\x02\x14\x00");
        self.list.extend(&about);
        self.list.extend([0; 10]);
        self.list.extend(at.to_le_bytes());
        self.list.extend(name.as_bytes());
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>, String> {
        let at = u32::try_from(self.out.len()).map_err(|_| "that is too much for one Office file. Choose fewer pages.")?;
        self.out.extend(&self.list);
        self.out.extend(b"PK\x05\x06\0\0\0\0");
        self.out.extend(self.count.to_le_bytes());
        self.out.extend(self.count.to_le_bytes());
        self.out.extend((self.list.len() as u32).to_le_bytes());
        self.out.extend(at.to_le_bytes());
        self.out.extend([0; 2]);
        Ok(self.out)
    }
}

const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The list of what each file inside is, and the pointer to the main one.
fn frame(zip: &mut Zip, main: &str, parts: &[(String, &str)]) -> Result<(), String> {
    let mut types = format!(
        "{HEAD}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Default Extension=\"png\" ContentType=\"image/png\"/><Default Extension=\"jpg\" ContentType=\"image/jpeg\"/>"
    );
    for (name, kind) in parts {
        types += &format!("<Override PartName=\"/{name}\" ContentType=\"application/vnd.openxmlformats-officedocument.{kind}+xml\"/>");
    }
    zip.add("[Content_Types].xml", (types + "</Types>").as_bytes())?;
    zip.add("_rels/.rels", rels(&[("officeDocument", main.to_string())]).as_bytes())
}

/// Pointers from one file to others, numbered `rId1` on.
fn rels(to: &[(&str, String)]) -> String {
    let mut out = format!("{HEAD}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
    for (i, (kind, target)) in to.iter().enumerate() {
        out += &format!("<Relationship Id=\"rId{}\" Type=\"{REL}/{kind}\" Target=\"{target}\"/>", i + 1);
    }
    out + "</Relationships>"
}

/// Text as XML will have it.
fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            c if (c < ' ' && c != '\t' && c != '\n') || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
    out
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

/// An area of the page as a picture, in the kind of file it is smallest in.
fn picture(page: &Page, area: &Rect, words: bool) -> Result<(Vec<u8>, &'static str), String> {
    crop(page.pictures.full.as_ref().filter(|_| words).unwrap_or(&page.pictures.bare), page.pictures.scale, area)
}

fn crop(from: &PageRaster, scale: f32, area: &Rect) -> Result<(Vec<u8>, &'static str), String> {
    let dot = |v: f32, most: u32| ((v * scale).round().max(0.0) as u32).min(most);
    let (x0, y0) = (dot(area.left, from.width - 1), dot(area.top, from.height - 1));
    let (x1, y1) = (dot(area.right, from.width).max(x0 + 1), dot(area.bottom, from.height).max(y0 + 1));
    let (width, height) = (x1 - x0, y1 - y0);
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in y0..y1 {
        let at = (y * from.width + x0) as usize * 4;
        data.extend(&from.pixels[at..at + width as usize * 4]);
    }
    // Few colours is a drawing, which JPEG would smear; many is a photograph, which PNG would make huge.
    let mut colors = std::collections::HashSet::new();
    let photo = data.chunks_exact(4).step_by(7).any(|p| {
        colors.insert([p[0] >> 2, p[1] >> 2, p[2] >> 2]);
        colors.len() > 2000
    });
    let bitmap = Bitmap { width, height, stride: width as usize * 4, order: PixelOrder::Rgba, data };
    let (kind, ext) = if photo { (ImageFormat::Jpeg { quality: 88 }, "jpg") } else { (ImageFormat::Png, "png") };
    Ok((encode(&bitmap, kind).map_err(|e| e.to_string())?, ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_in_a_text_can_break_the_file() {
        assert_eq!(xml("a<b & \"c\"\u{1}\u{FFFE}"), "a&lt;b &amp; &quot;c&quot;");
    }

    #[test]
    fn each_kind_is_a_zip_whose_parts_say_what_was_on_the_page() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../rust/pdf_core/fixtures/text-lines.pdf");
        let session = Session::open(path).expect("fixture");
        let word = session.text_runs(0).unwrap().iter().flat_map(|r| r.text.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).find(|w| w.len() > 3 && w.chars().all(char::is_alphanumeric)).unwrap();
        for (to, part) in [(For::Word, "word/document.xml"), (For::WordAsPage, "word/document.xml"), (For::Excel, "xl/worksheets/sheet1.xml"), (For::Slides, "ppt/slides/slide1.xml")] {
            let bytes = write(&session, &[0], to, &mut |_| None, &mut || Ok(())).expect("written");
            let inside = unpack(&bytes, part);
            assert!(inside.contains(&word), "{to:?} does not say {word}");
        }
        let stopped = write(&session, &[0], For::Word, &mut |_| None, &mut || Err("stop".into()));
        assert_eq!(stopped.unwrap_err(), "stop");
    }

    /// One file out of a zip made here.
    fn unpack(zip: &[u8], name: &str) -> String {
        let u16_at = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]) as usize;
        let u32_at = |at: usize| u16_at(at) + (u16_at(at + 2) << 16);
        let mut at = 0;
        while zip[at..].starts_with(b"PK\x03\x04") {
            let (packed, named) = (u32_at(at + 18), u16_at(at + 26));
            let start = at + 30 + named;
            if &zip[at + 30..start] == name.as_bytes() {
                let mut out = String::new();
                std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(&zip[start..start + packed]), &mut out).expect("unpacked");
                return out;
            }
            at = start + packed;
        }
        panic!("no {name}");
    }
}
