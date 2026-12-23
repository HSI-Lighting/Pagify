//! A form's answers on their own, apart from the form: FDF and XFDF, which every PDF program
//! writes, plain XML, and tables of one form a row (CSV, and TXT with tabs).

use std::collections::BTreeMap;

use quick_xml::escape::{escape, resolve_predefined_entity};
use quick_xml::events::Event;

use super::form::{Field, FieldKind};
use super::measure::{dict, read_text, text};
use super::object::Lexer;
use super::{write_object, Object};
use crate::error::{PdfError, Result};

/// The name of each field, and what it holds.
pub type Answers = Vec<(String, Vec<String>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataKind {
    Fdf,
    Xfdf,
    Xml,
    Txt,
    Csv,
}

impl DataKind {
    pub const ALL: [DataKind; 5] = [DataKind::Fdf, DataKind::Xfdf, DataKind::Xml, DataKind::Txt, DataKind::Csv];

    pub fn extension(self) -> &'static str {
        match self {
            DataKind::Fdf => "fdf",
            DataKind::Xfdf => "xfdf",
            DataKind::Xml => "xml",
            DataKind::Txt => "txt",
            DataKind::Csv => "csv",
        }
    }
}

/// What the fields hold, for writing out. A password is left out of it.
pub fn answers(fields: &[Field]) -> Answers {
    fields
        .iter()
        .filter(|f| !matches!(f.kind, FieldKind::Button | FieldKind::Signature) && !f.password)
        .map(|f| match f.kind {
            FieldKind::Check | FieldKind::Radio if f.value.is_empty() => (f.name.clone(), vec!["Off".into()]),
            _ => (f.name.clone(), f.value.clone()),
        })
        .collect()
}

/// `answers` of the form in the file called `of`.
pub fn write(kind: DataKind, fields: &[Field], of: &str) -> Vec<u8> {
    let given = answers(fields);
    match kind {
        DataKind::Fdf => fdf(fields, &given, of),
        DataKind::Xfdf => {
            let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xfdf xmlns=\"http://ns.adobe.com/xfdf/\" xml:space=\"preserve\">");
            out += &format!("<f href=\"{}\"/><fields>", clean(of));
            branches(&given.iter().map(|(n, v)| (n.as_str(), v)).collect::<Vec<_>>(), &mut |step| match step {
                Step::In(called) => out += &format!("<field name=\"{}\">", clean(called)),
                Step::Holds(value) if value.is_empty() => out += "<value></value>",
                Step::Holds(value) => value.iter().for_each(|v| out += &format!("<value>{}</value>", clean(v))),
                Step::Out => out += "</field>",
            });
            (out + "</fields></xfdf>\n").into_bytes()
        }
        DataKind::Xml => {
            let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<fields xmlns:xfdf=\"http://ns.adobe.com/xfdf-transition/\">\n");
            for (called, value) in &given {
                // A field may be called what an element may not.
                let mut tag: String = called.chars().map(|c| if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' }).collect();
                if !tag.starts_with(|c: char| c.is_alphabetic() || c == '_') || tag.to_lowercase().starts_with("xml") {
                    tag.insert(0, '_');
                }
                let original = if tag == *called { String::new() } else { format!(" xfdf:original=\"{}\"", clean(called)) };
                let held = match value.as_slice() {
                    [] => String::new(),
                    [one] => clean(one),
                    several => several.iter().map(|v| format!("<value>{}</value>", clean(v))).collect(),
                };
                out += &format!("<{tag}{original}>{held}</{tag}>\n");
            }
            (out + "</fields>\n").into_bytes()
        }
        DataKind::Txt | DataKind::Csv => {
            let tabs = kind == DataKind::Txt;
            let mut rows = vec![Vec::new(), Vec::new()];
            if !tabs {
                rows[0].push(String::new());
                rows[1].push(of.to_owned());
            }
            for (called, value) in given {
                rows[0].push(called);
                rows[1].push(value.join(", "));
            }
            table(&rows, if tabs { '\t' } else { ',' })
        }
    }
}

