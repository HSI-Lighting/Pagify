//! A page read as what a person sees on it: paragraphs, tables, columns and pictures.
//!
//! A PDF holds none of these, only letters and lines at places. Tables are found from
//! the lines drawn round them, or from words that stand in columns; paragraphs from
//! lines that would have held the next word.

use std::collections::HashMap;

use pdf_core::document::{Color, DrawnKind, PageShape, Point, Rect, Rotation};
use pdf_core::ocr::RecognisedWord;

use crate::{PageRaster, Session};

type Rgb = [u8; 3];

#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Rgb,
    /// Space put between its letters, in points.
    pub spread: f32,
    /// How wide its letters are drawn against how they are cut: 1.0 as they are.
    pub squeeze: f32,
}

#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub rect: Rect,
    pub base: f32,
    pub look: Look,
    /// Its place in the file's own order, and whether a blank came before it there.
    pub(super) seq: usize,
    pub(super) blank_before: bool,
    /// The page's object it is part of; none for one inside a group, or read off a scan.
    pub object: Option<usize>,
}

/// Words that stand together on one line.
#[derive(Debug, Clone)]
pub struct Seg {
    pub words: Vec<Word>,
    pub rect: Rect,
    pub base: f32,
    pub size: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone)]
pub struct Para {
    /// Its lines on the page. One line of several segs is held apart by tabs.
    pub lines: Vec<Vec<Seg>>,
    pub align: Align,
    pub rtl: bool,
    /// From the edge the text starts at, and how much further in the first line is.
    pub indent: f32,
    pub first: f32,
    /// From one line to the next.
    pub pitch: f32,
    pub shade: Option<Rgb>,
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub col: usize,
    pub span: usize,
    pub rows: usize,
    pub blocks: Vec<Block>,
    pub shade: Option<Rgb>,
    /// Room left free on its left and its right.
    pub pad: (f32, f32),
    /// Left, top, right, bottom.
    pub borders: [Option<Rgb>; 4],
}

#[derive(Debug, Clone)]
pub struct Table {
    pub left: f32,
    pub cols: Vec<f32>,
    pub rows: Vec<(f32, Vec<Cell>)>,
    /// Whether it is a table to the reader too, and not only a way to stand things side by side.
    pub real: bool,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Para(Para),
    Table(Table),
    /// An area of the page, with the words on it or without, and how far in it stands.
    Picture { area: Rect, left: f32, words: bool },
    Rule { left: f32, width: f32, color: Rgb },
}

#[derive(Debug, Clone)]
pub struct Block {
    /// The space above it.
    pub gap: f32,
    pub kind: Kind,
}

pub struct Page {
    pub width: f32,
    pub height: f32,
    /// Where the content starts and ends.
    pub area: Rect,
    pub blocks: Vec<Block>,
    /// Pictures the words are printed over.
    pub behind: Vec<Rect>,
    /// Pictures that can stand on a slide by themselves.
    pub loose: Vec<Rect>,
    /// Words that do not run level: what they say, where, and how far they are turned (degrees, clockwise).
    pub turned: Vec<(Seg, f32)>,
    pub pictures: Pictures,
    /// How high all of it comes to when set one thing under another.
    pub tall: f32,
    /// Whether it was read to be put back where it stood, over a drawing of the page.
    pub placed: bool,
    /// Whether its drawings are in so many bits that they only make sense where they stand.
    scattered: bool,
}

impl Page {
    /// What of its height is only space between things.
    pub fn space(&self) -> f32 {
        self.blocks.iter().map(|b| b.gap).sum()
    }

    /// How much more there is than the page has room for.
    pub fn over(&self) -> f32 {
        self.tall - (self.height - self.area.top - 3.0)
    }

    /// A poster or a brochure page: words over pictures, or side by side in ways that one
    /// thing under another cannot show.
    pub fn is_design(&self) -> bool {
        let behind: f32 = self.behind.iter().map(|r| w(r) * h(r)).sum();
        behind > 0.35 * self.width * self.height || self.scattered || self.over() > 0.8 * self.space()
    }

