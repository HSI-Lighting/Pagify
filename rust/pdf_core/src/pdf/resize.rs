//! A page put on another size of sheet, with everything that has a place on it.
//!
//! What is *seen* is scaled by one factor and centred: the page as its crop box
//! shows it. Written into the file rather than through PDFium's own transform,
//! which knows nothing of the crop box and leaves the marks, the measuring scale
//! and this program's own notes about them where they were.
// ponytail: a link or bookmark that names a height on the page keeps the old
// number, and a form field its type size. Carry them too if anybody notices.

use super::comment::{Kept, COMMENT_KEY};
use super::flatten::PageAt;
use super::measure::{
    as_array, as_dict, four, inherited, number, pages_of, read_text, scaled_measure, text,
    Dimension, MEASURE_KEY,
};
use super::{write_object, write_stream, Dict, File, Object};
use crate::document::{Annotation, Point, Rect};
use crate::error::{PdfError, Result};
use std::collections::BTreeSet;

/// The picture's unturned footprint, `left bottom right top` — see `FRAME_KEY`.
const FRAME: &[u8] = b"PagifyFrame";

/// `x * s + tx`, `y * s + ty`.
#[derive(Clone, Copy)]
struct Fit {
    s: f64,
    tx: f64,
    ty: f64,
}

impl Fit {
    fn at(&self, x: f64, y: f64) -> (f64, f64) {
        (x * self.s + self.tx, y * self.s + self.ty)
    }

    /// A flat list of coordinates, x first.
    fn pairs(&self, file: &File<'_>, list: &Object) -> Option<Object> {
        let values: Vec<f64> =
            as_array(file, Some(list))?.iter().map(|n| file.resolve(n).ok()?.as_f64()).collect::<Option<_>>()?;
        let place = |(i, v): (usize, &f64)| number(v * self.s + if i % 2 == 0 { self.tx } else { self.ty });
        Some(Object::Array(values.iter().enumerate().map(place).collect()))
    }

    fn point(&self, p: &mut [f32; 2]) {
        let (x, y) = self.at(p[0].into(), p[1].into());
        *p = [x as f32, y as f32];
    }

    fn quad(&self, r: &mut [f32; 4]) {
        let (a, b) = (self.at(r[0].into(), r[1].into()), self.at(r[2].into(), r[3].into()));
        *r = [a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32];
    }
}

fn bytes_of(object: &Object) -> Vec<u8> {
    let mut out = Vec::new();
    write_object(&mut out, object);
    out
}

/// Every number in a list times `s`: widths, insets.
fn times(file: &File<'_>, list: &Object, s: f64) -> Option<Object> {
    let scaled = |n: &Object| Some(number(file.resolve(n).ok()?.as_f64()? * s));
    Some(Object::Array(as_array(file, Some(list))?.iter().map(scaled).collect::<Option<_>>()?))
}

/// The objects to replace and to add, for `wanted` pages on a sheet that is
/// `width` by `height` **as it is seen**, so a page on its side gets it turned.
#[allow(clippy::type_complexity)]
pub(crate) fn resize(
    file: &File<'_>,
    wanted: &[usize],
    width: f64,
    height: f64,
) -> Result<(Vec<(u32, Vec<u8>)>, Vec<(u32, Vec<u8>)>)> {
    let pages = pages_of(file)?;
    let mut out = Out { next: file.next_object_number()?, replaced: Vec::new(), added: Vec::new(), done: BTreeSet::new() };
    for &index in wanted {
        let page = pages.get(index).ok_or(PdfError::PageOutOfRange { index, count: pages.len() })?;
        out.page(file, page, width, height)?;
    }
    Ok((out.replaced, out.added))
}

struct Out {
    next: u32,
    replaced: Vec<(u32, Vec<u8>)>,
    added: Vec<(u32, Vec<u8>)>,
    /// Marks already carried: one object can be listed twice.
    done: BTreeSet<u32>,
}

impl Out {
    fn add(&mut self, body: Vec<u8>) -> Object {
        self.added.push((self.next, body));
        self.next += 1;
        Object::Reference(self.next - 1, 0)
    }