/// The answers in a file of any of the kinds, for the form called `of`: a table may have several.
pub fn read(bytes: &[u8], of: &str) -> Result<Answers> {
    if bytes.windows(5).take(1024).any(|w| w == b"%FDF-") {
        return read_fdf(bytes);
    }
    let words = decoded(bytes);
    if words.trim_start().starts_with('<') {
        return read_xml(&words);
    }
    let (mut rows, _) = read_table(&words);
    let wrong = || PdfError::InvalidArgument("this file has no form answers in it".into());
    if rows.len() < 2 {
        return Err(wrong());
    }
    let names = rows.remove(0);
    let mine = rows.iter().position(|r| names[0].is_empty() && r.first().is_some_and(|f| f.eq_ignore_ascii_case(of)));
    let row = rows.swap_remove(mine.unwrap_or(0));
    let answers: Answers = names
        .into_iter()
        .zip(row)
        .filter(|(n, _)| !n.is_empty())
        .map(|(n, v)| (n, Some(v).filter(|v| !v.is_empty()).into_iter().collect()))
        .collect();
    if answers.is_empty() { Err(wrong()) } else { Ok(answers) }
}

/// A sheet with a row more for each form of `rows`, by the name of its file, and a column more
/// for each field it had none for. `sheet` is empty for a new one.
pub fn add_rows(sheet: &[u8], rows: &[(String, Answers)]) -> Vec<u8> {
    let (mut all, between) = read_table(&decoded(sheet));
    if all.is_empty() {
        all.push(vec![String::new()]);
    }
    for (file, given) in rows {
        let mut row = vec![String::new(); all[0].len()];
        if all[0][0].is_empty() {
            row[0].clone_from(file);
        }
        for (called, value) in given {
            let at = all[0].iter().position(|n| n == called).unwrap_or_else(|| {
                all[0].push(called.clone());
                row.push(String::new());
                all[0].len() - 1
            });
            row[at] = value.join(", ");
        }
        all.push(row);
    }
    table(&all, between)
}

