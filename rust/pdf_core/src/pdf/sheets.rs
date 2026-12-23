//! New pages, made of words, boxes and other files' pages: the text files From
//! Files sets in type, and the report Compare makes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::content::encode;
use super::lift::{copy_graph, whole_file};
use super::measure::{as_dict, dict, name, number, pages_of};
use super::page_marks::{body, cm, colour, drawing, form, shaped, streams, Face, Making, Seen};
use super::{write_stream, File, Object};
use crate::error::{PdfError, Result};
use crate::text::ShapedText;

/// Places are in points from a sheet's top left corner.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// Words on one line, from `x`, standing on `y`.
    Words { x: f32, y: f32, size: f32, face: String, words: String, color: [u8; 3] },
    /// Left, top, right, bottom. What is under a filled one shows through, as
    /// under a highlighter.
    Box { rect: [f32; 4], fill: Option<[u8; 3]>, line: Option<([u8; 3], f32)> },
    /// Page `page` of file `file`, fitted to `rect`.
    Page { file: usize, page: usize, rect: [f32; 4] },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Item>,
}

/// `sheets` as a new file. `files` are the ones its [`Item::Page`]s come from.
// ponytail: a layer that is off in one of `files` shows, as it does in a page
// background. Carry the layers over, as Combine does, if that misleads somebody.
pub fn write(files: &[Vec<u8>], sheets: &[Sheet]) -> Result<Vec<u8>> {
    // 1 and 2 are the catalogue and the pages.
    let mut making = Making { next: 3, added: Vec::new() };
    let items = || sheets.iter().flat_map(|s| &s.items);

    let mut lines: BTreeMap<&str, BTreeMap<&str, ShapedText>> = BTreeMap::new();
    let mut wanted: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for item in items() {
        match item {
            Item::Words { face, words, .. } => {
                let of = lines.entry(face).or_default();
                if !of.contains_key(words.as_str()) {
                    of.insert(words, shaped(face, words)?.1);
                }
            }
            Item::Page { file, page, .. } => {
                wanted.entry(*file).or_default().insert(*page);
            }
            Item::Box { .. } => {}
        }
    }
    let mut faces = BTreeMap::new();
    for (called, of) in &lines {
        let all: Vec<(String, ShapedText)> = of.iter().map(|(words, shape)| ((*words).to_owned(), shape.clone())).collect();
        faces.insert(*called, (format!("F{}", faces.len()), Face::new(called, &all, &mut making)?));
    }

    // Each wanted page as a form, by its file and its number, with its size as seen.
    let mut placed: BTreeMap<(usize, usize), (Object, f64, f64)> = BTreeMap::new();
    for (&at, pages) in &wanted {
        let file = File::parse(files.get(at).ok_or_else(|| PdfError::InvalidArgument("there is no such file".into()))?)?;
        let theirs = pages_of(&file)?;
        let of = |index: usize| theirs.get(index).ok_or(PdfError::PageOutOfRange { index, count: theirs.len() });
        // All at once, so that what the pages share is copied once.
        let resources = pages.iter().map(|&p| Ok(Object::Dict(as_dict(&file, of(p)?.resources.as_ref()).unwrap_or_default()))).collect::<Result<Vec<_>>>()?;
        let (resources, copies) = copy_graph(&file, &Object::Array(resources), making.next)?;
        making.next += copies.len() as u32;
        making.added.extend(copies);
        let Object::Array(resources) = resources else { unreachable!("copied as one") };
        for (&p, resources) in pages.iter().zip(resources) {
            let page = of(p)?;
            let unreadable = || PdfError::InvalidArgument(format!("page {} cannot be read", p + 1));
            let seen = Seen::of(&file, &page.dict).ok_or_else(unreadable)?;
            let mut drawn = Vec::new();
            for stream in streams(&file, &page.dict)? {
                drawn.extend(drawing(&file, &stream)?.ok_or_else(unreadable)?);
                drawn.push(b'\n');
            }
            let mut d = form(seen.bounds, vec![]);
            d.set(b"Resources", resources);
            d.set(b"Matrix", seen.upright());
            placed.insert((at, p), (making.add(write_stream(&d, &encode(&drawn)?)), seen.width, seen.height));
        }
    }

    let fonts = dict(faces.values().map(|(called, face)| (called.as_bytes(), face.reference.clone())).collect());
    let through = dict(vec![(b"Type", name("ExtGState")), (b"BM", name("Multiply"))]);
    let mut kids = Vec::new();
    for sheet in sheets {
        let high = f64::from(sheet.height);
        let mut drawn = String::new();
        let mut pages: Vec<(String, Object)> = Vec::new();
        for item in &sheet.items {
            match item {
                Item::Words { x, y, size, face: set_in, words, color } => {
                    let (called, face) = &faces[set_in.as_str()];
                    let mut line = String::new();
                    face.show(&mut line, &lines[set_in.as_str()][words.as_str()], f64::from(*size), f64::from(*x), high - f64::from(*y));
                    // The font goes by its own name here.
                    drawn += &colour(*color);
                    drawn += &line.replacen("/F ", &format!("/{called} "), 1);
                }
                Item::Box { rect: [l, t, r, b], fill, line } => {
                    let shape = format!("{l} {} {} {} re", high - f64::from(*b), r - l, b - t);
                    if let Some(fill) = fill {
                        let _ = writeln!(drawn, "q /M gs {}{shape} f Q", colour(*fill));
                    }
                    if let Some((ink, thick)) = line {
                        let _ = writeln!(drawn, "q {thick} w {}{shape} S Q", colour(*ink).replace("rg", "RG"));
                    }
                }
                Item::Page { file, page, rect: [l, t, r, b] } => {
                    let (form, w, h) = &placed[&(*file, *page)];
                    let called = format!("P{}", pages.len());
                    let place = cm([f64::from(r - l) / w, 0.0, 0.0, f64::from(b - t) / h, f64::from(*l), high - f64::from(*b)]);
                    let _ = writeln!(drawn, "q {place}/{called} Do Q");
                    pages.push((called, form.clone()));
                }
            }
        }
        let Object::Dict(stream) = dict(vec![(b"Filter", name("FlateDecode"))]) else { unreachable!("made as one") };
        let contents = making.add(write_stream(&stream, &encode(drawn.as_bytes())?));
        let page = dict(vec![
            (b"Type", name("Page")),
            (b"Parent", Object::Reference(2, 0)),
            (b"MediaBox", Object::Array([0.0, 0.0, f64::from(sheet.width), high].map(number).to_vec())),
            (b"Contents", contents),
            (
                b"Resources",
                dict(vec![
                    (b"Font", fonts.clone()),
                    (b"ExtGState", dict(vec![(b"M", through.clone())])),
                    (b"XObject", dict(pages.iter().map(|(called, form)| (called.as_bytes(), form.clone())).collect())),
                ]),
            ),
        ]);
        kids.push(making.add(body(&page)));
    }
    if kids.is_empty() {
        return Err(PdfError::InvalidArgument("there are no pages to make".into()));
    }
    let count = number(kids.len() as f64);
    let mut objects = vec![
        body(&dict(vec![(b"Type", name("Catalog")), (b"Pages", Object::Reference(2, 0))])),
        body(&dict(vec![(b"Type", name("Pages")), (b"Kids", Object::Array(kids)), (b"Count", count)])),
    ];
    making.added.sort_by_key(|(n, _)| *n);
    objects.extend(making.added.into_iter().map(|(_, body)| body));
    Ok(whole_file(&objects))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_copied_once_however_often_it_is_placed() {
        let boxed = Item::Box { rect: [10.0, 10.0, 50.0, 30.0], fill: Some([255, 0, 0]), line: Some(([0, 0, 0], 1.0)) };
        let one = write(&[], &[Sheet { width: 100.0, height: 50.0, items: vec![boxed] }]).expect("a sheet");
        let place = |left: f32| Item::Page { file: 0, page: 0, rect: [left, 0.0, left + 100.0, 50.0] };
        let two = write(&[one], &[Sheet { width: 200.0, height: 50.0, items: vec![place(0.0), place(100.0)] }]).expect("placed");
        let file = File::parse(&two).expect("a file");
        let pages = pages_of(&file).expect("pages");
        assert_eq!(pages.len(), 1);
        let art = as_dict(&file, as_dict(&file, pages[0].dict.get(b"Resources")).unwrap().get(b"XObject")).unwrap();
        assert_eq!(art.0.len(), 2);
        assert_eq!(art.0[0].1, art.0[1].1, "one form, drawn twice");
        assert!(write(&[], &[]).is_err());
        assert!(write(&[], &[Sheet { width: 9.0, height: 9.0, items: vec![place(0.0)] }]).is_err(), "no such file");
    }
}