    /// Each of its texts as it stands on the page: its lines, from one to the next, and how they are set.
    pub fn texts(&self) -> Vec<(Vec<&Seg>, f32, Align, bool, f32)> {
        fn walk<'a>(blocks: &'a [Block], out: &mut Vec<(Vec<&'a Seg>, f32, Align, bool, f32)>) {
            for block in blocks {
                match &block.kind {
                    Kind::Para(p) => match p.lines.as_slice() {
                        // Parts of a line with space between them are boxes of their own.
                        [line] => out.extend(line.iter().map(|s| (vec![s], 1.2 * s.size, p.align, s.rtl(), 0.0))),
                        lines => out.push((lines.iter().flatten().collect(), p.pitch, p.align, p.rtl, 0.0)),
                    },
                    Kind::Table(t) => t.rows.iter().flat_map(|(_, cells)| cells).for_each(|c| walk(&c.blocks, out)),
                    Kind::Picture { .. } | Kind::Rule { .. } => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.blocks, &mut out);
        out.extend(self.turned.iter().map(|(seg, turn)| (vec![seg], 1.2 * seg.size, Align::Left, seg.rtl(), *turn)));
        out
    }
}

/// The box a text stands in. One turned is given as it would lie level.
pub fn text_box(lines: &[&Seg], pitch: f32, turn: f32) -> Rect {
    let r = lines.iter().map(|s| s.rect).reduce(union).expect("a line");
    if turn == 0.0 {
        let top = lines[0].base - 0.8 * pitch;
        return Rect { top, bottom: top + pitch * lines.len() as f32, ..r };
    }
    let (s, c) = (turn.to_radians().sin().abs(), turn.to_radians().cos().abs());
    let (long, (x, y)) = ((w(&r) * c + h(&r) * s).max(1.0), mid(&r));
    Rect { left: x - long / 2.0, right: x + long / 2.0, top: y - pitch / 2.0, bottom: y + pitch / 2.0 }
}

/// The page drawn without its words, and with them.
pub struct Pictures {
    pub scale: f32,
    pub bare: PageRaster,
    /// For a slide: the page without its loose pictures either.
    pub floor: Option<PageRaster>,
    pub full: Option<PageRaster>,
}

fn w(r: &Rect) -> f32 {
    r.right - r.left
}
fn h(r: &Rect) -> f32 {
    r.bottom - r.top
}
fn mid(r: &Rect) -> (f32, f32) {
    ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
}
fn holds(r: &Rect, (x, y): (f32, f32)) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}
fn union(a: Rect, b: Rect) -> Rect {
    Rect { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}
fn meets(a: &Rect, b: &Rect, by: f32) -> bool {
    a.left <= b.right + by && b.left <= a.right + by && a.top <= b.bottom + by && b.top <= a.bottom + by
}
fn inside(a: &Rect, b: &Rect) -> f32 {
    let (x, y) = (a.right.min(b.right) - a.left.max(b.left), a.bottom.min(b.bottom) - a.top.max(b.top));
    if x <= 0.0 || y <= 0.0 { 0.0 } else { x * y / (w(a) * h(a)).max(0.01) }
}

pub fn is_rtl(text: &str) -> bool {
    let (mut rtl, mut ltr) = (0, 0);
    for c in text.chars() {
        match c as u32 {
            0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF => rtl += 1,
            // Tibetan, which is what the joined letters of some Persian fonts are wrongly said to be.
            0x0F00..=0x0FFF => {}
            _ if c.is_alphabetic() => ltr += 1,
            _ => {}
        }
    }
    rtl > ltr
}

impl Seg {
    pub(super) fn of(words: Vec<Word>) -> Seg {
        let rect = words.iter().map(|w| w.rect).reduce(union).expect("a word");
        let big = words.iter().max_by(|a, b| (a.look.size, a.text.len()).partial_cmp(&(b.look.size, b.text.len())).unwrap()).unwrap();
        let (base, size) = (big.base, big.look.size);
        Seg { words, rect, base, size }
    }

    pub fn rtl(&self) -> bool {
        is_rtl(&self.words.iter().map(|w| w.text.as_str()).collect::<String>())
    }

    /// Its words as they are read, those alike run together, with the blanks between them.
    pub fn runs(&self) -> Vec<(String, Look)> {
        let rtl = self.rtl();
        let words = as_read(&self.words, rtl);
        let mut out: Vec<(String, Look)> = Vec::new();
        for (i, word) in words.iter().enumerate() {
            let blank = i > 0 && {
                let before = words[i - 1];
                let gap = (word.rect.left - before.rect.right).max(before.rect.left - word.rect.right);
                let later = if word.seq > before.seq { word } else { before };
                if word.seq.abs_diff(before.seq) == 1 { later.blank_before || gap > 0.3 * word.look.size } else { gap > 0.12 * word.look.size }
            };
            match out.last_mut() {
                Some((text, look)) if *look == word.look => {
                    if blank {
                        text.push(' ');
                    }
                    text.push_str(&word.text);
                }
                last => {
                    // A blank belongs to the run before, where an underline does not start with it.
                    if let (true, Some((text, _))) = (blank, last) {
                        text.push(' ');
                    }
                    out.push((word.text.clone(), word.look.clone()));
                }
            }
        }
        if rtl {
            pair_brackets(&mut out);
        }
        out
    }

    pub fn text(&self) -> String {
        self.runs().into_iter().map(|(t, _)| t).collect()
    }
}

/// Brackets in a text read from the right are drawn turned round, and some files give the
/// drawn one for the one meant: they open first and close after.
fn pair_brackets(runs: &mut [(String, Look)]) {
    let is = |c: char| c == '(' || c == ')';
    if runs.iter().flat_map(|(t, _)| t.chars()).filter(|c| is(*c)).count() % 2 == 1 {
        return;
    }
    let mut open = false;
    for (text, _) in runs {
        *text = text
            .chars()
            .map(|c| {
                if !is(c) {
                    return c;
                }
                open = !open;
                if open { '(' } else { ')' }
            })
            .collect();
    }
}

/// Words in the order they are read: from the side the line starts at, and those that
/// run the other way turned round among themselves.
fn as_read(words: &[Word], rtl: bool) -> Vec<&Word> {
    let mut words: Vec<&Word> = words.iter().collect();
    words.sort_by(|a, b| a.rect.left.total_cmp(&b.rect.left));
    if rtl {
        words.reverse();
    }
    let other = |w: &Word| if rtl { !is_rtl(&w.text) && w.text.contains(|c: char| c.is_ascii_alphabetic()) } else { is_rtl(&w.text) };
    let own = |w: &Word| !other(w) && w.text.contains(char::is_alphabetic);
    let mut i = 0;
    while i < words.len() {
        if !other(words[i]) {
            i += 1;
            continue;
        }
        let end = (i..words.len()).take_while(|j| !own(words[*j])).filter(|j| other(words[*j])).last().unwrap_or(i);
        words[i..=end].reverse();
        i = end + 1;
    }
    words
}

/// `S M A R T` back to one word with space between its letters.
fn close_up(words: Vec<Word>) -> Vec<Word> {
    let lone = words.iter().filter(|w| w.text.chars().count() == 1 && w.text.starts_with(char::is_alphabetic)).count();
    if words.len() < 4 || lone * 10 < words.len() * 6 {
        return words;
    }
    let mut gaps: Vec<f32> = words.windows(2).map(|p| p[1].rect.left - p[0].rect.right).collect();
    gaps.sort_by(f32::total_cmp);
    let usual = gaps[gaps.len() / 2].max(0.0);
    if usual > 0.6 * words[0].look.size {
        return words;
    }
    let mut out: Vec<Word> = Vec::new();
    for mut word in words {
        word.look.spread = (usual * 10.0).round() / 10.0;
        match out.last_mut() {
            Some(last) if last.look == word.look && word.rect.left - last.rect.right < 1.6 * usual + 0.3 => {
                last.text += &word.text;
                last.rect = union(last.rect, word.rect);
            }
            _ => out.push(word),
        }
    }
    out
}

/// A line's runs, with a tab between its parts.
pub fn line_runs(line: &[Seg]) -> Vec<(String, Look)> {
    let mut out: Vec<(String, Look)> = Vec::new();
    for (i, seg) in line.iter().enumerate() {
        if let (true, Some((text, _))) = (i > 0, out.last_mut()) {
            text.push('\t');
        }
        out.extend(seg.runs());
    }
    out
}

impl Para {
    /// Its lines run together as one.
    pub fn runs(&self) -> Vec<(String, Look)> {
        let mut out: Vec<(String, Look)> = Vec::new();
        for line in &self.lines {
            let next = line_runs(line);
            if let (Some((text, _)), Some((after, _))) = (out.last_mut(), next.first()) {
                // ponytail: a word broken over two lines is only put back when it goes on in a small letter.
                let mut end = text.chars().rev();
                if end.next() == Some('-') && end.next().is_some_and(char::is_alphabetic) && after.starts_with(char::is_lowercase) {
                    text.pop();
                } else if end.next().is_some() || !text.is_empty() {
                    text.push(' ');
                }
            }
            for (text, look) in next {
                match out.last_mut() {
                    Some((so_far, same)) if *same == look => so_far.push_str(&text),
                    _ => out.push((text, look)),
                }
            }
        }
        if self.rtl {
            pair_brackets(&mut out);
        }
        out
    }

    pub fn text(&self) -> String {
        self.runs().into_iter().map(|(t, _)| t).collect()
    }
}

/// `ABCDEF+TimesNewRomanPS-BoldItalicMT` as Times New Roman, bold and italic.
fn face(name: &str) -> (String, bool, bool) {
    let name = name.split_once('+').map_or(name, |(tag, rest)| if tag.len() == 6 { rest } else { name });
    let low = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    let (bold, italic) = (has(&["bold", "black", "heavy", "demi"]), has(&["italic", "oblique"]));
    let family = name.split(['-', ',']).next().unwrap_or(name);
    let family = family.trim_end_matches("MT").trim_end_matches("PS");
    // Windows has these weights as fonts of their own.
    let weight = [("extralight", "ExtraLight"), ("semilight", "Semilight"), ("light", "Light"), ("thin", "Thin"), ("medium", "Medium"), ("black", "Black")]
        .into_iter()
        .find(|(w, _)| name.split_once('-').is_some_and(|(_, rest)| rest.to_lowercase().starts_with(w)))
        .map(|(_, w)| w);
    let known = match family.to_lowercase().replace(' ', "").as_str() {
        "" | "helvetica" | "arial" | "arialunicode" => Some("Arial"),
        "times" | "timesnewroman" => Some("Times New Roman"),
        "courier" | "couriernew" => Some("Courier New"),
        "dengxian" => Some("DengXian"),
        low if low.starts_with("cidfont") => Some("Arial"),
        _ => None,
    };
    let whole = |family: String| match weight {
        Some(weight) => (format!("{family} {weight}"), has(&["bold"]), italic),
        None => (family, bold, italic),
    };
    if let Some(known) = known {
        return whole(known.into());
    }
    let mut out = String::new();
    let mut before = ' ';
    for c in family.chars() {
        if c.is_uppercase() && before.is_lowercase() {
            out.push(' ');
        }
        out.push(c);
        before = c;
    }
    whole(out)
}

fn rgb(c: Color) -> Rgb {
    [c.r, c.g, c.b]
}

struct Read {
    level: Vec<Word>,
    turned: Vec<(Seg, f32)>,
}

/// The words on a page and how each looks.
fn words_on(session: &Session, page: usize) -> pdf_core::Result<Read> {
    let characters = session.raw_characters(page)?;
    let runs = session.text_runs(page)?;
    let names = session.run_font_names(page).unwrap_or_default();
    let styles = session.run_styles(page).unwrap_or_default();
    let drawn = session.run_text_looks(page, &runs.iter().map(|r| r.object).collect::<Vec<_>>()).unwrap_or_default();
    let mut faces: HashMap<&str, (String, bool, bool)> = HashMap::new();
    let looks: Vec<Look> = runs
        .iter()
        .map(|run| {
            let name = names.get(&run.object).map_or("", String::as_str);
            let (font, mut bold, italic) = faces.entry(name).or_insert_with(|| face(name)).clone();
            // Several weights of one face can carry one name; the letters themselves then tell.
            let says = ["light", "thin", "regular", "medium", "book"].iter().any(|w| name.to_lowercase().contains(w));
            bold |= !says && styles.get(&run.object).and_then(|s| s.stem_milli_em).is_some_and(|stem| (118..200).contains(&stem));
            let squeeze = drawn.get(&run.object).map_or(1.0, |s| s.squeeze * s.width_pct / 100.0);
            let squeeze = if (0.95..=1.05).contains(&squeeze) || !(0.1..6.0).contains(&squeeze) { 1.0 } else { (squeeze * 100.0).round() / 100.0 };
            Look { squeeze, font, size: (run.size * 2.0).round().max(2.0) / 2.0, bold, italic, underline: false, spread: 0.0, color: rgb(run.color) }
        })
        .collect();
    let angle = |i: usize| styles.get(&runs[i].object).map_or(0.0, |s| s.axis.1.atan2(s.axis.0).to_degrees());

    // Which runs are near a height, so a letter is not held against every one of them.
    const BAND: f32 = 12.0;
    let mut bands: HashMap<i32, Vec<usize>> = HashMap::new();
    // A letter's own box is as high as the line, and a full stop's run no higher than the stop.
    let rooms: Vec<Rect> = runs
        .iter()
        .map(|run| {
            let line = Rect { left: run.rect.left, top: run.origin.y - run.size, right: run.rect.right, bottom: run.origin.y + 0.35 * run.size };
            let r = union(run.rect, line);
            Rect { left: r.left - 0.5, top: r.top - 0.5, right: r.right + 0.5, bottom: r.bottom + 0.5 }
        })
        .collect();
    for i in 0..runs.len() {
        let r = &rooms[i];
        for band in (r.top / BAND).floor() as i32..=(r.bottom / BAND).floor() as i32 {
            bands.entry(band).or_default().push(i);
        }
    }

    let mut read = Read { level: Vec::new(), turned: Vec::new() };
    let mut now: Option<(Word, Option<usize>)> = None;
    let mut last_run: Option<usize> = None;
    let (mut seq, mut blank) = (0, false);
    let mut turned: HashMap<usize, Vec<Word>> = HashMap::new();
    let mut finish = |word: Option<(Word, Option<usize>)>| {
        if let Some((word, run)) = word {
            match run.filter(|i| angle(*i).abs() > 2.0) {
                Some(i) => turned.entry(i).or_default().push(word),
                None => read.level.push(word),
            }
        }
    };
    let mut unit = 0;
    for c in characters.text.chars() {
        // PDFium's mark for a hyphen at the end of a line.
        let c = if c == '\u{2}' { '-' } else { c };
        let at = unit * 4;
        unit += c.len_utf16();
        let Some(b) = characters.boxes.get(at..at + 4) else { break };
        let rect = Rect { left: b[0], top: b[1], right: b[2], bottom: b[3] };
        if c.is_whitespace() || c.is_control() || c == '\u{FFFE}' || c == '\u{FEFF}' {
            finish(now.take());
            blank = true;
            continue;
        }
        let centre = mid(&rect);
        let on = |i: &usize| holds(&rooms[*i], centre);
        let off = |i: usize| -((runs[i].origin.y - 0.3 * runs[i].size) - centre.1).abs();
        let run = last_run.filter(|i| on(i) && runs[*i].text.contains(c)).or_else(|| {
            let near = bands.get(&((centre.1 / BAND).floor() as i32))?;
            near.iter().copied().filter(|i| on(i)).max_by(|a, b| {
                let has = |i: &usize| runs[*i].text.contains(c);
                has(a).cmp(&has(b)).then(off(*a).total_cmp(&off(*b))).then(a.cmp(b))
            })
        });
        last_run = run;
        let joins = now.as_ref().is_some_and(|(word, of)| {
            let size = word.look.size;
            (of == &run || matches!((of, run), (Some(a), Some(b)) if looks[*a] == looks[b] && (runs[*a].origin.y - runs[b].origin.y).abs() < 0.2 * size))
                && (rect.left - word.rect.right).max(word.rect.left - rect.right) < size
                && rect.top < word.rect.bottom + 0.3 * size
                && word.rect.top < rect.bottom + 0.3 * size
        });
        if joins {
            let (word, _) = now.as_mut().expect("joined to it");
            word.text.push(c);
            word.rect = union(word.rect, rect);
            continue;
        }
        finish(now.take());
        let (look, base) = match run {
            Some(i) => (looks[i].clone(), runs[i].origin.y),
            // Inside a group: its letters are there, and nothing says what they are set in.
            // A letter's box is as high as its line, 1.15 of the size in most fonts.
            None => {
                let size = ((rect.bottom - rect.top) / 1.15 * 2.0).round().clamp(8.0, 288.0) / 2.0;
                (Look { squeeze: 1.0, font: "Arial".into(), size, bold: false, italic: false, underline: false, spread: 0.0, color: [0; 3] }, rect.bottom - 0.21 * size)
            }
        };
        now = Some((
            Word { text: c.into(), rect, base, look, seq, blank_before: blank, object: run.map(|i| runs[i].object) },
            run,
        ));
        (seq, blank) = (seq + 1, false);
    }
    finish(now.take());
    // Letters no run owns to and no font explains: lines and fills some programs draw with a font of their own.
    read.level.retain(|w| w.object.is_some() || !w.text.chars().all(|c| matches!(c as u32, 0x0870..=0x08FF | 0xE000..=0xF8FF)));
    let mut turned: Vec<(usize, Vec<Word>)> = turned.into_iter().collect();
    turned.sort_by_key(|(i, _)| *i);
    read.turned = turned.into_iter().map(|(i, words)| (Seg::of(words), angle(i))).collect();
    Ok(read)
}

/// Words read off a scan. How high a box is drawn round a word says little of its size, and how
/// wide a line runs says it well.
fn words_read(found: &[RecognisedWord]) -> Vec<Word> {
    // How wide Arial sets a word at size 1.
    let wide = |text: &str| -> f32 {
        text.chars()
            .map(|c| match c {
                'i' | 'j' | 'l' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | 'I' | 'f' | 't' | ' ' => 0.26,
                'r' | '-' | '(' | ')' | '[' | ']' | '/' | '"' => 0.34,
                'm' | 'w' | 'M' | 'W' | '%' | '@' => 0.86,
                c if c.is_uppercase() => 0.69,
                _ => 0.55,
            })
            .sum()
    };
    let mut found: Vec<&RecognisedWord> = found.iter().filter(|f| !f.text.trim().is_empty()).collect();
    found.sort_by(|a, b| a.rect.left.total_cmp(&b.rect.left));
    let mut lines: Vec<Vec<&RecognisedWord>> = Vec::new();
    for word in found {
        let r = &word.rect;
        let ends = |line: &&mut Vec<&RecognisedWord>| {
            let last = &line[line.len() - 1].rect;
            (mid(last).1 - mid(r).1).abs() < 0.45 * h(last).max(h(r)) && r.left - last.right < 3.0 * h(r).max(h(last))
        };
        match lines.iter_mut().find(ends) {
            Some(line) => line.push(word),
            None => lines.push(vec![word]),
        }
    }
    lines.sort_by(|a, b| a[0].rect.top.total_cmp(&b[0].rect.top));
    let mut measured: Vec<(f32, f32)> = lines
        .iter()
        .map(|line| {
            // The box ends where the ink does, a little inside the letters.
            let set: f32 = line.iter().map(|f| (wide(f.text.trim()) - 0.08).max(0.2)).sum();
            (line.iter().map(|f| w(&f.rect)).sum::<f32>() / set, set)
        })
        .collect();
    // Two or three letters measure badly: they are as large as the nearest line.
    let long: Vec<(f32, f32)> = lines.iter().zip(&measured).filter(|(_, m)| m.1 > 2.5).map(|(l, m)| (mid(&l[0].rect).1, m.0)).collect();
    for (line, m) in lines.iter().zip(&mut measured).filter(|(_, m)| m.1 <= 2.5) {
        let y = mid(&line[0].rect).1;
        if let Some((_, size)) = long.iter().min_by(|a, b| (a.0 - y).abs().total_cmp(&(b.0 - y).abs())) {
            m.0 = *size;
        }
    }
    // Lines of nearly one size are of one size: the one most of the letters near it are in.
    let mut left: Vec<(f32, f32)> = measured.clone();
    let mut sizes: Vec<f32> = Vec::new();
    while !left.is_empty() {
        let near = |at: f32| move |(size, _): &&(f32, f32)| (size / at).max(at / size) < 1.18;
        let weight = |at: f32| left.iter().filter(near(at)).map(|(_, n)| n).sum::<f32>();
        let at = left.iter().map(|(size, _)| *size).max_by(|a, b| weight(*a).total_cmp(&weight(*b))).expect("not empty");
        let size = left.iter().filter(near(at)).map(|(size, n)| size * n).sum::<f32>() / weight(at);
        sizes.push((size * 2.0).round().clamp(8.0, 288.0) / 2.0);
        left.retain(|m| !near(at)(&m));
    }
    let mut seq = 0;
    let mut out = Vec::new();
    for (line, (size, _)) in lines.iter().zip(measured) {
        let off = |s: &f32| (s / size).max(size / s);
        let size = sizes.iter().copied().min_by(|a, b| off(a).total_cmp(&off(b))).expect("one for each line");
        let middle = line.iter().map(|f| mid(&f.rect).1).sum::<f32>() / line.len() as f32;
        for f in line {
            out.push(Word {
                text: f.text.trim().into(),
                base: middle + 0.35 * size,
                rect: Rect { left: f.rect.left, right: f.rect.right, top: middle - 0.55 * size, bottom: middle + 0.55 * size },
                look: Look { squeeze: 1.0, font: "Arial".into(), size, bold: false, italic: false, underline: false, spread: 0.0, color: [0; 3] },
                seq,
                blank_before: true,
                object: None,
            });
            seq += 1;
        }
    }
    out
}

/// Words side by side into the pieces of line they make.
fn segs(mut words: Vec<Word>, upright: &[Line]) -> Vec<Seg> {
    words.sort_by(|a, b| a.rect.left.total_cmp(&b.rect.left));
    let span = |w: &Word| (w.base - 0.7 * w.look.size, w.base);
    let mut open: Vec<Vec<Word>> = Vec::new();
    for word in words {
        let (top, bottom) = span(&word);
        let near = open
            .iter_mut()
            .filter(|seg| {
                let last = seg.last().expect("never empty");
                let (t, b) = span(last);
                let shared = bottom.min(b) - top.max(t);
                let gap = word.rect.left - last.rect.right;
                let size = word.look.size.min(last.look.size);
                let height = word.base - 0.3 * size;
                shared > 0.5 * (bottom - top).min(b - t)
                    && gap < 1.3 * size
                    && gap > -1.0 * size
                    && !upright.iter().any(|l| l.at > last.rect.right - 1.0 && l.at < word.rect.left + 1.0 && l.from < height && l.to > height)
            })
            .min_by(|a, b| {
                let far = |s: &Vec<Word>| (word.base - s.last().unwrap().base).abs();
                far(a).total_cmp(&far(b))
            });
        match near {
            Some(seg) => seg.push(word),
            None => open.push(vec![word]),
        }
    }
    open.into_iter().map(|words| Seg::of(close_up(words))).collect()
}

/// A level or upright line a page draws.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Line {
    pub(crate) at: f32,
    pub(crate) from: f32,
    pub(crate) to: f32,
    /// What it is drawn in; none for the edge of a filled area.
    pub(crate) ink: Option<Rgb>,
}

#[derive(Default)]
pub(crate) struct Lines {
    pub(crate) level: Vec<Line>,
    pub(crate) upright: Vec<Line>,
}

const NEAR: f32 = 2.0;

pub(crate) fn bounds(shape: &PageShape) -> Option<Rect> {
    let mut points = shape.contours.iter().flatten();
    let first = points.next()?;
    let start = Rect { left: first.x, top: first.y, right: first.x, bottom: first.y };
    Some(points.fold(start, |r, p| union(r, Rect { left: p.x, top: p.y, right: p.x, bottom: p.y })))
}

/// The page's shapes, as the lines that could be a table's and the areas that are drawings.
pub(crate) fn sort_shapes(shapes: &[PageShape], width: f32, height: f32) -> (Lines, Vec<Rect>) {
    let mut lines = Lines::default();
    let mut drawings = Vec::new();
    for shape in shapes {
        if shape.fill.is_none() && shape.stroke.is_none() {
            continue;
        }
        let Some(rect) = bounds(shape) else { continue };
        if rect.right < 0.0 || rect.bottom < 0.0 || rect.left > width || rect.top > height {
            continue;
        }
        let ink = shape.stroke.or(shape.fill).map(rgb);
        // A bar thin enough to be a line.
        if shape.stroke.is_none() && w(&rect).min(h(&rect)) < 3.0 {
            if w(&rect) >= h(&rect) {
                lines.level.push(Line { at: mid(&rect).1, from: rect.left, to: rect.right, ink });
            } else {
                lines.upright.push(Line { at: mid(&rect).0, from: rect.top, to: rect.bottom, ink });
            }
            continue;
        }
        let ink = shape.stroke.map(rgb);
        let mut slanted = false;
        let mut found = Vec::new();
        for pair in shape.contours.iter().flat_map(|c| c.windows(2)) {
            let (a, b): (Point, Point) = (pair[0], pair[1]);
            let (dx, dy) = ((a.x - b.x).abs(), (a.y - b.y).abs());
            if dy <= 0.7 && dx > 0.7 {
                found.push((true, Line { at: (a.y + b.y) / 2.0, from: a.x.min(b.x), to: a.x.max(b.x), ink }));
            } else if dx <= 0.7 && dy > 0.7 {
                found.push((false, Line { at: (a.x + b.x) / 2.0, from: a.y.min(b.y), to: a.y.max(b.y), ink }));
            } else if dx.max(dy) > 0.7 {
                slanted = true;
            }
        }
        // A box with rounded corners is still a box.
        let boxy = found.iter().map(|(_, l)| l.to - l.from).sum::<f32>() > 0.8 * 2.0 * (w(&rect) + h(&rect));
        if (shape.curved || slanted) && boxy {
            // Its sides stop short of the corners.
            let side = |at, from, to| Line { at, from, to, ink };
            found = vec![
                (true, side(rect.top, rect.left, rect.right)),
                (true, side(rect.bottom, rect.left, rect.right)),
                (false, side(rect.left, rect.top, rect.bottom)),
                (false, side(rect.right, rect.top, rect.bottom)),
            ];
        }
        if (shape.curved || slanted) && !boxy {
            drawings.push(rect);
        } else {
            for (level, line) in found {
                if level { lines.level.push(line) } else { lines.upright.push(line) }
            }
        }
    }
    (Lines { level: tidy(lines.level), upright: tidy(lines.upright) }, drawings)
}

/// Lines on one another made one, and set at one place where they nearly were.
fn tidy(mut lines: Vec<Line>) -> Vec<Line> {
    lines.sort_by(|a, b| a.at.total_cmp(&b.at));
    let mut start = 0;
    for i in 1..=lines.len() {
        if i == lines.len() || lines[i].at - lines[i - 1].at > NEAR || lines[i].at - lines[start].at > 2.0 * NEAR {
            let at = lines[start..i].iter().map(|l| l.at).sum::<f32>() / (i - start) as f32;
            lines[start..i].iter_mut().for_each(|l| l.at = at);
            start = i;
        }
    }
    lines.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.ink.is_none().cmp(&b.ink.is_none())).then(a.from.total_cmp(&b.from)));
    let mut out: Vec<Line> = Vec::new();
    for line in lines {
        match out.last_mut() {
            Some(last) if last.at == line.at && last.ink == line.ink && line.from <= last.to + NEAR => last.to = last.to.max(line.to),
            _ => out.push(line),
        }
    }
    out
}