enum Step<'a> {
    In(&'a str),
    Holds(&'a Vec<String>),
    Out,
}

/// Fields called `a.b` and `a.c` as `a` with `b` and `c` in it.
fn branches(fields: &[(&str, &Vec<String>)], to: &mut dyn FnMut(Step<'_>)) {
    let mut firsts: Vec<&str> = Vec::new();
    for (called, _) in fields {
        let first = called.split('.').next().unwrap_or(called);
        if !firsts.contains(&first) {
            firsts.push(first);
        }
    }
    for first in firsts {
        to(Step::In(first));
        fields.iter().filter(|(n, _)| *n == first).for_each(|(_, v)| to(Step::Holds(v)));
        let under: Vec<_> = fields
            .iter()
            .filter_map(|(n, v)| Some((n.strip_prefix(first)?.strip_prefix('.')?, *v)))
            .collect();
        branches(&under, to);
        to(Step::Out);
    }
}

fn clean(words: &str) -> String {
    let kept: String = words.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    escape(kept.as_str()).into_owned()
}

/// A name as PDF writes one: a space is `#20`.
pub(super) fn named(words: &str) -> Object {
    let plain = |b: u8| b.is_ascii_graphic() && !b"()<>[]{}/%#".contains(&b);
    Object::Name(words.bytes().flat_map(|b| if plain(b) { vec![b] } else { format!("#{b:02X}").into_bytes() }).collect())
}

fn fdf(fields: &[Field], given: &Answers, of: &str) -> Vec<u8> {
    let ticks = |called: &str| fields.iter().any(|f| f.name == called && matches!(f.kind, FieldKind::Check | FieldKind::Radio));
    // The whole name is known at the leaf only, so it is kept on the way down.
    let mut path: Vec<String> = Vec::new();
    let mut out = b"%FDF-1.2\n%\xE2\xE3\xCF\xD3\n1 0 obj\n<</FDF<</F".to_vec();
    write_object(&mut out, &text(of));
    out.extend_from_slice(b"/Fields[");
    let mut open = vec![false];
    branches(&given.iter().map(|(n, v)| (n.as_str(), v)).collect::<Vec<_>>(), &mut |step| match step {
        Step::In(called) => {
            if let Some(kids @ false) = open.last_mut().filter(|_| !path.is_empty()) {
                out.extend_from_slice(b"/Kids[");
                *kids = true;
            }
            path.push(called.to_owned());
            open.push(false);
            out.extend_from_slice(b"<</T");
            write_object(&mut out, &text(called));
        }
        Step::Holds(value) => {
            out.extend_from_slice(b"/V");
            let held = match value.as_slice() {
                [one] if ticks(&path.join(".")) => named(one),
                [] => text(""),
                [one] => text(one),
                several => Object::Array(several.iter().map(|v| text(v)).collect()),
            };
            write_object(&mut out, &held);
        }
        Step::Out => {
            path.pop();
            out.extend_from_slice(if open.pop() == Some(true) { b"]>>\n" } else { b">>\n" });
        }
    });
    out.extend_from_slice(b"]>>>>\nendobj\ntrailer\n");
    write_object(&mut out, &dict(vec![(b"Root", Object::Reference(1, 0))]));
    out.extend_from_slice(b"\n%%EOF\n");
    out
}

fn read_fdf(bytes: &[u8]) -> Result<Answers> {
    let mut objects: BTreeMap<u32, Object> = BTreeMap::new();
    for at in 0..bytes.len().saturating_sub(3) {
        if &bytes[at..at + 3] != b"obj" || at < 4 || bytes[..at].ends_with(b"end") {
            continue;
        }
        let head = &bytes[at.saturating_sub(24)..at];
        let mut before = head.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty()).rev().skip(1);
        let number = before.next().and_then(|w| {
            let digits = w.iter().rposition(|b| !b.is_ascii_digit()).map_or(0, |p| p + 1);
            std::str::from_utf8(&w[digits..]).ok()?.parse().ok()
        });
        if let (Some(number), Ok(object)) = (number, Lexer::new(bytes, at + 3).object()) {
            objects.insert(number, object);
        }
    }
    let follow = |o: &Object| -> Option<Object> {
        let mut now = o.clone();
        for _ in 0..16 {
            match now {
                Object::Reference(n, _) => now = objects.get(&n)?.clone(),
                found => return Some(found),
            }
        }
        None
    };
    let top = objects.values().find_map(|o| follow(o.as_dict()?.get(b"FDF")?));
    let fields = top.and_then(|t| follow(t.as_dict()?.get(b"Fields")?));
    let Some(Object::Array(fields)) = fields else {
        return Err(PdfError::InvalidArgument("this file has no form answers in it".into()));
    };
    let mut out = Answers::new();
    let mut waiting: Vec<(String, usize, Object)> = fields.into_iter().rev().map(|f| (String::new(), 0, f)).collect();
    while let Some((above, deep, field)) = waiting.pop() {
        let Some(Object::Dict(d)) = follow(&field) else { continue };
        let own = d.get(b"T").and_then(&follow).as_ref().and_then(read_text);
        let called = match own {
            Some(own) if above.is_empty() => own,
            Some(own) => format!("{above}.{own}"),
            None => above,
        };
        if let Some(Object::Array(kids)) = d.get(b"Kids").and_then(&follow).filter(|_| deep < 64) {
            waiting.extend(kids.into_iter().rev().map(|k| (called.clone(), deep + 1, k)));
        }
        let held = |o: &Object| match follow(o)? {
            Object::Name(raw) => Some(super::form::spelled(&raw)),
            other => read_text(&other),
        };
        let value = match d.get(b"V").and_then(&follow) {
            None => continue,
            Some(Object::Array(items)) => items.iter().filter_map(held).collect(),
            Some(one) => held(&one).into_iter().collect::<Vec<_>>(),
        };
        out.push((called, value.into_iter().filter(|v| !v.is_empty()).collect()));
    }
    Ok(out)
}

fn read_xml(words: &str) -> Result<Answers> {
    let wrong = |e: String| PdfError::InvalidArgument(format!("this file is not whole: {e}"));
    struct Open {
        called: Option<String>,
        is_value: bool,
        has_more: bool,
        words: String,
    }
    let mut reader = quick_xml::Reader::from_str(words);
    reader.config_mut().expand_empty_elements = true;
    let mut open: Vec<Open> = Vec::new();
    let mut out = Answers::new();
    let mut xfdf = false;
    loop {
        match reader.read_event().map_err(|e| wrong(e.to_string()))? {
            Event::Start(e) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                xfdf |= open.is_empty() && tag == "xfdf";
                let given = |key: &[u8]| {
                    let found = e.attributes().flatten().find(|a| a.key.local_name().as_ref() == key)?;
                    Some(found.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.into_owned())
                };
                let is_value = tag == "value" && open.last().is_some_and(|o| o.called.is_some());
                let called = match () {
                    _ if xfdf => (tag == "field").then(|| given(b"name")).flatten(),
                    _ if open.is_empty() || is_value => None,
                    _ => Some(given(b"original").unwrap_or(tag)),
                };
                if let Some(above) = open.last_mut() {
                    above.has_more = true;
                }
                open.push(Open { called, is_value, has_more: false, words: String::new() });
                if open.len() > 128 {
                    return Err(wrong("too much in one another".into()));
                }
            }
            Event::End(_) => {
                let names = || open.iter().filter_map(|o| o.called.as_deref()).collect::<Vec<_>>().join(".");
                let Some(last) = open.last() else { continue };
                if last.is_value || (!xfdf && last.called.is_some() && !last.has_more) {
                    let (called, held) = (names(), last.words.clone());
                    let held = (!held.is_empty()).then_some(held);
                    match out.last_mut().filter(|(n, _)| last.is_value && *n == called) {
                        Some((_, values)) => values.extend(held),
                        None => out.push((called, held.into_iter().collect())),
                    }
                }
                open.pop();
            }
            Event::Text(t) => {
                if let Some(last) = open.last_mut() {
                    last.words += &t.xml10_content().map_err(|e| wrong(e.to_string()))?;
                }
            }
            Event::CData(t) => {
                if let Some(last) = open.last_mut() {
                    last.words += &t.decode().map_err(|e| wrong(e.to_string()))?;
                }
            }
            Event::GeneralRef(r) => {
                let one = r.resolve_char_ref().map_err(|e| wrong(e.to_string()))?;
                if let Some(last) = open.last_mut() {
                    match one {
                        Some(c) => last.words.push(c),
                        None => last.words += resolve_predefined_entity(&r.decode().map_err(|e| wrong(e.to_string()))?).unwrap_or(""),
                    }
                }
            }
            Event::Eof if open.is_empty() => break,
            Event::Eof => return Err(wrong("it stops half way".into())),
            _ => {}
        }
    }
    if out.is_empty() {
        return Err(PdfError::InvalidArgument("this file has no form answers in it".into()));
    }
    Ok(out)
}

