//! What is put on many pages at once: headers and footers, page numbers, Bates
//! numbers, watermarks and backgrounds.
//!
//! On each page a mark is one form drawn by one stream of its own, under or over
//! what the page has. The form says what it is ([`KIND`]) and how it was asked for
//! ([`ASKED`]), so that it can be found again to be changed or taken off, whoever
//! has edited the page since. Marks Acrobat put there are known by its own label,
//! and come off too.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::content::{self, encode};
use super::flatten::PageAt;
use super::lift::copy_graph;
use super::measure::{as_array, as_dict, dict, four, inherited, name, number, pages_of, read_text, share, text};
use super::{write_object, write_stream, Dict, File, Object};
use crate::error::{PdfError, Result};
use crate::text::ShapedText;

/// On the form: which [`MarkKind`] it is.
const KIND: &[u8] = b"PagifyPageMark";
/// On the form: the [`PageMark`] it was made from, as JSON.
const ASKED: &[u8] = b"PagifyPageMarkAsked";
/// On the form: the objects made for the mark and for nothing else.
const PARTS: &[u8] = b"PagifyPageMarkParts";
/// On the two streams that keep what a page draws from moving what is put over it.
const FENCE: &[u8] = b"PagifyFence";
/// What a form calls the picture, page or words it places.
const ART: &[u8] = b"Art";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarkKind {
    HeaderFooter,
    Watermark,
    Background,
    Bates,
}

impl MarkKind {
    fn label(self) -> &'static str {
        match self {
            MarkKind::HeaderFooter => "HeaderFooter",
            MarkKind::Watermark => "Watermark",
            MarkKind::Background => "Background",
            MarkKind::Bates => "Bates",
        }
    }

    /// What the standard calls it, for a reader that skips what is not the text.
    fn artifact(self) -> &'static str {
        match self {
            MarkKind::HeaderFooter => "Header",
            MarkKind::Bates => "BatesN",
            other => other.label(),
        }
    }

    /// Acrobat's word for it, in `/PieceInfo`.
    fn is_acrobats(self, word: &[u8]) -> bool {
        match self {
            MarkKind::HeaderFooter => matches!(word, b"Header" | b"Footer"),
            MarkKind::Bates => word.starts_with(b"Bates"),
            other => word == other.label().as_bytes(),
        }
    }
}

/// What a watermark or background is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Art {
    Words(String),
    /// A picture or a page of a PDF, by the name it is shown under: the thing
    /// itself comes beside this, in [`Brought`], or is in the file already.
    Placed(String),
    Colour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Which {
    All,
    Odd,
    Even,
}

/// A mark as somebody asked for it. Kept in the file with it. Lengths are in points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageMark {
    pub kind: MarkKind,
    /// The pages as typed. Which they are is [`Job::pages`]; this is to show again.
    pub range: String,
    pub which: Which,

    /// Header left, middle, right; footer left, middle, right. See [`fill`] for
    /// what stands for a number, the date and so on.
    pub words: [String; 6],
    /// Left, top, right, bottom.
    pub margins: [f32; 4],
    /// Which way the date is written: the caller's to know.
    pub date_style: u8,
    /// The number the first page gets.
    pub first: i64,
    pub bates: Bates,

    pub art: Art,
    /// Degrees, anticlockwise.
    pub turn: f32,
    pub opacity: f32,
    /// A share of the page, or of its own size.
    pub scale: f32,
    pub to_page: bool,
    pub tile: bool,
    pub behind: bool,
    /// -1 against the left (bottom), 0 in the middle, 1 against the right (top).
    pub across: i8,
    pub up: i8,
    /// How far in from that edge, or off the middle.
    pub offset: [f32; 2],

    pub face: String,
    pub size: f32,
    pub color: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bates {
    pub digits: usize,
    pub start: i64,
    pub step: i64,
    pub prefix: String,
    pub suffix: String,
}

impl Default for Bates {
    fn default() -> Self {
        Bates { digits: 6, start: 1, step: 1, prefix: String::new(), suffix: String::new() }
    }
}

impl Bates {
    /// The number the `n`th page gets, or `None` below zero.
    pub fn at(&self, n: usize) -> Option<String> {
        let value = i64::try_from(n).ok().and_then(|n| self.step.checked_mul(n)).and_then(|v| v.checked_add(self.start));
        let value = value.filter(|v| *v >= 0)?;
        Some(format!("{}{value:0digits$}{}", self.prefix, self.suffix, digits = self.digits.min(15)))
    }
}

impl Default for PageMark {
    fn default() -> Self {
        PageMark {
            kind: MarkKind::HeaderFooter,
            range: "all".into(),
            which: Which::All,
            words: Default::default(),
            margins: [36.0; 4],
            date_style: 0,
            first: 1,
            bates: Bates::default(),
            art: Art::Words(String::new()),
            turn: 0.0,
            opacity: 1.0,
            scale: 1.0,
            to_page: false,
            tile: false,
            behind: false,
            across: 0,
            up: 0,
            offset: [0.0; 2],
            face: String::new(),
            size: 10.0,
            color: [0; 3],
        }
    }
}