/// The lines of one table, and what it covers.
pub(crate) struct Grid {
    pub(crate) xs: Vec<f32>,
    pub(crate) ys: Vec<f32>,
    pub(crate) level: Vec<Line>,
    pub(crate) upright: Vec<Line>,
    pub(crate) rect: Rect,
}

fn root(of: &mut [usize], mut i: usize) -> usize {
    while of[i] != i {
        of[i] = of[of[i]];
        i = of[i];
    }
    i
}

/// Lines that cross or touch, taken together: each such set that closes round something.
pub(crate) fn grids(lines: &Lines) -> Vec<Grid> {
    let n = lines.level.len();
    let mut of: Vec<usize> = (0..n + lines.upright.len()).collect();
    // ponytail: every level line against every upright one; a sheet with ten thousand of each is a drawing, and is left alone.
    if n * lines.upright.len() > 20_000_000 {
        return Vec::new();
    }
    for (i, l) in lines.level.iter().enumerate() {
        for (j, u) in lines.upright.iter().enumerate() {
            if u.at >= l.from - 3.0 && u.at <= l.to + 3.0 && l.at >= u.from - 3.0 && l.at <= u.to + 3.0 {
                let (a, b) = (root(&mut of, i), root(&mut of, n + j));
                of[a] = b;
            }
        }
    }
    let mut sets: HashMap<usize, (Vec<Line>, Vec<Line>)> = HashMap::new();
    for (i, line) in lines.level.iter().chain(&lines.upright).enumerate() {
        let set = sets.entry(root(&mut of, i)).or_default();
        if i < n { set.0.push(*line) } else { set.1.push(*line) }
    }
    let places = |lines: &[Line]| {
        let mut at: Vec<f32> = lines.iter().map(|l| l.at).collect();
        at.sort_by(f32::total_cmp);
        at.dedup_by(|a, b| (*a - *b).abs() < NEAR);
        at
    };
    sets.into_values()
        .filter_map(|(level, upright)| {
            let (xs, ys) = (places(&upright), places(&level));
            (xs.len() > 1 && ys.len() > 1).then(|| Grid {
                rect: Rect { left: xs[0], top: ys[0], right: xs[xs.len() - 1], bottom: ys[ys.len() - 1] },
                xs,
                ys,
                level,
                upright,
            })
        })
        .collect()
}