    fn page(&mut self, file: &File<'_>, page: &PageAt, width: f64, height: f64) -> Result<()> {
        let sheet = inherited(file, &page.dict, b"MediaBox")
            .and_then(|b| four(file, Some(&b)))
            .ok_or_else(|| PdfError::InvalidArgument("that page does not say how big it is".into()))?;
        let seen = inherited(file, &page.dict, b"CropBox")
            .and_then(|b| four(file, Some(&b)))
            .map(|c| [c[0].max(sheet[0]), c[1].max(sheet[1]), c[2].min(sheet[2]), c[3].min(sheet[3])])
            .filter(|c| c[2] - c[0] >= 1.0 && c[3] - c[1] >= 1.0)
            .unwrap_or(sheet);
        let turned = inherited(file, &page.dict, b"Rotate").and_then(|r| r.as_f64()).unwrap_or(0.0);
        let (w, h) = if (turned / 90.0).round() as i64 % 2 != 0 { (height, width) } else { (width, height) };
        let (was_w, was_h) = (seen[2] - seen[0], seen[3] - seen[1]);
        let s = (w / was_w).min(h / was_h);
        let fit = Fit { s, tx: (w - was_w * s) / 2.0 - seen[0] * s, ty: (h - was_h * s) / 2.0 - seen[1] * s };

        let mut dict = page.dict.clone();
        let own = match dict.get(b"Contents") {
            None => Vec::new(),
            Some(contents) => match file.resolve(contents)? {
                Object::Array(items) => items,
                Object::Null => Vec::new(),
                _ => vec![contents.clone()],
            },
        };
        if !own.is_empty() {
            // Clipped to what was seen: what a crop had hidden stays hidden, though
            // the sheet may now have room beside the page for it.
            let open = format!(
                "q {} 0 0 {} {} {} cm {} {} {} {} re W n\n",
                fit.s, fit.s, fit.tx, fit.ty, seen[0], seen[1], was_w, was_h
            );
            let mut contents = vec![self.add(write_stream(&Dict::default(), open.as_bytes()))];
            contents.extend(own);
            contents.push(self.add(write_stream(&Dict::default(), b"\nQ")));
            dict.set(b"Contents", Object::Array(contents));
        }
        if let Some(resources) = self.patterns(file, page, fit)? {
            dict.set(b"Resources", resources);
        }

        let sheet = Object::Array([0.0, 0.0, w, h].map(number).to_vec());
        dict.set(b"MediaBox", sheet.clone());
        dict.set(b"CropBox", sheet);
        for other in [&b"BleedBox"[..], b"TrimBox", b"ArtBox"] {
            dict.remove(other);
        }

        if let Some(views) = as_array(file, dict.get(b"VP")) {
            let views = views
                .iter()
                .map(|v| {
                    let Some(mut view) = as_dict(file, Some(v)) else { return v.clone() };
                    if let Some(bbox) = view.get(b"BBox").and_then(|b| fit.pairs(file, b)) {
                        view.set(b"BBox", bbox);
                    }
                    if let Some(m) = scaled_measure(file, view.get(b"Measure"), s) {
                        view.set(b"Measure", m);
                    }
                    Object::Dict(view)
                })
                .collect();
            dict.set(b"VP", Object::Array(views));
        }

        if let Some(annots) = dict.get(b"Annots").cloned() {
            if let Some(mut items) = as_array(file, Some(&annots)) {
                for item in &mut items {
                    let Some(mut mark) = as_dict(file, Some(item)) else { continue };
                    match item.as_reference() {
                        Some((n, _)) => {
                            if self.done.insert(n) {
                                carry(file, &mut mark, fit);
                                self.replaced.push((n, bytes_of(&Object::Dict(mark))));
                            }
                        }
                        None => {
                            carry(file, &mut mark, fit);
                            *item = Object::Dict(mark);
                        }
                    }
                }
                dict.set(b"Annots", Object::Array(items));
            }
        }
        self.replaced.push((page.number, bytes_of(&Object::Dict(dict))));
        Ok(())
    }