/// Words from a file in whichever way it holds them.
fn decoded(bytes: &[u8]) -> String {
    let wide = |b: &[u8], of: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&b.chunks_exact(2).map(|p| of([p[0], p[1]])).collect::<Vec<_>>())
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        _ => match std::str::from_utf8(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)) {
            Ok(words) => words.to_owned(),
            Err(_) => bytes.iter().map(|b| super::embed::win_ansi_char(*b).unwrap_or(*b as char)).collect(),
        },
    }
}

/// The rows of a table, and what is between its columns: spreadsheets in many countries write `;`.
fn read_table(words: &str) -> (Vec<Vec<String>>, char) {
    let first = words.lines().next().unwrap_or("");
    let count = |c: char| first.split('"').step_by(2).map(|part| part.matches(c).count()).sum::<usize>();
    let between = match (count('\t'), count(';'), count(',')) {
        (t, s, c) if t > s && t > c => '\t',
        (_, s, c) if s > c => ';',
        _ => ',',
    };
    let mut rows = vec![vec![String::new()]];
    let mut quoted = false;
    let mut chars = words.chars().peekable();
    while let Some(c) = chars.next() {
        let row = rows.last_mut().expect("one is there from the start");
        let cell = row.last_mut().expect("and has a cell");
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            c if quoted => cell.push(c),
            c if c == between => row.push(String::new()),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => rows.push(vec![String::new()]),
            c => cell.push(c),
        }
    }
    rows.retain(|r| r.iter().any(|c| !c.is_empty()));
    (rows, between)
}

/// With the mark in front that tells a spreadsheet which letters these are.
fn table(rows: &[Vec<String>], between: char) -> Vec<u8> {
    let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = String::from("\u{FEFF}");
    for row in rows {
        for n in 0..wide {
            if n > 0 {
                out.push(between);
            }
            let cell = row.get(n).map_or("", String::as_str);
            if cell.contains([between, '"', '\n', '\r']) || cell.starts_with(' ') || cell.ends_with(' ') {
                out += &format!("\"{}\"", cell.replace('"', "\"\""));
            } else {
                out += cell;
            }
        }
        out += "\r\n";
    }
    out.into_bytes()
}