/// The line that parts two cells, if there is one: `Some(ink)`.
pub(crate) fn parted(lines: &[Line], at: f32, from: f32, to: f32) -> Option<Option<Rgb>> {
    let middle = (from + to) / 2.0;
    let here = |l: &&Line| (l.at - at).abs() < NEAR && l.from <= middle && l.to >= middle;
    lines.iter().filter(here).map(|l| l.ink).max_by_key(|ink| ink.is_some())
}

#[derive(Debug, Clone)]
enum Atom {
    Text(Seg),
    Table(Table, Rect),
    Picture(Rect, bool),
    Rule(Line),
}

impl Atom {
    fn rect(&self) -> Rect {
        match self {
            // The line's own height, whatever its letters reach: `one` and `lift` stand on one line.
            Atom::Text(s) => Rect { top: s.base - 0.75 * s.size, bottom: s.base + 0.2 * s.size, ..s.rect },
            Atom::Table(_, r) | Atom::Picture(r, _) => *r,
            Atom::Rule(l) => Rect { left: l.from, top: l.at - 0.3, right: l.to, bottom: l.at + 0.3 },
        }
    }
}

/// What an area of the bare page is mostly coloured, unless that is white.
fn shade(bare: &PageRaster, scale: f32, r: &Rect) -> Option<Rgb> {
    let mut seen: HashMap<Rgb, usize> = HashMap::new();
    const N: usize = 9;
    for i in 0..N * N {
        let along = |a: f32, b: f32, n: usize| a + 1.2 + (b - a - 2.4) * n as f32 / (N - 1) as f32;
        let (x, y) = ((along(r.left, r.right, i % N) * scale) as usize, (along(r.top, r.bottom, i / N) * scale) as usize);
        if x < bare.width as usize && y < bare.height as usize {
            let at = (y * bare.width as usize + x) * 4;
            *seen.entry([0, 1, 2].map(|c| bare.pixels[at + c])).or_default() += 1;
        }
    }
    let (color, times) = seen.into_iter().max_by_key(|(_, n)| *n)?;
    (times * 10 >= N * N * 6 && color.iter().any(|c| *c < 250)).then_some(color)
}

/// Whether two pictures of a page are not the same within an area.
fn differs(a: &PageRaster, b: &PageRaster, scale: f32, r: &Rect) -> bool {
    let dot = |v: f32, most: u32| ((v * scale).max(0.0) as usize).min(most as usize);
    let (x0, x1) = (dot(r.left, a.width) * 4, dot(r.right + 1.0, a.width) * 4);
    (dot(r.top, a.height)..dot(r.bottom + 1.0, a.height)).any(|y| {
        let row = y * a.width as usize * 4;
        a.pixels[row + x0..row + x1] != b.pixels[row + x0..row + x1]
    })
}

struct Reader<'a> {
    bare: &'a PageRaster,
    scale: f32,
    /// What the whole page is coloured: that is paper.
    paper: Option<Rgb>,
}