/// What an [`Art::Placed`] places.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Brought {
    Picture { width: u32, height: u32, rgba: Vec<u8> },
    /// A file, whose first page it is.
    Page(Vec<u8>),
    /// The one the file's mark of this kind has now.
    Kept,
}

/// A mark, and what is only known as it is put on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub mark: PageMark,
    pub pages: Vec<usize>,
    pub brought: Option<Brought>,
    /// The document's name and the date, as they are to be written.
    pub file: String,
    pub date: String,
    /// How many Bates numbers earlier files took.
    pub taken: usize,
    /// For a page shown on its own: the number it is to have, and the last one.
    pub shown: Option<(i64, i64)>,
}

impl Job {
    /// The pages of [`Self::pages`] it goes on, in order.
    pub fn wanted(&self) -> Vec<usize> {
        let mut pages = self.pages.clone();
        pages.sort_unstable();
        pages.dedup();
        pages.retain(|p| match self.mark.which {
            Which::All => true,
            Which::Odd => p % 2 == 0,
            Which::Even => p % 2 == 1,
        });
        pages
    }
}

/// `n` as i, ii, iii; plain digits where there is no such number.
pub fn roman(n: i64) -> String {
    if !(1..4000).contains(&n) {
        return n.to_string();
    }
    let mut rest = n;
    let mut out = String::new();
    let steps = [
        (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"),
        (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i"),
    ];
    for (value, letters) in steps {
        while rest >= value {
            out.push_str(letters);
            rest -= value;
        }
    }
    out
}

/// `words` with `<<page>>`, `<<page i>>`, `<<page I>>`, `<<pages>>`, `<<date>>`,
/// `<<file>>` and `<<bates>>` written out.
fn fill(words: &str, page: i64, pages: i64, job: &Job, bates: Option<&str>) -> String {
    // In one pass, so that a file called "<<date>>.pdf" is only its name.
    let mut out = String::new();
    let mut rest = words;
    while let Some(open) = rest.find("<<") {
        let Some(close) = rest[open..].find(">>").map(|c| open + c) else { break };
        out.push_str(&rest[..open]);
        match &rest[open + 2..close] {
            "page" => out.push_str(&page.to_string()),
            "page i" => out.push_str(&roman(page)),
            "page I" => out.push_str(&roman(page).to_uppercase()),
            "pages" => out.push_str(&pages.to_string()),
            "date" => out.push_str(&job.date),
            "file" => out.push_str(&job.file),
            "bates" => out.push_str(bates.unwrap_or_default()),
            _ => out.push_str(&rest[open..close + 2]),
        }
        rest = &rest[close + 2..];
    }
    out + rest
}

/// What an edit of the file comes to.
#[derive(Default)]
pub struct Edited {
    pub replaced: Vec<(u32, Vec<u8>)>,
    pub added: Vec<(u32, Vec<u8>)>,
    pub dropped: Vec<u32>,
}

pub(super) fn body(object: &Object) -> Vec<u8> {
    let mut out = Vec::new();
    write_object(&mut out, object);
    out
}

pub(super) fn list(values: &[f64]) -> Object {
    Object::Array(values.iter().map(|v| number(*v)).collect())
}

pub(super) type Matrix = [f64; 6];

/// `first`, then `second`.
pub(super) fn then(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// Numbers as a content stream has them: no exponent, no needless digits.
pub(super) fn short(value: f64) -> String {
    let value = format!("{value:.4}");
    let value = value.trim_end_matches('0').trim_end_matches('.');
    if value.is_empty() || value == "-0" { "0".into() } else { value.into() }
}

pub(super) fn cm(m: Matrix) -> String {
    m.map(short).join(" ") + " cm\n"
}

/// A page as it is seen: how wide and high, and the way from there to the page's
/// own space, which a turned page has on its side.
pub(super) struct Seen {
    pub(super) width: f64,
    pub(super) height: f64,
    back: Matrix,
    pub(super) bounds: [f64; 4],
}

impl Seen {
    pub(super) fn of(file: &File<'_>, page: &Dict) -> Option<Seen> {
        let sheet = four(file, Some(&inherited(file, page, b"MediaBox")?))?;
        let b = inherited(file, page, b"CropBox")
            .and_then(|b| four(file, Some(&b)))
            .map(|c| [c[0].max(sheet[0]), c[1].max(sheet[1]), c[2].min(sheet[2]), c[3].min(sheet[3])])
            .filter(|c| c[2] - c[0] >= 1.0 && c[3] - c[1] >= 1.0)
            .unwrap_or(sheet);
        let turned = inherited(file, page, b"Rotate").and_then(|r| r.as_f64()).unwrap_or(0.0);
        let back = match ((turned / 90.0).round() as i64).rem_euclid(4) {
            0 => [1.0, 0.0, 0.0, 1.0, b[0], b[1]],
            1 => [0.0, 1.0, -1.0, 0.0, b[2], b[1]],
            2 => [-1.0, 0.0, 0.0, -1.0, b[2], b[3]],
            _ => [0.0, -1.0, 1.0, 0.0, b[0], b[3]],
        };
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let (width, height) = if back[0] == 0.0 { (h, w) } else { (w, h) };
        Some(Seen { width, height, back, bounds: b })
    }

    /// The way back from the page's own space, turned as it is seen.
    pub(super) fn upright(&self) -> Object {
        let [a, b, c, e, x, y] = self.back;
        let det = a * e - b * c;
        list(&[e / det, -b / det, -c / det, a / det, (c * y - e * x) / det, (b * x - a * y) / det])
    }
}

/// The objects being made, and the font they share.
pub(super) struct Making {
    pub(super) next: u32,
    pub(super) added: Vec<(u32, Vec<u8>)>,
}

impl Making {
    pub(super) fn add(&mut self, body: Vec<u8>) -> Object {
        self.added.push((self.next, body));
        self.next += 1;
        Object::Reference(self.next - 1, 0)
    }
}

/// A font cut down to what a mark spells.
pub(super) struct Face {
    pub(super) reference: Object,
    /// The font's own glyph to the one in the cut-down font, and how wide it is.
    glyphs: BTreeMap<u32, (u32, f64)>,
}

impl Face {
    pub(super) fn new(called: &str, lines: &[(String, ShapedText)], making: &mut Making) -> Result<Face> {
        let mut ids: Vec<u32> = lines.iter().flat_map(|(_, s)| &s.glyphs).map(|g| g.id).collect();
        ids.sort_unstable();
        ids.dedup();
        let program = crate::text::font_data(called)?;
        let cut = crate::text::subset(called, &ids)?;
        let unreadable = || PdfError::InvalidArgument(format!("{called} is not a font that can be read"));
        let face = ttf_parser::Face::parse(&program, 0).map_err(|_| unreadable())?;
        let metrics = super::embed::metrics(&program).ok_or_else(unreadable)?;
        let em = f64::from(face.units_per_em());
        let glyphs: BTreeMap<u32, (u32, f64)> = ids
            .iter()
            .zip(&cut.ids)
            .map(|(&id, &new)| {
                let wide = face.glyph_hor_advance(ttf_parser::GlyphId(id as u16)).unwrap_or(0);
                (id, (new, (f64::from(wide) * 1000.0 / em).round()))
            })
            .collect();
        let renumbered: Vec<ShapedText> = lines
            .iter()
            .map(|(_, shaped)| {
                let mut shaped = shaped.clone();
                shaped.glyphs.iter_mut().for_each(|g| g.id = glyphs[&g.id].0);
                shaped
            })
            .collect();
        let runs: Vec<(&str, &ShapedText)> = lines.iter().zip(&renumbered).map(|((t, _), s)| (t.as_str(), s)).collect();
        let packed = |entries: Vec<(&[u8], Object)>, data: &[u8]| -> Result<Vec<u8>> {
            let Object::Dict(mut d) = dict(entries) else { unreachable!("made as one") };
            d.set(b"Filter", name("FlateDecode"));
            Ok(write_stream(&d, &encode(data)?))
        };
        let spelled = making.add(packed(vec![], crate::text::to_unicode_cmap(&runs).as_bytes())?);
        // Letters drawn as PostScript curves go in under another name than TrueType's.
        let curves = cut.data.starts_with(b"OTTO");
        let data = if curves {
            making.add(packed(vec![(b"Subtype", name("OpenType"))], &cut.data)?)
        } else {
            making.add(packed(vec![(b"Length1", number(cut.data.len() as f64))], &cut.data)?)
        };
        // Six capitals and a plus: how a font that is not all there is named.
        let plain: String = called.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        let own = name(&format!("PAGIFY+{}", if plain.is_empty() { "Font" } else { &plain }));
        let b = metrics.bbox;
        let descriptor = making.add(body(&dict(vec![
            (b"Type", name("FontDescriptor")),
            (b"FontName", own.clone()),
            (b"Flags", number(4.0)),
            (b"FontBBox", list(&[b.0, b.1, b.2, b.3].map(f64::from))),
            (b"ItalicAngle", number(f64::from(metrics.italic_angle))),
            (b"Ascent", number(f64::from(metrics.ascent))),
            (b"Descent", number(f64::from(metrics.descent))),
            (b"CapHeight", number(f64::from(metrics.cap_height))),
            (b"StemV", number(80.0)),
            (if curves { b"FontFile3" } else { b"FontFile2" }, data),
        ])));
        let mut widths: Vec<(u32, f64)> = glyphs.values().copied().collect();
        widths.sort_by_key(|(id, _)| *id);
        let widths = widths.into_iter().flat_map(|(id, w)| [number(f64::from(id)), list(&[w])]).collect();
        let mut child = vec![
            (&b"Type"[..], name("Font")),
            (b"Subtype", name(if curves { "CIDFontType0" } else { "CIDFontType2" })),
            (b"BaseFont", own.clone()),
            (
                b"CIDSystemInfo",
                dict(vec![(b"Registry", text("Adobe")), (b"Ordering", text("Identity")), (b"Supplement", number(0.0))]),
            ),
            (b"FontDescriptor", descriptor),
            (b"DW", number(0.0)),
            (b"W", Object::Array(widths)),
        ];
        if !curves {
            child.push((b"CIDToGIDMap", name("Identity")));
        }
        let child = making.add(body(&dict(child)));
        let reference = making.add(body(&dict(vec![
            (b"Type", name("Font")),
            (b"Subtype", name("Type0")),
            (b"BaseFont", own),
            (b"Encoding", name("Identity-H")),
            (b"DescendantFonts", Object::Array(vec![child])),
            (b"ToUnicode", spelled),
        ])));
        Ok(Face { reference, glyphs })
    }

    /// `shaped` with its first letter at `x`, on a baseline at `y`.
    pub(super) fn show(&self, out: &mut String, shaped: &ShapedText, size: f64, x: f64, y: f64) {
        let _ = write!(out, "BT /F {} Tf {} {} Td ", short(size), short(x), short(y));
        for run in shaped.glyphs.chunk_by(|a, b| a.offset_y == b.offset_y) {
            let _ = write!(out, "{} Ts [", short(f64::from(run[0].offset_y) * size));
            for glyph in run {
                let (id, wide) = self.glyphs[&glyph.id];
                let aside = f64::from(glyph.offset_x) * 1000.0;
                let after = wide + aside - f64::from(glyph.advance) * 1000.0;
                if aside.abs() > 0.05 {
                    let _ = write!(out, "{} ", short(-aside));
                }
                let _ = write!(out, "<{id:04X}> ");
                if after.abs() > 0.05 {
                    let _ = write!(out, "{} ", short(after));
                }
            }
            out.push_str("] TJ ");
        }
        out.push_str("ET\n");
    }
}

pub(super) fn shaped(face: &str, words: &str) -> Result<(String, ShapedText)> {
    if !crate::text::covers(face, words) {
        return Err(PdfError::InvalidArgument(format!("{face} does not have all the letters of \u{201C}{words}\u{201D}. Choose another font.")));
    }
    Ok((words.to_owned(), crate::text::shape(face, words)?))
}

pub(super) fn colour(rgb: [u8; 3]) -> String {
    let [r, g, b] = rgb.map(|c| short(f64::from(c) / 255.0));
    format!("{r} {g} {b} rg\n")
}

/// A form's dictionary: what it covers and what it draws with.
pub(super) fn form(bounds: [f64; 4], resources: Vec<(&[u8], Object)>) -> Dict {
    let Object::Dict(d) = dict(vec![
        (b"Type", name("XObject")),
        (b"Subtype", name("Form")),
        (b"BBox", list(&bounds)),
        (b"Resources", dict(resources)),
        // Seen through as one thing, not each part through the ones under it.
        (b"Group", dict(vec![(b"S", name("Transparency"))])),
        (b"Filter", name("FlateDecode")),
    ]) else {
        unreachable!("made as one")
    };
    d
}

/// What is placed: its form, and its size.
type Placed = (Object, f64, f64);

/// Several lines, one under the other, each in the middle.
fn words_art(mark: &PageMark, words: &str, making: &mut Making) -> Result<Placed> {
    let lines: Vec<(String, ShapedText)> =
        words.lines().map(|line| shaped(&mark.face, line)).collect::<Result<_>>()?;
    if lines.iter().all(|(line, _)| line.trim().is_empty()) {
        return Err(PdfError::InvalidArgument("there are no words to put on the pages".into()));
    }
    let size = f64::from(mark.size);
    let metrics = crate::text::line_metrics(&mark.face)?;
    let (up, down) = (f64::from(metrics.ascent) * size, f64::from(metrics.descent) * size);
    let face = Face::new(&mark.face, &lines, making)?;
    let width = lines.iter().map(|(_, s)| f64::from(s.width()) * size).fold(1.0, f64::max);
    let height = (up + down) * lines.len() as f64;
    let mut drawn = colour(mark.color);
    for (i, (_, line)) in lines.iter().enumerate() {
        let x = (width - f64::from(line.width()) * size) / 2.0;
        face.show(&mut drawn, line, size, x, height - (up + down) * i as f64 - up);
    }
    // Room for a slanted letter's overhang.
    let d = form([-size, -size, width + size, height + size], vec![(b"Font", dict(vec![(b"F", face.reference)]))]);
    Ok((making.add(write_stream(&d, &encode(drawn.as_bytes())?)), width, height))
}

pub(super) fn picture_art(width: u32, height: u32, rgba: &[u8], making: &mut Making) -> Result<Placed> {
    if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
        return Err(PdfError::InvalidArgument("that picture has no size".into()));
    }
    let image = |space: &str, more: Vec<(&[u8], Object)>, data: Vec<u8>| -> Result<Vec<u8>> {
        let mut entries = vec![
            (&b"Type"[..], name("XObject")),
            (b"Subtype", name("Image")),
            (b"Width", number(f64::from(width))),
            (b"Height", number(f64::from(height))),
            (b"ColorSpace", name(space)),
            (b"BitsPerComponent", number(8.0)),
            (b"Filter", name("FlateDecode")),
        ];
        entries.extend(more);
        let Object::Dict(d) = dict(entries) else { unreachable!("made as one") };
        Ok(write_stream(&d, &encode(&data)?))
    };
    let mut more = Vec::new();
    if rgba.chunks_exact(4).any(|p| p[3] != 255) {
        let clear = image("DeviceGray", vec![], rgba.chunks_exact(4).map(|p| p[3]).collect())?;
        more.push((&b"SMask"[..], making.add(clear)));
    }
    let picture = image("DeviceRGB", more, rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect())?;
    let picture = making.add(picture);
    // 96 dots to the inch.
    let (w, h) = (f64::from(width) * 0.75, f64::from(height) * 0.75);
    let d = form([0.0, 0.0, w, h], vec![(b"XObject", dict(vec![(b"P", picture)]))]);
    let drawn = cm([w, 0.0, 0.0, h, 0.0, 0.0]) + "/P Do";
    Ok((making.add(write_stream(&d, &encode(drawn.as_bytes())?)), w, h))
}

fn page_art(bytes: &[u8], making: &mut Making) -> Result<Placed> {
    let theirs = File::parse(bytes)?;
    let pages = pages_of(&theirs)?;
    let unreadable = || PdfError::InvalidArgument("that page cannot be read".into());
    let page = pages.first().ok_or_else(unreadable)?;
    let seen = Seen::of(&theirs, &page.dict).ok_or_else(unreadable)?;
    let mut drawn = Vec::new();
    for stream in streams(&theirs, &page.dict)? {
        drawn.extend(drawing(&theirs, &stream)?.ok_or_else(unreadable)?);
        drawn.push(b'\n');
    }
    let resources = Object::Dict(as_dict(&theirs, page.resources.as_ref()).unwrap_or_default());
    let (resources, copies) = copy_graph(&theirs, &resources, making.next)?;
    making.next += copies.len() as u32;
    making.added.extend(copies);
    let mut d = form(seen.bounds, vec![]);
    d.set(b"Resources", resources);
    d.set(b"Matrix", seen.upright());
    Ok((making.add(write_stream(&d, &encode(&drawn)?)), seen.width, seen.height))
}

/// The art a mark in the file has now: its form, its size, and what it is made of.
fn kept_art(file: &File<'_>, pages: &[PageAt], kind: MarkKind) -> Option<(Placed, Vec<Object>)> {
    let (_, d) = find(file, pages, kind).into_iter().next_back()?;
    let art = as_dict(file, as_dict(file, d.get(b"Resources"))?.get(b"XObject"))?.get(ART)?.clone();
    let size = as_array(file, d.get(b"PagifyArtSize"))?;
    let size: Vec<f64> = size.iter().filter_map(Object::as_f64).collect();
    let parts = as_array(file, d.get(PARTS)).unwrap_or_default();
    Some(((art, *size.first()?, *size.get(1)?), parts))
}

/// A page's content streams, as it names them.
pub(super) fn streams(file: &File<'_>, page: &Dict) -> Result<Vec<Object>> {
    Ok(match page.get(b"Contents") {
        None => Vec::new(),
        Some(contents) => match file.resolve(contents)? {
            Object::Array(items) => items,
            Object::Null => Vec::new(),
            _ => vec![contents.clone()],
        },
    })
}

pub(super) fn drawing(file: &File<'_>, stream: &Object) -> Result<Option<Vec<u8>>> {
    Ok(match file.resolve(stream)? {
        Object::Stream(d, raw) => content::decode(&d, &file.bytes()[raw]),
        _ => Some(Vec::new()),
    })
}

/// Which of a page's forms are marks of this kind, by the name the page has for each.
fn marks_on(file: &File<'_>, page: &PageAt, kind: MarkKind) -> Vec<(Vec<u8>, u32, Dict)> {
    let forms = as_dict(file, page.resources.as_ref()).and_then(|r| as_dict(file, r.get(b"XObject"))).unwrap_or_default();
    let mut found = Vec::new();
    for (called, form) in &forms.0 {
        let (Some((n, _)), Some(d)) = (form.as_reference(), as_dict(file, Some(form))) else { continue };
        let ours = d.get(KIND).and_then(read_text).is_some_and(|k| k == kind.label());
        let theirs = || {
            let info = as_dict(file, as_dict(file, d.get(b"PieceInfo"))?.get(b"ADBE_CompoundType"))?;
            Some(kind.is_acrobats(file.resolve(info.get(b"Private")?).ok()?.as_name()?))
        };
        if ours || theirs() == Some(true) {
            found.push((called.clone(), n, d));
        }
    }
    found
}

/// Every form that is a mark of this kind, once each.
fn find(file: &File<'_>, pages: &[PageAt], kind: MarkKind) -> BTreeMap<u32, Dict> {
    pages.iter().flat_map(|page| marks_on(file, page, kind)).map(|(_, n, d)| (n, d)).collect()
}

/// The marks of this kind in the file, as they were asked for, without repeats.
/// One another program put there has nothing to say, and is counted beside them.
pub fn read(file: &File<'_>, kind: MarkKind) -> Result<(Vec<PageMark>, usize)> {
    let (mut marks, mut others) = (Vec::new(), 0);
    for d in find(file, &pages_of(file)?, kind).values() {
        let asked = d.get(ASKED).and_then(|a| read_text(&file.resolve(a).ok()?));
        match asked.and_then(|a| serde_json::from_str::<PageMark>(&a).ok()) {
            Some(mark) if marks.contains(&mark) => {}
            Some(mark) => marks.push(mark),
            None => others += 1,
        }
    }
    Ok((marks, others))
}

/// Whether nothing in a stream paints: what is left of a mark's own once the mark
/// is off.
fn is_empty(stream: &[u8]) -> bool {
    content::parse(stream).is_ok_and(|ops| {
        ops.iter().all(|op| matches!(op.operator.as_slice(), b"BDC" | b"BMC" | b"EMC" | b"q" | b"Q" | b"cm" | b"gs"))
            && ops.iter().filter(|op| op.operator == b"q").count() == ops.iter().filter(|op| op.operator == b"Q").count()
    })
}

/// Take the marks `named` off a page.
fn strip(file: &File<'_>, page: &mut PageAt, named: &[Vec<u8>], making: &mut Making) -> Result<()> {
    let mut kept = Vec::new();
    for stream in streams(file, &page.dict)? {
        let drawn = drawing(file, &stream)?.unwrap_or_default();
        if !named.iter().any(|n| drawn.windows(n.len()).any(|w| w == n.as_slice())) {
            kept.push(stream);
            continue;
        }
        let operations = content::parse(&drawn)?;
        let ours: Vec<_> = operations
            .iter()
            .filter(|op| op.operator == b"Do" && op.operands.first().and_then(Object::as_name).is_some_and(|n| named.iter().any(|m| m == n)))
            .collect();
        if ours.is_empty() {
            kept.push(stream);
            continue;
        }
        let left = content::remove(&drawn, &ours);
        if !is_empty(&left) {
            let Object::Dict(d) = dict(vec![(b"Filter", name("FlateDecode"))]) else { unreachable!("made as one") };
            // A stream of its own: another page may draw the one it came from.
            kept.push(making.add(write_stream(&d, &encode(&left)?)));
        }
    }
    page.dict.set(b"Contents", Object::Array(kept));
    let mut resources = as_dict(file, page.resources.as_ref()).unwrap_or_default();
    let mut forms = as_dict(file, resources.get(b"XObject")).unwrap_or_default();
    named.iter().for_each(|n| forms.remove(n));
    resources.set(b"XObject", Object::Dict(forms));
    page.resources = Some(Object::Dict(resources));
    Ok(())
}

/// Take every mark of `kind` off the document if `clear`, then put `job`'s on.
pub fn apply(file: &File<'_>, kind: MarkKind, clear: bool, job: Option<&Job>) -> Result<Edited> {
    let mut pages = pages_of(file)?;
    let mut making = Making { next: file.next_object_number()?, added: Vec::new() };
    let mut touched = BTreeSet::new();
    let mut dropped = BTreeSet::new();

    // Read before anything comes off.
    let kept = job.filter(|j| j.brought == Some(Brought::Kept)).map(|_| {
        kept_art(file, &pages, kind).ok_or_else(|| PdfError::InvalidArgument("choose the picture or page again: this document does not have it".into()))
    });
    let kept = kept.transpose()?;
    if clear {
        for (n, d) in find(file, &pages, kind) {
            dropped.insert(n);
            dropped.extend(as_array(file, d.get(PARTS)).unwrap_or_default().iter().filter_map(Object::as_reference).map(|(n, _)| n));
        }
        for (_, part) in kept.iter().flat_map(|(_, parts)| parts).filter_map(|p| Some((p, p.as_reference()?.0))) {
            dropped.remove(&part);
        }
        for (index, page) in pages.iter_mut().enumerate() {
            let named: Vec<Vec<u8>> = marks_on(file, page, kind).into_iter().map(|(called, ..)| called).collect();
            if !named.is_empty() {
                strip(file, page, &named, &mut making)?;
                touched.insert(index);
            }
        }
    }
    if let Some(job) = job {
        put(file, &mut pages, job, kept, &mut making, &mut touched)?;
    }

    let replaced = touched
        .iter()
        .map(|&index| {
            let page = &pages[index];
            let mut d = page.dict.clone();
            if let Some(resources) = &page.resources {
                d.set(b"Resources", resources.clone());
            }
            (page.number, body(&Object::Dict(d)))
        })
        .collect();
    Ok(Edited { replaced, added: making.added, dropped: dropped.into_iter().collect() })
}

fn put(
    file: &File<'_>,
    pages: &mut [PageAt],
    job: &Job,
    kept: Option<(Placed, Vec<Object>)>,
    making: &mut Making,
    touched: &mut BTreeSet<usize>,
) -> Result<()> {
    let mark = &job.mark;
    let count = pages.len();
    if let Some(&index) = job.pages.iter().find(|p| **p >= count) {
        return Err(PdfError::PageOutOfRange { index, count });
    }
    let (Some(&start), Some(&end)) = (job.pages.iter().min(), job.pages.iter().max()) else {
        return Err(PdfError::InvalidArgument("there are no pages to put it on".into()));
    };
    let wanted = job.wanted();
    if wanted.is_empty() {
        return Err(PdfError::InvalidArgument("none of those pages is one it goes on".into()));
    }

    let first_part = making.next;
    let running = matches!(mark.kind, MarkKind::HeaderFooter | MarkKind::Bates);
    // What each page says, in its six places.
    let mut said: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut lines: Vec<(String, ShapedText)> = Vec::new();
    if running {
        let number = |page: usize| mark.first + (page - start) as i64;
        for (nth, &page) in wanted.iter().enumerate() {
            let bates = match mark.kind {
                MarkKind::Bates => Some(mark.bates.at(job.taken + nth).ok_or_else(|| {
                    PdfError::InvalidArgument("the numbers would run below zero. Start higher.".into())
                })?),
                _ => None,
            };
            let mut here = Vec::new();
            for (place, words) in mark.words.iter().enumerate() {
                let (own, last) = job.shown.unwrap_or((number(page), number(end)));
                let words = fill(words, own, last, job, bates.as_deref());
                if words.trim().is_empty() {
                    continue;
                }
                let line = match lines.iter().rposition(|(known, _)| *known == words) {
                    Some(line) => line,
                    None => {
                        lines.push(shaped(&mark.face, &words)?);
                        lines.len() - 1
                    }
                };
                here.push((place, line));
            }
            said.push(here);
        }
        if lines.is_empty() {
            return Err(PdfError::InvalidArgument("there is nothing typed to put on the pages".into()));
        }
    }
    let face = if running { Some(Face::new(&mark.face, &lines, making)?) } else { None };
    let (art, mut parts) = match (&mark.art, &job.brought) {
        _ if running => (None, Vec::new()),
        (Art::Colour, _) => (None, Vec::new()),
        (Art::Words(words), _) => (Some(words_art(mark, words, making)?), Vec::new()),
        (_, Some(Brought::Picture { width, height, rgba })) => (Some(picture_art(*width, *height, rgba, making)?), Vec::new()),
        (_, Some(Brought::Page(bytes))) => (Some(page_art(bytes, making)?), Vec::new()),
        (_, Some(Brought::Kept)) => kept.map_or((None, Vec::new()), |(art, parts)| (Some(art), parts)),
        (_, None) => return Err(PdfError::InvalidArgument("choose a picture or a page first".into())),
    };
    let asked = serde_json::to_string(mark).map_err(|e| PdfError::InvalidArgument(e.to_string()))?;
    let asked = making.add(body(&text(&asked)));
    parts.extend((first_part..making.next).map(|n| Object::Reference(n, 0)));

    let size = f64::from(mark.size);
    let opacity = f64::from(mark.opacity.clamp(0.0, 1.0));
    let lined = if running { Some(crate::text::line_metrics(&mark.face)?) } else { None };
    // Pages that get the same thing in the same place share it.
    let mut made: BTreeMap<Vec<u8>, Object> = BTreeMap::new();
    let (mut open, mut close) = (None, None);
    for (nth, &index) in wanted.iter().enumerate() {
        let page = &mut pages[index];
        let seen = Seen::of(file, &page.dict)
            .ok_or_else(|| PdfError::InvalidArgument(format!("page {} does not say how big it is", index + 1)))?;
        let mut drawn = cm(seen.back);
        if opacity < 1.0 {
            drawn.push_str("/O gs\n");
        }
        if let (Some(face), Some(lined)) = (&face, lined) {
            drawn.push_str(&colour(mark.color));
            let [left, top, right, bottom] = mark.margins.map(f64::from);
            for &(place, line) in &said[nth] {
                let line = &lines[line].1;
                let wide = f64::from(line.width()) * size;
                let x = match place % 3 {
                    0 => left,
                    1 => (left + seen.width - right - wide) / 2.0,
                    _ => seen.width - right - wide,
                };
                let y = if place < 3 { seen.height - top - f64::from(lined.ascent) * size } else { bottom + f64::from(lined.descent) * size };
                face.show(&mut drawn, line, size, x, y);
            }
        } else if let Some((_, w, h)) = &art {
            drawn.push_str(&placed(mark, &seen, *w, *h));
        } else {
            drawn.push_str(&colour(mark.color));
            let _ = writeln!(drawn, "0 0 {} {} re f", short(seen.width), short(seen.height));
        }

        let mut resources = Vec::new();
        if opacity < 1.0 {
            let share = share((opacity * 255.0).round() as u8);
            resources.push((&b"ExtGState"[..], dict(vec![(b"O", dict(vec![(b"ca", share.clone()), (b"CA", share)]))])));
        }
        if let Some(face) = &face {
            resources.push((b"Font", dict(vec![(b"F", face.reference.clone())])));
        }
        if let Some((art, ..)) = &art {
            resources.push((b"XObject", dict(vec![(ART, art.clone())])));
        }
        let mut d = form(seen.bounds, resources);
        d.set(KIND, text(mark.kind.label()));
        d.set(ASKED, asked.clone());
        d.set(PARTS, Object::Array(parts.clone()));
        if let Some((_, w, h)) = &art {
            d.set(b"PagifyArtSize", list(&[*w, *h]));
        }
        let written = write_stream(&d, &encode(drawn.as_bytes())?);
        let shape = made.entry(written.clone()).or_insert_with(|| making.add(written)).clone();

        let mut resources = as_dict(file, page.resources.as_ref()).unwrap_or_default();
        let mut forms = as_dict(file, resources.get(b"XObject")).unwrap_or_default();
        let called = (1..).map(|n| format!("PagifyMark{n}").into_bytes()).find(|n| forms.get(n).is_none()).unwrap_or_default();
        forms.set(&called, shape);
        resources.set(b"XObject", Object::Dict(forms));
        page.resources = Some(Object::Dict(resources));

        let stream = format!(
            "/Artifact <</Type /Pagination /Subtype /{}>> BDC q /{} Do Q EMC\n",
            mark.kind.artifact(),
            String::from_utf8_lossy(&called)
        );
        let stream = making.add(write_stream(&Dict::default(), stream.as_bytes()));
        let mut contents = streams(file, &page.dict)?;
        if mark.behind {
            contents.insert(0, stream);
        } else {
            // Fenced once: whatever the page did to its own space stays with it.
            let fenced = contents.iter().any(|s| as_dict(file, Some(s)).is_some_and(|d| d.get(FENCE).is_some()));
            if !fenced && !contents.is_empty() {
                let mut fence = |put: &mut Option<Object>, what: &[u8]| {
                    let mut d = Dict::default();
                    d.set(FENCE, Object::Bool(true));
                    put.get_or_insert_with(|| making.add(write_stream(&d, what))).clone()
                };
                contents.insert(0, fence(&mut open, b"q\n"));
                contents.push(fence(&mut close, b"\nQ\n"));
            }
            contents.push(stream);
        }
        page.dict.set(b"Contents", Object::Array(contents));
        touched.insert(index);
    }
    Ok(())
}

/// The art where it goes on a page: once, or all over it.
fn placed(mark: &PageMark, seen: &Seen, w: f64, h: f64) -> String {
    let (sin, cos) = f64::from(mark.turn).to_radians().sin_cos();
    // What it takes up once turned.
    let (tw, th) = (w * cos.abs() + h * sin.abs(), w * sin.abs() + h * cos.abs());
    let scale = f64::from(mark.scale).max(0.001);
    let k = if mark.to_page { scale * (seen.width / tw).min(seen.height / th) } else { scale };
    let (tw, th) = (tw * k, th * k);
    let [dx, dy] = mark.offset.map(f64::from);
    let middle = |side: i8, whole: f64, own: f64, off: f64| match side {
        -1 => own / 2.0 + off,
        0 => whole / 2.0 + off,
        _ => whole - own / 2.0 - off,
    };
    let (x, y) = (middle(mark.across, seen.width, tw, dx), middle(mark.up, seen.height, th, dy));
    let at = |x: f64, y: f64| {
        let own = then([1.0, 0.0, 0.0, 1.0, -w / 2.0, -h / 2.0], [k * cos, k * sin, -k * sin, k * cos, x, y]);
        format!("q {}/{} Do Q\n", cm(own), String::from_utf8_lossy(ART))
    };
    if !mark.tile {
        return at(x, y);
    }
    // No closer than keeps a page to some thousands of them.
    let (sx, sy) = ((tw + 36.0).max(seen.width / 60.0), (th + 36.0).max(seen.height / 60.0));
    let from = |middle: f64, step: f64| middle - (middle / step).ceil() * step;
    let mut out = String::new();
    let mut ty = from(y, sy);
    while ty < seen.height + sy {
        let mut tx = from(x, sx);
        while tx < seen.width + sx {
            out.push_str(&at(tx, ty));
            tx += sx;
        }
        ty += sy;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_asked() {
        let bates = Bates { digits: 5, start: 98, step: 2, prefix: "HSI-".into(), suffix: "/A".into() };
        assert_eq!(bates.at(0).unwrap(), "HSI-00098/A");
        assert_eq!(bates.at(3).unwrap(), "HSI-00104/A");
        assert_eq!(Bates { start: 1, step: -1, ..bates }.at(2), None);
        assert_eq!([1, 4, 9, 14, 1999].map(roman), ["i", "iv", "ix", "xiv", "mcmxcix"]);
        assert_eq!(roman(0), "0");

        let job = Job { mark: PageMark::default(), pages: vec![], brought: None, file: "a <<page>>.pdf".into(), date: "1 May".into(), taken: 0, shown: None };
        assert_eq!(fill("<<page>> of <<pages>>, <<page I>> <<file>> <<date>> <<what>> <<", 3, 9, &job, None), "3 of 9, III a <<page>>.pdf 1 May <<what>> <<");
    }

    #[test]
    fn a_turned_page_is_marked_as_it_is_seen() {
        let objects = |turn: i32| {
            super::super::lift::whole_file(&[
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                format!("<< /Type /Page /MediaBox [10 20 210 320] /Rotate {turn} >>").into_bytes(),
            ])
        };
        // Where the bottom left of what is seen is on the page itself.
        for (turn, corner, wide) in [(0, (10.0, 20.0), 200.0), (90, (210.0, 20.0), 300.0), (180, (210.0, 320.0), 200.0), (270, (10.0, 320.0), 300.0)] {
            let bytes = objects(turn);
            let file = File::parse(&bytes).unwrap();
            let seen = Seen::of(&file, &pages_of(&file).unwrap()[0].dict).unwrap();
            assert_eq!(((seen.back[4], seen.back[5]), seen.width), (corner, wide), "{turn}");
        }
    }
}