    /// The page's resources with its patterns carried too, or `None` when it has
    /// none. A pattern is placed on the *page*, whatever `cm` says, so left alone a
    /// gradient would stay behind its shape. Copies, because pages share them.
    fn patterns(&mut self, file: &File<'_>, page: &PageAt, fit: Fit) -> Result<Option<Object>> {
        let Some(mut resources) = as_dict(file, page.resources.as_ref()) else { return Ok(None) };
        let Some(patterns) = as_dict(file, resources.get(b"Pattern")) else { return Ok(None) };
        let mut carried = Dict::default();
        for (name, pattern) in &patterns.0 {
            let object = file.resolve(pattern)?;
            let Some(mut d) = object.as_dict().cloned() else { continue };
            let m: Vec<f64> = as_array(file, d.get(b"Matrix"))
                .and_then(|m| m.iter().map(|n| file.resolve(n).ok()?.as_f64()).collect())
                .filter(|m: &Vec<f64>| m.len() == 6)
                .unwrap_or_else(|| vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
            let (e, f) = fit.at(m[4], m[5]);
            let m = [m[0] * fit.s, m[1] * fit.s, m[2] * fit.s, m[3] * fit.s, e, f];
            d.set(b"Matrix", Object::Array(m.map(number).to_vec()));
            let body = match &object {
                Object::Stream(_, range) => write_stream(&d, &file.bytes()[range.clone()]),
                _ => bytes_of(&Object::Dict(d)),
            };
            carried.set(name, self.add(body));
        }
        resources.set(b"Pattern", Object::Dict(carried));
        Ok(Some(Object::Dict(resources)))
    }
}

/// One annotation, with everything on it that says where it is. Its drawing is
/// stretched from its own box onto `/Rect` by every reader, so it follows.
fn carry(file: &File<'_>, mark: &mut Dict, fit: Fit) {
    for key in [&b"Rect"[..], b"QuadPoints", b"Vertices", b"L", b"CL"] {
        if let Some(moved) = mark.get(key).and_then(|list| fit.pairs(file, list)) {
            mark.set(key, moved);
        }
    }
    if let Some(strokes) = as_array(file, mark.get(b"InkList")) {
        let strokes = strokes.iter().map(|stroke| fit.pairs(file, stroke).unwrap_or_else(|| stroke.clone())).collect();
        mark.set(b"InkList", Object::Array(strokes));
    }
    if let Some(insets) = mark.get(b"RD").and_then(|rd| times(file, rd, fit.s)) {
        mark.set(b"RD", insets);
    }
    if let Some(mut border) = as_dict(file, mark.get(b"BS")) {
        if let Some(width) = border.get(b"W").and_then(|w| file.resolve(w).ok()?.as_f64()) {
            border.set(b"W", number(width * fit.s));
            mark.set(b"BS", Object::Dict(border));
        }
    }
    if let Some(measure) = scaled_measure(file, mark.get(b"Measure"), fit.s) {
        mark.set(b"Measure", measure);
    }

    let held = |key: &[u8]| mark.get(key).and_then(|v| read_text(&file.resolve(v).ok()?));
    let (frame, measured, comment) = (held(FRAME), held(MEASURE_KEY.as_bytes()), held(COMMENT_KEY.as_bytes()));
    if let Some(frame) = frame {
        let sides: Vec<f32> = frame.split_whitespace().filter_map(|n| n.parse().ok()).collect();
        if let Ok(mut sides) = <[f32; 4]>::try_from(sides) {
            fit.quad(&mut sides);
            mark.set(FRAME, text(&sides.map(|n| n.to_string()).join(" ")));
        }
    }
    if let Some(mut d) = measured.and_then(|kept| serde_json::from_str::<Dimension>(&kept).ok()) {
        d.points.iter_mut().for_each(|p| fit.point(p));
        d.units_per_point /= fit.s;
        d.width *= fit.s as f32;
        if let Ok(kept) = serde_json::to_string(&d) {
            mark.set(MEASURE_KEY.as_bytes(), text(&kept));
        }
    }
    if let Some(mut kept) = comment.and_then(|kept| serde_json::from_str::<Kept>(&kept).ok()) {
        fit.quad(&mut kept.rect);
        fit.quad(&mut kept.inner);
        kept.leader.iter_mut().for_each(|p| fit.point(p));
        grow(&mut kept.mark, fit.s as f32);
        if let Ok(kept) = serde_json::to_string(&kept) {
            mark.set(COMMENT_KEY.as_bytes(), text(&kept));
        }
    }
}

/// A comment `s` times the size. Where it is comes from [`Kept::inner`].
fn grow(mark: &mut Annotation, s: f32) {
    let Annotation::Comment { what, rect, points, words, rules, look, .. } = mark else { return };
    let point = |p: &mut Point| *p = Point { x: p.x * s, y: p.y * s };
    *rect = Rect { left: rect.left * s, top: rect.top * s, right: rect.right * s, bottom: rect.bottom * s };
    points.iter_mut().for_each(point);
    for part in words {
        part.size *= s;
        part.glyphs.iter_mut().for_each(|g| (g.x, g.y) = (g.x * s, g.y * s));
    }
    for rule in rules {
        point(&mut rule.from);
        point(&mut rule.to);
        rule.width *= s;
    }
    // A shape's is how wide its line is.
    if what.is_shape() {
        *look = look.parse().map_or_else(|_| look.clone(), |w: f32| (w * s).to_string());
        return;
    }
    // The sizes it was typed at, which it no longer has: read off the letters instead.
    look.clear();
}