impl Reader<'_> {
    fn shade(&self, r: &Rect) -> Option<Rgb> {
        shade(self.bare, self.scale, r).filter(|s| Some(*s) != self.paper)
    }

    /// A ruled table with what stands in each of its cells.
    fn table(&self, grid: &Grid, atoms: Vec<Atom>) -> Table {
        let (cols, rows) = (grid.xs.len() - 1, grid.ys.len() - 1);
        let mut of: Vec<usize> = (0..cols * rows).collect();
        for r in 0..rows {
            for c in 0..cols {
                if c + 1 < cols && parted(&grid.upright, grid.xs[c + 1], grid.ys[r], grid.ys[r + 1]).is_none() {
                    let (a, b) = (root(&mut of, r * cols + c), root(&mut of, r * cols + c + 1));
                    of[a.max(b)] = a.min(b);
                }
                if r + 1 < rows && parted(&grid.level, grid.ys[r + 1], grid.xs[c], grid.xs[c + 1]).is_none() {
                    let (a, b) = (root(&mut of, r * cols + c), root(&mut of, (r + 1) * cols + c));
                    of[a.max(b)] = a.min(b);
                }
            }
        }
        // Cells run together have to make a square block; one that does not takes in what it needs to.
        let boxes = loop {
            let mut boxes: HashMap<usize, [usize; 4]> = HashMap::new();
            for i in 0..cols * rows {
                let (r, c) = (i / cols, i % cols);
                let b = boxes.entry(root(&mut of, i)).or_insert([r, c, r, c]);
                *b = [b[0].min(r), b[1].min(c), b[2].max(r), b[3].max(c)];
            }
            let mut grew = false;
            for (id, [r0, c0, r1, c1]) in &boxes {
                for r in *r0..=*r1 {
                    for c in *c0..=*c1 {
                        let (a, b) = (root(&mut of, r * cols + c), root(&mut of, *id));
                        if a != b {
                            of[a.max(b)] = a.min(b);
                            grew = true;
                        }
                    }
                }
            }
            if !grew {
                break boxes;
            }
        };
        let mut held: HashMap<usize, Vec<Atom>> = HashMap::new();
        for atom in atoms {
            let (x, y) = mid(&atom.rect());
            let place = |at: &[f32], v: f32| at.iter().rposition(|a| *a <= v).unwrap_or(0).min(at.len() - 2);
            let id = root(&mut of, place(&grid.ys, y) * cols + place(&grid.xs, x));
            held.entry(id).or_default().push(atom);
        }
        let mut boxes: Vec<(usize, [usize; 4])> = boxes.into_iter().collect();
        boxes.sort_by_key(|(_, b)| (b[0], b[1]));
        let mut out: Vec<(f32, Vec<Cell>)> = (0..rows).map(|r| (grid.ys[r + 1] - grid.ys[r], Vec::new())).collect();
        for (id, [r0, c0, r1, c1]) in boxes {
            let area = Rect { left: grid.xs[c0], top: grid.ys[r0], right: grid.xs[c1 + 1], bottom: grid.ys[r1 + 1] };
            let inside = held.remove(&id).unwrap_or_default();
            let (blocks, tall) = self.flow(inside, area);
            if r0 == r1 {
                out[r0].0 = out[r0].0.max(tall);
            }
            out[r0].1.push(Cell {
                col: c0,
                span: c1 + 1 - c0,
                rows: r1 + 1 - r0,
                blocks,
                shade: self.shade(&area),
                pad: (0.0, 0.0),
                borders: [
                    parted(&grid.upright, area.left, area.top, area.bottom).flatten(),
                    parted(&grid.level, area.top, area.left, area.right).flatten(),
                    parted(&grid.upright, area.right, area.top, area.bottom).flatten(),
                    parted(&grid.level, area.bottom, area.left, area.right).flatten(),
                ],
            });
        }
        Table { left: grid.xs[0], cols: grid.xs.windows(2).map(|p| p[1] - p[0]).collect(), rows: out, real: cols * rows > 1 }
    }

    /// Things on the page put in the order they are read, within `area`, and how high they come to.
    fn flow(&self, mut atoms: Vec<Atom>, area: Rect) -> (Vec<Block>, f32) {
        // A line of text is as high as its letters: boxes of close lines reach into each other.
        let span = |a: &Atom| match a {
            Atom::Text(s) => (s.base - 0.72 * s.size, s.base),
            _ => (a.rect().top, a.rect().bottom),
        };
        atoms.sort_by(|a, b| span(a).0.total_cmp(&span(b).0));
        // What shares a height is one row.
        let mut rows: Vec<Vec<Atom>> = Vec::new();
        let mut reach = f32::MIN;
        for atom in atoms {
            let r = Rect { top: span(&atom).0, bottom: span(&atom).1, ..atom.rect() };
            // Lines of two columns seldom stand level; lines of one may reach into each other.
            let beside = rows.last().is_some_and(|row| row.iter().all(|a| a.rect().right < r.left || a.rect().left > r.right || span(a).1 < r.top + 0.5));
            let into = if beside { 0.1 } else { 0.35 };
            if !rows.is_empty() && r.top < reach - into * h(&r).min(12.0) {
                rows.last_mut().expect("not empty").push(atom);
            } else {
                rows.push(vec![atom]);
            }
            reach = if rows.last().is_some_and(|r| r.len() == 1) { r.bottom } else { reach.max(r.bottom) };
        }
        let mut out = Out { blocks: Vec::new(), at: area.top };
        let mut i = 0;
        while i < rows.len() {
            if columns(&rows[i]).len() > 1 {
                let used = self.side_by_side(&rows[i..], &area, &mut out);
                i += used;
                continue;
            }
            // One thing across: the lines that follow it may be the same paragraph.
            if let [Atom::Text(_)] = rows[i].as_slice() {
                let lines: Vec<Seg> = rows[i..]
                    .iter()
                    .map_while(|r| match r.as_slice() {
                        [Atom::Text(s)] => Some(s.clone()),
                        _ => None,
                    })
                    .collect();
                i += lines.len();
                self.paragraphs(lines, &area, &mut out);
                continue;
            }
            for atom in std::mem::take(&mut rows[i]) {
                self.one(atom, &area, &mut out);
            }
            i += 1;
        }
        (out.blocks, out.at - area.top)
    }

    fn one(&self, atom: Atom, area: &Rect, out: &mut Out) {
        let r = atom.rect();
        match atom {
            Atom::Text(seg) => self.paragraphs(vec![seg], area, out),
            Atom::Table(mut table, _) => {
                table.left -= area.left;
                let tall = table.rows.iter().map(|r| r.0).sum();
                out.put(r.top, tall, Kind::Table(table));
            }
            Atom::Picture(from, words) => out.put(r.top, h(&r), Kind::Picture { area: from, left: from.left - area.left, words }),
            Atom::Rule(l) => out.put(r.top, 1.0, Kind::Rule { left: l.from - area.left, width: l.to - l.from, color: l.ink.unwrap_or([0; 3]) }),
        }
    }

    /// Rows with things beside each other, from the first of `rows` on; says how many it took.
    fn side_by_side(&self, rows: &[Vec<Atom>], area: &Rect, out: &mut Out) -> usize {
        // As many rows as stand in the same columns.
        let mut taken = 1;
        let mut cols = columns(&rows[0]);
        let mut bottom = rows[0].iter().map(|a| a.rect().bottom).fold(0.0, f32::max);
        let mut together: Vec<Atom> = rows[0].clone();
        let form = |r: &Vec<Atom>| {
            let boxed = |a: &Atom| matches!(a, Atom::Table(t, r) if t.rows.len() == 1 && t.rows[0].1.len() == 1 && w(r) > 60.0);
            r.iter().any(boxed) && r.iter().any(|a| matches!(a, Atom::Text(_))) && r.iter().all(|a| boxed(a) || matches!(a, Atom::Text(_)))
        };
        // Lines across under every entry make it a list, whose entries are its rows.
        let across = |r: &Vec<Atom>| matches!(r.as_slice(), [Atom::Rule(l)] if l.to - l.from > 0.6 * w(area));
        let listed = rows.iter().take(10).filter(|r| across(r)).count() > 2;
        let mut end = 1;
        while end < rows.len() {
            let row = &rows[end];
            let top = row.iter().map(|a| a.rect().top).fold(f32::MAX, f32::min);
            let tall = row.iter().map(|a| h(&a.rect())).fold(0.0, f32::max);
            if top - bottom > (2.2 * tall).clamp(14.0, 40.0) {
                break;
            }
            // A line across the page under a row belongs to the row.
            if let [Atom::Rule(_)] = row.as_slice() {
                end += 1;
                continue;
            }
            // Names beside boxes to fill in go row by row, whatever stands above or below them.
            if !listed && form(row) != form(&rows[0]) {
                break;
            }
            let mut all = together.clone();
            all.extend(row.iter().cloned());
            let now = columns(&all);
            if now.len() < if listed { 2 } else { cols.len() } {
                break;
            }
            (together, cols) = (all, now);
            bottom = row.iter().map(|a| a.rect().bottom).fold(bottom, f32::max);
            end += 1;
            taken = end;
        }
        let rows = &rows[..taken];
        let single = |r: &Vec<Atom>| matches!(r.as_slice(), [Atom::Rule(_)]) || {
            let small = |a: &Atom| match a {
                Atom::Text(_) => true,
                // A box round a value, or a small mark, stands in a line like a word.
                Atom::Table(t, _) => t.rows.len() == 1 && t.rows[0].1.len() == 1,
                Atom::Picture(r, _) => h(r) < 40.0,
                Atom::Rule(_) => false,
            };
            r.iter().all(small) && columns(r).len() == r.len()
        };
        let level = rows.iter().all(single);
        let words = rows.iter().filter(|r| !matches!(r.as_slice(), [Atom::Rule(_)])).count();
        if level && words == 1 && rows[0].iter().all(|a| matches!(a, Atom::Text(_))) {
            // One line with gaps in it.
            let mut line: Vec<Seg> = rows[0].iter().filter_map(|a| if let Atom::Text(s) = a { Some(s.clone()) } else { None }).collect();
            line.sort_by(|a, b| a.rect.left.total_cmp(&b.rect.left));
            let size = line.iter().map(|s| s.size).fold(0.0, f32::max);
            let base = line[0].base;
            let rtl = line.iter().all(Seg::rtl);
            if rtl {
                line.reverse();
            }
            let indent = if rtl { area.right - line[0].rect.right } else { line[0].rect.left - area.left };
            let box_ = line.iter().map(|s| s.rect).reduce(union).expect("a seg");
            let para = Para { lines: vec![line], align: Align::Left, rtl, indent: indent.max(0.0), first: 0.0, pitch: 1.2 * size, shade: self.shade(&box_) };
            out.put(base - 0.96 * size, 1.2 * size, Kind::Para(para));
            return taken;
        }
        // Prose in columns is long lines under each other; a table's cells are short.
        let long = |c: &(f32, f32)| {
            let texts: Vec<&Seg> = together
                .iter()
                .filter_map(|a| if let Atom::Text(s) = a { Some(s) } else { None })
                .filter(|s| s.rect.left >= c.0 - 1.0 && s.rect.right <= c.1 + 1.0)
                .collect();
            let full = texts.iter().filter(|s| w(&s.rect) > 0.8 * (c.1 - c.0) && s.words.len() > 4).count();
            texts.len() > 3 && full * 2 > texts.len()
        };
        let edges: Vec<f32> = std::iter::once(area.left)
            .chain(cols.windows(2).map(|p| (p[1].0 - 3.0).max((p[0].1 + p[1].0) / 2.0)))
            .chain([area.right.max(cols[cols.len() - 1].1)])
            .collect();
        let widths: Vec<f32> = edges.windows(2).map(|p| p[1] - p[0]).collect();
        let which = |a: &Atom| edges[1..edges.len() - 1].iter().filter(|e| mid(&a.rect()).0 >= **e).count();
        let bare = |col, blocks, shade, pad, under| Cell { pad, col, span: 1, rows: 1, blocks, shade, borders: [None, None, None, under] };
        let by_rows = level && !cols.iter().any(long);
        let mut groups: Vec<Vec<Atom>> = if by_rows { rows.to_vec() } else { vec![together] };
        let by_lines = rows.iter().filter(|r| across(r)).count() > 2;
        if by_lines {
            groups = Vec::new();
            let mut new = true;
            for row in rows {
                if new || across(row) {
                    groups.push(row.clone());
                } else {
                    groups.last_mut().expect("one is open").extend(row.iter().cloned());
                }
                new = across(row);
            }
        }
        let top = groups[0].iter().map(|a| a.rect().top).fold(f32::MAX, f32::min);
        let tops: Vec<f32> = groups.iter().map(|g| g.iter().map(|a| a.rect().top).fold(f32::MAX, f32::min)).collect();
        let mut made: Vec<(f32, Vec<Cell>)> = Vec::new();
        for (n, group) in groups.into_iter().enumerate() {
            if let [Atom::Rule(l)] = group.as_slice() {
                if let Some((_, cells)) = made.last_mut() {
                    for (c, cell) in cells.iter_mut().enumerate() {
                        if l.from < cols[c].1 && l.to > cols[c].0 {
                            cell.borders[3] = Some(l.ink.unwrap_or([0; 3]));
                        }
                    }
                }
                continue;
            }
            let end = tops.get(n + 1..).and_then(|t| t.first()).copied().unwrap_or(bottom);
            let mut held: Vec<Vec<Atom>> = vec![Vec::new(); cols.len()];
            for atom in group {
                held[which(&atom)].push(atom);
            }
            let mut tall = (end - tops[n]).max(1.0);
            let cells = held
                .into_iter()
                .enumerate()
                .map(|(c, atoms)| {
                    let area = Rect { left: edges[c], top: tops[n], right: edges[c + 1], bottom: end };
                    let shade = self.shade(&area);
                    // A letter too wide in another font must not break the line.
                    let slack = (0.06 * (cols[c].1 - cols[c].0)).max(2.0);
                    let pad = ((cols[c].0 - area.left).max(0.0), (area.right - cols[c].1 - slack).max(0.0));
                    let (blocks, high) = self.flow(atoms, Rect { left: area.left + pad.0, right: cols[c].1, ..area });
                    tall = tall.max(high);
                    bare(c, blocks, shade, pad, None)
                })
                .collect();
            made.push((tall, cells));
        }
        // ponytail: two rows of a few words are as likely a heading's two halves; call it a table from three.
        let real = (by_rows || by_lines) && made.len() > 2;
        let tall = made.iter().map(|r| r.0).sum();
        out.put(top, tall, Kind::Table(Table { left: edges[0] - area.left, cols: widths, rows: made, real }));
        taken
    }

    /// Lines under each other, cut into paragraphs.
    fn paragraphs(&self, lines: Vec<Seg>, area: &Rect, out: &mut Out) {
        let all = lines.clone();
        let mut groups: Vec<Vec<Seg>> = Vec::new();
        for seg in lines {
            let goes_on = groups.last().is_some_and(|g: &Vec<Seg>| {
                let before = g.last().expect("a line");
                let pitch = seg.base - before.base;
                let usual = if g.len() > 1 { before.base - g[g.len() - 2].base } else { if seg.size < 14.0 { 1.75 * seg.size } else { 1.45 * seg.size } };
                let rtl = seg.rtl();
                let space = 0.25 * seg.size;
                let first = w(&seg.words[0].rect);
                // The next word would not have fitted: the line was full, and wrapped.
                // How far the lines set like this one reach.
                let start = |s: &Seg| if rtl { -s.rect.right } else { s.rect.left };
                let stop = |s: &Seg| if rtl { -s.rect.left } else { s.rect.right };
                let alike = || all.iter().filter(|s| (s.size - before.size).abs() < 0.5 && (start(s) - start(&seg)).abs() < 3.0);
                let far = alike().map(&stop).fold(stop(before), f32::max);
                let edge = (if rtl { -area.left } else { area.right }) - stop(before);
                // The longest line is always the longest: it wrapped only if something else says so.
                let sure = seg.words[0].text.starts_with(char::is_lowercase)
                    || before.words.last().is_some_and(|w| w.text.ends_with([',', '\u{60C}', '-']))
                    || before.words.len() > 4 && (edge < 0.06 * w(area) + space || alike().filter(|s| far - stop(s) < 2.0).count() > 1);
                let full = far - stop(before) < first + space && sure;
                // The first line may stand further in, or out, than the rest.
                let same_edge = (start(&seg) - start(&g[g.len() - 1])).abs() < if g.len() > 1 { 3.0 } else { 40.0 };
                let near = |a: f32, b: f32, by: f32| (a - b).abs() < by;
                let centred = near(mid(&seg.rect).0, mid(&before.rect).0, 3.0) && !near(seg.rect.left, before.rect.left, 3.0);
                near(seg.size, before.size, 0.12 * before.size + 0.3)
                    && pitch < (usual * 1.12).min(2.1 * seg.size)
                    && pitch > 0.8 * seg.size
                    && (g.len() < 2 || pitch > 0.85 * usual)
                    && ((same_edge && full && !starts_item(&seg)) || (centred && full))
                    && seg.words[0].look.bold == before.words.last().expect("a word").look.bold
            });
            match groups.last_mut() {
                Some(g) if goes_on => g.push(seg),
                _ => groups.push(vec![seg]),
            }
        }
        for lines in groups {
            let size = lines.iter().map(|s| s.size).fold(0.0, f32::max);
            let n = lines.len();
            let pitch = if n > 1 { (lines[n - 1].base - lines[0].base) / (n - 1) as f32 } else { 1.2 * size };
            let rtl = lines[0].rtl();
            let box_ = lines.iter().map(|s| s.rect).reduce(union).expect("a line");
            let (before, after) = (box_.left - area.left, area.right - box_.right);
            let centred = |s: &Seg| ((s.rect.left - area.left) - (area.right - s.rect.right)).abs() < 4.0;
            let ragged = n > 1 && lines.windows(2).any(|p| (p[0].rect.left - p[1].rect.left).abs() > 3.0);
            let flush = lines[..n - 1].iter().all(|s| box_.right - s.rect.right < 1.5 && s.rect.left - box_.left < 1.5);
            let (align, indent, first) = if lines.iter().all(centred) && before > 4.0 && (n == 1 || ragged || before > 12.0) {
                (Align::Center, 0.0, 0.0)
            } else {
                let (start, end) = if rtl { (after, before) } else { (before, after) };
                let edge = |s: &Seg| if rtl { area.right - s.rect.right } else { s.rect.left - area.left };
                if end < 4.0 && start > 20.0 && (n == 1 || ragged) {
                    (Align::Right, 0.0, 0.0)
                } else {
                    let rest = if n > 1 { edge(&lines[1]) } else { start };
                    (if n > 3 && flush { Align::Justify } else { Align::Left }, rest.max(0.0), edge(&lines[0]) - rest.max(0.0))
                }
            };
            let top = lines[0].base - 0.8 * pitch;
            let shade = self.shade(&box_);
            let lines = lines.into_iter().map(|s| vec![s]).collect();
            out.put(top, pitch * n as f32, Kind::Para(Para { lines, align, rtl, indent, first, pitch, shade }));
        }
    }
}

/// A bullet, a number before a point, or a name before a colon.
fn starts_item(seg: &Seg) -> bool {
    let word = &seg.words[0].text;
    let marks = ["\u{2022}", "\u{25CF}", "\u{25CB}", "\u{25AA}", "\u{25A0}", "\u{2013}", "-", "\u{F0B7}", "\u{2713}", "*", "o"];
    let numbered = word.len() < 5 && word.ends_with(['.', ')']) && word.chars().next().is_some_and(char::is_alphanumeric);
    // `Rated power: 40 W` under `Weight: 2 kg` is a line of its own.
    let named = !word.starts_with(char::is_lowercase) && seg.words.iter().take(4).any(|w| w.text.ends_with(':'));
    marks.contains(&word.as_str()) || numbered || named
}

/// Where the columns are that these things stand in: gaps nothing crosses.
fn columns(atoms: &[Atom]) -> Vec<(f32, f32)> {
    let mut spans: Vec<(f32, f32)> = atoms.iter().filter(|a| !matches!(a, Atom::Rule(_)) || atoms.len() == 1).map(|a| (a.rect().left, a.rect().right)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, f32)> = Vec::new();
    for (left, right) in spans {
        match out.last_mut() {
            Some(last) if left < last.1 + 4.0 => last.1 = last.1.max(right),
            _ => out.push((left, right)),
        }
    }
    out
}

struct Out {
    blocks: Vec<Block>,
    /// How far down the page what is written so far reaches.
    at: f32,
}

impl Out {
    fn put(&mut self, top: f32, height: f32, kind: Kind) {
        let gap = (top - self.at).max(0.0);
        self.at += gap + height;
        self.blocks.push(Block { gap, kind });
    }
}

/// Drawings that touch, as one.
fn gather(mut areas: Vec<Rect>) -> Vec<Rect> {
    // ponytail: past this it is one drawing over the whole of what it covers.
    if areas.len() > 4000 {
        return areas.into_iter().reduce(union).into_iter().collect();
    }
    loop {
        let before = areas.len();
        let mut out: Vec<Rect> = Vec::new();
        for area in areas {
            match out.iter_mut().find(|o| meets(o, &area, 5.0)) {
                Some(o) => *o = union(*o, area),
                None => out.push(area),
            }
        }
        areas = out;
        if areas.len() == before {
            return areas;
        }
    }
}

/// What a page is made into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    Word,
    /// Word again, with everything where the page has it: text boxes over a drawing of the page.
    WordAsPage,
    Excel,
    Slides,
}

/// Read a page. `scanned` holds the words read off it when it has none of its own.
pub fn read(session: &Session, page: usize, to: For, scanned: Option<&[RecognisedWord]>) -> pdf_core::Result<Page> {
    let size = session.page_sizes()?[page];
    let (width, height) = (size.width_pt, size.height_pt);
    let whole = Rect { left: 0.0, top: 0.0, right: width, bottom: height };
    let mut found = match scanned {
        Some(found) => Read { level: words_read(found), turned: Vec::new() },
        None => words_on(session, page)?,
    };
    // Sharp enough to print, and no more than 16 million dots.
    let scale = (200.0 / 72.0f32).min((16e6 / (width * height)).sqrt());
    let runs: Vec<usize> = session.text_runs(page)?.iter().map(|r| r.object).collect();
    let bare = session.render_page_hiding(page, scale, Rotation::None, &runs)?;

    let drawn = session.drawn_objects(page).unwrap_or_default();
    let mut pictures: Vec<Rect> = drawn
        .iter()
        .filter(|d| d.kind == DrawnKind::Picture)
        .map(|d| Rect { left: d.rect.left.max(0.0), top: d.rect.top.max(0.0), right: d.rect.right.min(width), bottom: d.rect.bottom.min(height) })
        .filter(|r| w(r) > 4.0 && h(r) > 4.0)
        .collect();
    let slide = matches!(to, For::Slides | For::WordAsPage);
    // A scan with its words laid unseen over it is a picture of the words.
    let mut full = None;
    if !found.level.is_empty() && scanned.is_none() {
        let seen = session.render_page(page, scale)?;
        let scan = pictures.iter().any(|p| inside(&whole, p) > 0.7);
        let changed = seen.pixels.chunks_exact(4).zip(bare.pixels.chunks_exact(4)).filter(|(a, b)| a != b).count();
        let letters: f32 = found.level.iter().map(|w| w.text.chars().count() as f32 * w.look.size * w.look.size * scale * scale).sum();
        if !scan {
            // Words under a picture, or in the paper's own colour, are not on the page for anyone who looks.
            found.turned.retain(|(s, _)| differs(&seen, &bare, scale, &s.rect));
            found.level.retain(|word| {
                let r = &word.rect;
                let part = |i: usize| Rect { left: r.left + w(r) * i as f32 / 4.0, right: r.left + w(r) * (i + 1) as f32 / 4.0, ..*r };
                let shown = (0..4).filter(|i| differs(&seen, &bare, scale, &part(*i))).count();
                word.object.is_none() || shown > if word.text.chars().count() > 2 { 2 } else { 0 }
            });
        } else if (changed as f32) < 0.01 * letters {
            pictures.retain(|p| inside(&whole, p) <= 0.7);
            if slide {
                found.level.clear();
            }
        }
        full = Some(seen);
    }
    if scanned.is_some() {
        pictures.clear();
    }
    let (mut loose, mut floor) = (Vec::new(), None);
    if slide {
        // What is inside a group cannot be hidden from the picture behind, so it stays there.
        found.level.retain(|w| w.object.is_some());
        let single: Vec<(usize, Rect)> = drawn
            .iter()
            .filter(|d| d.kind == DrawnKind::Picture && d.depth == 0)
            .map(|d| (d.object, Rect { left: d.rect.left.max(0.0), top: d.rect.top.max(0.0), right: d.rect.right.min(width), bottom: d.rect.bottom.min(height) }))
            .filter(|(_, r)| w(r) > 12.0 && h(r) > 12.0 && inside(&whole, r) < 0.6)
            .collect();
        // ponytail: a page cut into hundreds of strips is left as one picture.
        if single.len() <= 60 && !single.is_empty() {
            let hide: Vec<usize> = runs.iter().copied().chain(single.iter().map(|(o, _)| *o)).collect();
            floor = Some(session.render_page_hiding(page, scale, Rotation::None, &hide)?);
            loose = single.into_iter().map(|(_, r)| r).collect();
        }
    }

    let (mut lines, mut drawings) = if scanned.is_some() {
        (Lines::default(), Vec::new())
    } else {
        let mut shapes = session.page_shapes(page).unwrap_or_default();
        // White painted on white draws nothing; some programs lay it under every word.
        shapes.retain(|s| {
            let white = s.stroke.is_none() && s.fill.is_some_and(|c| c.r.min(c.g).min(c.b) > 250);
            let Some(r) = bounds(s).filter(|_| white) else { return true };
            let (x, y) = mid(&r);
            [(r.left - 2.0, y), (r.right + 2.0, y), (x, r.top - 2.0), (x, r.bottom + 2.0)].into_iter().any(|(x, y)| {
                let spot = Rect { left: x - 0.5, top: y - 0.5, right: x + 0.5, bottom: y + 0.5 };
                holds(&whole, (x, y)) && shade(&bare, scale, &spot).is_some_and(|c| c.iter().any(|v| *v <= 250))
            })
        });
        // A dot drawn before a line of text is its bullet.
        if !slide {
            let mut dots = Vec::new();
            shapes.retain(|s| {
                let Some(r) = bounds(s).filter(|r| s.curved && s.fill.is_some() && (1.0..6.0).contains(&w(r)) && (w(r) - h(r)).abs() < 0.8) else { return true };
                let on = |f: &&Word| mid(&r).1 < f.base && mid(&r).1 > f.base - 0.75 * f.look.size;
                let next = found.level.iter().filter(on).filter(|f| f.rect.left > r.right).min_by(|a, b| a.rect.left.total_cmp(&b.rect.left));
                let Some(next) = next.filter(|f| f.rect.left < r.right + 16.0) else { return true };
                if found.level.iter().filter(on).any(|f| f.rect.right <= r.right && f.rect.right > r.left - 20.0) {
                    return true;
                }
                let color = s.fill.filter(|_| to == For::Word).map_or(next.look.color, rgb); // A cell has one colour.
                // As near as a letter, so that the two stay one line.
                let rect = Rect { right: next.rect.left - 0.3 * next.look.size, top: next.rect.top, bottom: next.rect.bottom, left: r.left };
                dots.push(Word { text: "\u{2022}".into(), rect, look: Look { color, bold: false, italic: false, ..next.look.clone() }, seq: usize::MAX / 2, blank_before: true, ..next.clone() });
                false
            });
            found.level.extend(dots);
        }
        sort_shapes(&shapes, width, height)
    };
    // A line close under words and no longer than them is an underline.
    lines.level.retain(|l| {
        let under = |w: &Word| l.at > w.base - 0.05 * w.look.size && l.at < w.base + 0.3 * w.look.size;
        let on: Vec<usize> = (0..found.level.len()).filter(|i| under(&found.level[*i]) && found.level[*i].rect.left < l.to && found.level[*i].rect.right > l.from).collect();
        let Some(rect) = on.iter().map(|i| found.level[*i].rect).reduce(union) else { return true };
        if l.from < rect.left - 4.0 || l.to > rect.right + 4.0 || l.ink.is_none() {
            return true;
        }
        on.into_iter().for_each(|i| found.level[i].look.underline = true);
        false
    });

    let mut grids = grids(&lines);
    let big = |r: &Rect| inside(&whole, r) > 0.9;
    grids.retain(|g| w(&g.rect) > 8.0 && h(&g.rect) > 6.0 && !(big(&g.rect) && g.xs.len() + g.ys.len() < 6));
    // A table has lines on its four sides.
    let closed = |g: &Grid| {
        let covers = |lines: &[Line], at: f32, long: f32| lines.iter().filter(|l| (l.at - at).abs() < NEAR).map(|l| l.to - l.from).fold(0.0, f32::max) > 0.8 * long;
        let r = &g.rect;
        covers(&g.level, r.top, w(r)) && covers(&g.level, r.bottom, w(r)) && covers(&g.upright, r.left, h(r)) && covers(&g.upright, r.right, h(r))
    };
    let occupied = |g: &Grid| {
        let place = |at: &[f32], v: f32| at.iter().rposition(|a| *a <= v).unwrap_or(0);
        let mut full: Vec<(usize, usize)> = found.level.iter().map(|w| mid(&w.rect)).filter(|m| holds(&g.rect, *m)).map(|(x, y)| (place(&g.xs, x), place(&g.ys, y))).collect();
        full.sort_unstable();
        full.dedup();
        full.len()
    };
    // Many cells and next to no words is a drawing of something.
    let drawing = |g: &Grid| {
        let cells = (g.xs.len() - 1) * (g.ys.len() - 1);
        let words = found.level.iter().filter(|w| holds(&g.rect, mid(&w.rect))).count();
        words == 0 && cells < 2 || cells > 1 && !closed(g) && (words < 12 || occupied(g) * 2 < cells) || cells > 24 && words * 8 < cells || cells > 20_000
    };
    grids.retain(|g| {
        let out = drawing(g);
        // An empty box is only worth a picture when it is filled or drawn round.
        if out && w(&g.rect) > 12.0 && h(&g.rect) > 12.0 {
            drawings.push(g.rect);
        }
        !out
    });
    // Boxes that touch a drawing and hold no table of words are part of the drawing.
    let table = |g: &Grid| occupied(g) > 2 && occupied(g) * 3 >= (g.xs.len() - 1) * (g.ys.len() - 1);
    let apart = |r: &Rect| !grids.iter().any(|g| meets(&g.rect, r, 1.0));
    let mut strokes: Vec<Rect> = lines
        .level
        .iter()
        .filter(|l| l.to - l.from < 0.6 * width)
        .map(|l| Rect { left: l.from, top: l.at, right: l.to, bottom: l.at })
        .chain(lines.upright.iter().filter(|l| l.to - l.from < 0.4 * height).map(|l| Rect { left: l.at, top: l.from, right: l.at, bottom: l.to }))
        .filter(apart)
        .collect();
    let mut clusters = gather(drawings.into_iter().chain(pictures).collect());
    loop {
        let (part, rest): (Vec<Grid>, Vec<Grid>) = grids.into_iter().partition(|g| !table(g) && clusters.iter().any(|c| meets(c, &g.rect, 2.0) && !(inside(c, &g.rect) > 0.9 && found.level.iter().any(|w| holds(&g.rect, mid(&w.rect)) && !holds(c, mid(&w.rect))))));
        grids = rest;
        let mut more: Vec<Rect> = part.into_iter().map(|g| g.rect).collect();
        // So are lines that lead up to it.
        strokes.retain(|l| {
            let of = clusters.iter().any(|c| meets(c, l, 3.0) && inside(&Rect { left: l.left - 0.2, right: l.right + 0.2, top: l.top - 0.2, bottom: l.bottom + 0.2 }, c) < 0.99);
            if of {
                more.push(*l);
            }
            !of
        });
        if more.is_empty() {
            break;
        }
        clusters = gather(clusters.into_iter().chain(more).collect());
    }
    let ruled = |r: &Rect| clusters.iter().any(|c| inside(&Rect { bottom: r.bottom + 0.5, ..*r }, c) > 0.5) || grids.iter().any(|g| meets(&g.rect, r, 1.0));
    let rules: Vec<Line> = lines
        .level
        .iter()
        .filter(|l| l.to - l.from > 20.0 && l.ink.is_some_and(|c| c.iter().any(|v| *v < 245)))
        .filter(|l| !ruled(&Rect { left: l.from, top: l.at, right: l.to, bottom: l.at }))
        .copied()
        .collect();

    let bits = clusters.iter().filter(|r| (w(r) < 9.0) != (h(r) < 9.0) && w(r) * h(r) > 20.0).count();
    let scattered = clusters.len() > 25 || bits > 3;
    if to == For::Excel {
        // The small print of a drawing says nothing in a sheet that does not show the drawing.
        found.turned.retain(|(s, _)| s.size >= 5.0);
        found.level.retain(|w| w.look.size >= 5.0 || !clusters.iter().any(|c| holds(c, mid(&w.rect))));
    }
    let mut figures: Vec<Rect> = Vec::new();
    let mut behind: Vec<Rect> = Vec::new();
    if to == For::Word {
        let area = |r: &Rect| w(r) * h(r);
        let words_in = |r: &Rect| found.level.iter().filter(|w| holds(r, mid(&w.rect))).collect::<Vec<_>>();
        for r in clusters.iter().copied() {
            let r = Rect { left: r.left.max(0.0), top: r.top.max(0.0), right: r.right.min(width), bottom: r.bottom.min(height) };
            if w(&r) < 9.0 || h(&r) < 9.0 {
                continue;
            }
            let on = words_in(&r);
            let covered: f32 = on.iter().map(|w| area(&w.rect)).sum();
            // Under a table or a text it is a background; a few labels are part of the drawing.
            if grids.iter().any(|g| (g.xs.len() > 2 || g.ys.len() > 2) && inside(&g.rect, &r) > 0.8) || covered > 0.12 * area(&r) && on.len() > 3 || big(&r) && on.len() > 40 {
                behind.push(r);
            } else {
                figures.push(r);
            }
        }
    }
    let labelled: Vec<bool> = figures.iter().map(|f| found.level.iter().any(|w| holds(f, mid(&w.rect)))).collect();
    if labelled.contains(&true) || !found.turned.is_empty() {
        full = Some(match full {
            Some(full) => full,
            None => session.render_page(page, scale)?,
        });
        found.level.retain(|w| !figures.iter().any(|f| holds(f, mid(&w.rect))));
        found.turned.retain(|(s, _)| !figures.iter().any(|f| holds(f, mid(&s.rect))));
    }

    let paper = shade(&bare, scale, &whole);
    let reader = Reader { bare: &bare, scale, paper };
    // Boxes to fill in stand so close that they look like one table; the names beside them say otherwise.
    let mut split = Vec::new();
    for grid in grids {
        let rows: Vec<(f32, f32)> = grid.ys.windows(2).map(|y| (y[0], y[1])).filter(|(a, b)| b - a > 6.0).collect();
        let named = |(top, bottom): &&(f32, f32)| {
            found.level.iter().any(|w| {
                let (x, y) = mid(&w.rect);
                y > *top && y < *bottom && (x < grid.rect.left && x > grid.rect.left - 200.0 || x > grid.rect.right && x < grid.rect.right + 200.0)
            })
        };
        if grid.xs.len() != 2 || rows.len() < 2 || rows.iter().filter(named).count() * 3 < rows.len() * 2 {
            split.push(grid);
            continue;
        }
        split.extend(rows.into_iter().map(|(top, bottom)| Grid {
            xs: grid.xs.clone(),
            ys: vec![top, bottom],
            level: grid.level.clone(),
            upright: grid.upright.clone(),
            rect: Rect { top, bottom, ..grid.rect },
        }));
    }
    let mut grids = split;
    // Words of different cells are never one piece, however close they stand.
    grids.sort_by(|a, b| (w(&a.rect) * h(&a.rect)).total_cmp(&(w(&b.rect) * h(&b.rect))));
    let mut cells: HashMap<(usize, usize, usize), Vec<Word>> = HashMap::new();
    for word in std::mem::take(&mut found.level) {
        let at = mid(&word.rect);
        let key = grids.iter().position(|g| holds(&g.rect, at)).map_or((usize::MAX, 0, 0), |g| {
            let place = |lines: &[Line], at: f32, along: f32| lines.iter().filter(|l| l.at <= at && l.from <= along && l.to >= along).map(|l| l.at.to_bits() as usize).max().unwrap_or(0);
            (g, place(&grids[g].upright, at.0, at.1), place(&grids[g].level, at.1, at.0))
        });
        cells.entry(key).or_default().push(word);
    }
    let mut cells: Vec<_> = cells.into_iter().collect();
    cells.sort_by_key(|(key, _)| *key);
    let mut atoms: Vec<Atom> = cells.into_iter().flat_map(|(_, words)| segs(words, &lines.upright)).map(Atom::Text).collect();
    atoms.extend(figures.iter().zip(&labelled).map(|(r, words)| Atom::Picture(*r, *words)));
    atoms.extend(rules.into_iter().map(Atom::Rule));
    for grid in &grids {
        let (held, rest): (Vec<Atom>, Vec<Atom>) = atoms.into_iter().partition(|a| holds(&grid.rect, mid(&a.rect())) && inside(&a.rect(), &grid.rect) > 0.5);
        atoms = rest;
        atoms.push(Atom::Table(reader.table(grid, held), grid.rect));
    }
    let area = atoms.iter().map(Atom::rect).reduce(union).unwrap_or(whole);
    let area = Rect { left: area.left.clamp(0.0, width - 10.0), top: area.top.clamp(0.0, height - 10.0), right: area.right.min(width), bottom: area.bottom.min(height) };
    let (blocks, tall) = reader.flow(atoms, area);
    Ok(Page { tall, placed: slide, scattered, width, height, area, blocks, behind, loose, turned: found.turned, pictures: Pictures { scale, bare, floor, full } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_is_named_as_a_person_would_find_it() {
        assert_eq!(face("ABCDEF+TimesNewRomanPS-BoldItalicMT"), ("Times New Roman".into(), true, true));
        assert_eq!(face("BCDEEE+Calibri,Bold"), ("Calibri".into(), true, false));
        assert_eq!(face("OpenSans-Regular"), ("Open Sans".into(), false, false));
        assert_eq!(face("CopperplateGothic-Light"), ("Copperplate Gothic Light".into(), false, false));
        assert_eq!(face("Arial-Black"), ("Arial Black".into(), false, false));
        assert_eq!(face("Helvetica"), ("Arial".into(), false, false));
    }

    fn word(text: &str, left: f32, base: f32, seq: usize) -> Word {
        let rect = Rect { left, top: base - 7.0, right: left + 5.0 * text.chars().count() as f32, bottom: base };
        let look = Look { squeeze: 1.0, font: "Arial".into(), size: 10.0, bold: false, italic: false, underline: false, spread: 0.0, color: [0; 3] };
        Word { text: text.into(), rect, base, look, seq, blank_before: true, object: None }
    }

    fn line(words: &str, left: f32, base: f32) -> Vec<Word> {
        let mut x = left;
        words
            .split(' ')
            .enumerate()
            .map(|(i, text)| {
                let word = word(text, x, base, i);
                x = word.rect.right + 3.0;
                word
            })
            .collect()
    }

    fn flow(words: Vec<Word>) -> Vec<Block> {
        let bare = PageRaster { width: 1, height: 1, pixels: vec![255; 4], from_cache: false };
        let reader = Reader { bare: &bare, scale: 1.0, paper: None };
        let atoms: Vec<Atom> = segs(words, &[]).into_iter().map(Atom::Text).collect();
        let area = atoms.iter().map(Atom::rect).reduce(union).unwrap();
        reader.flow(atoms, area).0
    }

    #[test]
    fn a_full_line_runs_on_and_a_short_one_ends_the_paragraph() {
        let words = [line("the first line is a full one", 50.0, 100.0), line("and ends here", 50.0, 112.0), line("then another starts on its own", 50.0, 124.0)].concat();
        let texts: Vec<String> = flow(words).iter().map(|b| if let Kind::Para(p) = &b.kind { p.text() } else { panic!("{b:?}") }).collect();
        assert_eq!(texts, ["the first line is a full one and ends here", "then another starts on its own"]);
    }

    #[test]
    fn lines_of_a_scan_are_of_one_size_however_high_their_boxes() {
        let read = |text: &str, top: f32, high: f32, right: f32| RecognisedWord {
            text: text.into(),
            rect: Rect { left: 50.0, top, right, bottom: top + high },
            confidence: 1.0,
            char_confidence: Vec::new(),
        };
        let words = words_read(&[read("transmission", 100.0, 9.0, 112.0), read("protection", 116.0, 14.0, 98.0), read("a", 132.0, 5.0, 56.0)]);
        assert!(words.iter().all(|w| w.look.size == words[0].look.size), "{words:?}");
        assert!((9.0..13.0).contains(&words[0].look.size), "{}", words[0].look.size);
    }

    #[test]
    fn words_in_columns_are_a_table_row_by_row() {
        let words = (0..4).flat_map(|r| [line("item", 50.0, 100.0 + 14.0 * r as f32), line("12", 200.0, 100.0 + 14.0 * r as f32), line("each", 300.0, 100.0 + 14.0 * r as f32)].concat()).collect();
        let blocks = flow(words);
        let [Block { kind: Kind::Table(t), .. }] = blocks.as_slice() else { panic!("{blocks:?}") };
        assert!(t.real);
        assert_eq!((t.cols.len(), t.rows.len()), (3, 4));
    }
}
