//! The file a print job sends on a system whose printers take a PDF (CUPS).
//!
//! Each page wanted goes on its sheet as lines, fills and text, never as a picture of
//! itself, with its marks and form fields put down and its hairlines made wide enough
//! to be seen on paper: what `draw_page_on_printer` does on Windows. The pages are kept
//! in their own file, so layers that are off stay off.

use std::collections::BTreeMap;

use super::content::{encode, parse_only, splice};
use super::flatten::PageAt;
use super::measure::{as_array, as_dict, dict, inherited, name, number, pages_of};
use super::page_marks::{body, cm, drawing, form, list, picture_art, short, streams, then, Making, Matrix, Seen};
use super::{write_stream, Dict, File, Object};
use crate::error::{PdfError, Result};

/// One side of paper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Side {
    /// The page printed on it, from 0.
    pub page: usize,
    /// Where it goes: left, top, right, bottom, in points from the sheet's top left.
    pub rect: [f64; 4],
    /// Turned a quarter clockwise first.
    pub turned: bool,
}

/// The paper all the sides are on, in points, held the way it is read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stock {
    pub width: f64,
    pub height: f64,
    /// What the printer can reach: left, top, right, bottom.
    pub printable: [f64; 4],
    /// Write a wide sheet standing up with its drawing on its side, as paper lies in a
    /// printer's tray.
    pub upright: bool,
    /// The thinnest a line may be on paper.
    pub thinnest: f64,
}

/// `sides` as a file to print. `picture` gives a page as RGBA, for one that cannot go
/// as it is.
pub fn write(
    bytes: &[u8],
    stock: &Stock,
    sides: &[Side],
    picture: &mut dyn FnMut(usize) -> Result<(u32, u32, Vec<u8>)>,
) -> Result<Vec<u8>> {
    if sides.is_empty() {
        return Err(PdfError::InvalidArgument("there are no pages to print".into()));
    }
    // A file this crate cannot follow still prints, as pictures.
    let blank = super::lift::whole_file(&[b"<</Type/Catalog/Pages 2 0 R>>".to_vec(), b"<</Type/Pages/Kids[]/Count 0>>".to_vec()]);
    let bytes = super::flatten::flatten_for_print(bytes).unwrap_or(blank);
    let file = File::parse(&bytes)?;
    let pages = pages_of(&file)?;
    let root = file.trailer().get(b"Root").and_then(Object::as_reference).map(|r| r.0);
    let root = root.ok_or_else(|| PdfError::InvalidArgument("the file has no catalogue".into()))?;
    let mut making = Making { next: file.next_object_number()?, added: Vec::new() };

    // The smallest each page is drawn at, which is where its lines get thin.
    let mut scales: BTreeMap<usize, f64> = BTreeMap::new();
    let mut looks: BTreeMap<usize, Option<Seen>> = BTreeMap::new();
    for side in sides {
        let seen = looks.entry(side.page).or_insert_with(|| {
            pages.get(side.page).filter(|p| !lacks_a_look(&file, &p.dict)).and_then(|p| Seen::of(&file, &p.dict))
        });
        if let Some(seen) = seen {
            let across = if side.turned { seen.height } else { seen.width };
            let scale = (side.rect[2] - side.rect[0]) / across;
            scales.entry(side.page).and_modify(|s| *s = s.min(scale)).or_insert(scale);
        }
    }

    // Each page as a form, with its size as it is seen.
    let mut pens = Pens { file: &file, least: stock.thinnest, forms: BTreeMap::new() };
    let mut placed: BTreeMap<usize, (Object, f64, f64, Option<Object>)> = BTreeMap::new();
    for (&p, seen) in &looks {
        let made = match seen {
            Some(seen) => page_form(&mut pens, &pages[p], seen, scales[&p])?,
            None => None,
        };
        let art = match (made, seen) {
            (Some(stream), Some(seen)) => (making.add(stream), seen.width, seen.height, inherited(&file, &pages[p].dict, b"Group")),
            _ => {
                let (w, h, rgba) = picture(p)?;
                let (form, w, h) = picture_art(w, h, &rgba, &mut making)?;
                (form, w, h, None)
            }
        };
        placed.insert(p, art);
    }

    let tree = Object::Reference(making.next, 0);
    making.next += 1;
    let on_its_side = stock.upright && stock.width > stock.height;
    let (wide, high) = if on_its_side { (stock.height, stock.width) } else { (stock.width, stock.height) };
    let mut kids = Vec::new();
    for side in sides {
        let (form, w, h, group) = &placed[&side.page];
        let [l, t, r, b] = side.rect;
        // The page into a box one by one, and that box to its place.
        let unit = [1.0 / w, 0.0, 0.0, 1.0 / h, 0.0, 0.0];
        let unit = if side.turned { then(unit, [0.0, -1.0, 1.0, 0.0, 0.0, 1.0]) } else { unit };
        let place = then(unit, [r - l, 0.0, 0.0, b - t, l, stock.height - b]);
        let mut drawn = String::from("q\n");
        if on_its_side {
            // The top of what is read goes to the left edge of the standing sheet.
            drawn += &cm([0.0, 1.0, -1.0, 0.0, stock.height, 0.0]);
        }
        let [cl, ct, cr, cb] = stock.printable;
        drawn += &format!("{} {} {} {} re W n\n", short(cl), short(stock.height - cb), short(cr - cl), short(cb - ct));
        drawn += &exact(place);
        drawn += "/P Do\nQ\n";
        let Object::Dict(stream) = dict(vec![(b"Filter", name("FlateDecode"))]) else { unreachable!("made as one") };
        let mut page = vec![
            (&b"Type"[..], name("Page")),
            (b"Parent", tree.clone()),
            (b"MediaBox", list(&[0.0, 0.0, wide, high])),
            (b"Contents", making.add(write_stream(&stream, &encode(drawn.as_bytes())?))),
            (b"Resources", dict(vec![(b"XObject", dict(vec![(b"P", form.clone())]))])),
        ];
        page.extend(group.clone().map(|g| (&b"Group"[..], g)));
        kids.push(making.add(body(&dict(page))));
    }
    let count = number(kids.len() as f64);
    let Object::Reference(tree_number, _) = tree else { unreachable!("made as one") };
    making.added.push((tree_number, body(&dict(vec![(b"Type", name("Pages")), (b"Kids", Object::Array(kids)), (b"Count", count)]))));

    let mut catalogue = vec![(&b"Type"[..], name("Catalog")), (b"Pages", tree)];
    if let Some(mut layers) = as_dict(&file, as_dict(&file, file.trailer().get(b"Root")).unwrap_or_default().get(b"OCProperties")) {
        // As on screen: no layer turned on or off because this is a printer.
        if let Some(mut shown) = as_dict(&file, layers.get(b"D")) {
            shown.remove(b"AS");
            layers.set(b"D", Object::Dict(shown));
        }
        catalogue.push((b"OCProperties", Object::Dict(layers)));
    }
    let mut replaced = vec![(root, body(&dict(catalogue)))];
    for (form, scale) in std::mem::take(&mut pens.forms) {
        replaced.extend(pens.widened_form(form, scale)?.map(|stream| (form, stream)));
    }
    making.added.sort_by_key(|(n, _)| *n);
    let whole = file.rewrite_adding(&replaced, &making.added, &Dict::default())?;
    Ok(super::hidden::drop_unreachable(&whole)?.0)
}

/// `cm` with the digits a small scale needs.
fn exact(m: Matrix) -> String {
    m.map(|v| format!("{v:.8}")).join(" ") + " cm\n"
}

/// Whether the page has a field or a shape with no look of its own, which only PDFium's
/// form filler can make up.
fn lacks_a_look(file: &File<'_>, page: &Dict) -> bool {
    const HIDDEN_OR_NOT_SHOWN: i64 = 2 | 32;
    as_array(file, page.get(b"Annots")).unwrap_or_default().iter().filter_map(|a| as_dict(file, Some(a))).any(|a| {
        let kind = a.get(b"Subtype").and_then(Object::as_name).unwrap_or_default();
        matches!(kind, b"Widget" | b"Square" | b"Circle")
            && a.get(b"AP").is_none()
            && a.get(b"F").and_then(Object::as_i64).unwrap_or(0) & HIDDEN_OR_NOT_SHOWN == 0
    })
}

/// The page's own drawing as a form, or `None` if it cannot be read.
fn page_form(pens: &mut Pens<'_, '_>, page: &PageAt, seen: &Seen, scale: f64) -> Result<Option<Vec<u8>>> {
    let file = pens.file;
    let mut drawn = Vec::new();
    for stream in streams(file, &page.dict)? {
        let Some(part) = drawing(file, &stream)? else { return Ok(None) };
        drawn.extend(part);
        drawn.push(b'\n');
    }
    let resources = as_dict(file, page.resources.as_ref()).unwrap_or_default();
    // Written badly enough that it cannot be followed: it goes as it is.
    if let Ok(wider) = pens.widened(&drawn, &resources, scale, Some(1.0)) {
        drawn = wider;
    }
    let mut d = form(seen.bounds, vec![]);
    // A page is not a group of its own; what it says of itself goes on the sheet.
    d.remove(b"Group");
    d.set(b"Resources", page.resources.clone().unwrap_or_else(|| Object::Dict(Dict::default())));
    d.set(b"Matrix", seen.upright());
    Ok(Some(write_stream(&d, &encode(&drawn)?)))
}

/// Lines made at least `least` points wide on paper.
struct Pens<'f, 'a> {
    file: &'f File<'a>,
    least: f64,
    /// The forms the pages draw, and the smallest each is drawn at.
    forms: BTreeMap<u32, f64>,
}

/// How PDFium scales a printer's pen, and so how Windows prints one.
fn pen_scale(m: &Matrix) -> f64 {
    m[0].abs().max(m[1].abs())
}

impl Pens<'_, '_> {
    /// `stream` with every width that would be too thin at `scale` set to the least
    /// there. `width` is the one it starts with, where that is known.
    fn widened(&mut self, stream: &[u8], resources: &Dict, scale: f64, width: Option<f64>) -> Result<Vec<u8>> {
        let file = self.file;
        let wanted = |o: &[u8]| matches!(o, b"q" | b"Q" | b"cm" | b"w" | b"gs" | b"Do");
        let (ops, _) = parse_only(stream, wanted)?;
        let states = as_dict(file, resources.get(b"ExtGState")).unwrap_or_default();
        let forms = as_dict(file, resources.get(b"XObject")).unwrap_or_default();
        #[derive(Clone, Copy)]
        struct Pen {
            m: Matrix,
            /// What the drawing asked for, and what is set.
            asked: Option<f64>,
            set: Option<f64>,
        }
        let start = [scale, 0.0, 0.0, scale, 0.0, 0.0];
        let mut pen = Pen { m: start, asked: width, set: width };
        let mut kept = Vec::new();
        let mut edits = Vec::new();
        let least = self.least;
        let need = |pen: &Pen| {
            let scale = pen_scale(&pen.m);
            pen.asked.map(|w| if scale > 0.0 { w.max(least / scale) } else { w })
        };
        if let Some(first) = need(&pen).filter(|n| Some(*n) != pen.set) {
            edits.push((0..0, format!("{first:.6} w").into_bytes()));
            pen.set = Some(first);
        }
        for op in &ops {
            let as_name = || op.operands.last().and_then(Object::as_name);
            let at = match op.operator.as_slice() {
                b"q" => {
                    kept.push(pen);
                    continue;
                }
                b"Q" => {
                    pen = kept.pop().unwrap_or(pen);
                    continue;
                }
                b"Do" => {
                    if let Some((form, _)) = as_name().and_then(|n| forms.get(n)).and_then(Object::as_reference) {
                        self.reach(form, &pen.m)?;
                    }
                    continue;
                }
                b"cm" => {
                    let m: Vec<f64> = op.operands.iter().filter_map(Object::as_f64).collect();
                    let Ok(m) = Matrix::try_from(m) else { continue };
                    pen.m = then(m, pen.m);
                    op.span.end..op.span.end
                }
                b"w" => {
                    let Some(w) = op.operands.last().and_then(Object::as_f64) else { continue };
                    (pen.asked, pen.set) = (Some(w), Some(w));
                    op.span.clone()
                }
                _ => {
                    let state = as_name().and_then(|n| as_dict(file, states.get(n)));
                    let Some(w) = state.and_then(|s| file.resolve(s.get(b"LW")?).ok()?.as_f64()) else { continue };
                    (pen.asked, pen.set) = (Some(w), Some(w));
                    op.span.end..op.span.end
                }
            };
            let wanted = need(&pen);
            if wanted != pen.set {
                edits.push((at, format!("{:.6} w", wanted.unwrap_or(0.0)).into_bytes()));
                pen.set = wanted;
            }
        }
        Ok(if edits.is_empty() { stream.to_vec() } else { splice(stream, &edits) })
    }

    /// Note that a form is drawn at `m`, and what it draws in turn.
    fn reach(&mut self, number: u32, m: &Matrix) -> Result<()> {
        let Ok(Object::Stream(d, _)) = self.file.object(number) else { return Ok(()) };
        if d.get(b"Subtype").and_then(Object::as_name) != Some(b"Form") {
            return Ok(());
        }
        let scale = pen_scale(&then(form_matrix(self.file, &d), *m));
        // Drawn this small before, or nothing at all: also what ends a form that draws itself.
        if scale <= 0.0 || self.forms.get(&number).is_some_and(|s| *s <= scale * 1.0001) || self.forms.len() > 100_000 {
            return Ok(());
        }
        // ponytail: a form drawn inside itself at an ever smaller scale stops here.
        if scale < 1e-6 {
            return Ok(());
        }
        self.forms.insert(number, scale);
        if let Some((_, stream, resources)) = self.form(number) {
            // For the forms in it; its own lines are done once its smallest scale is known.
            let _ = self.widened(&stream, &resources, scale, None);
        }
        Ok(())
    }

    /// A form's dictionary, what it draws, and with what.
    fn form(&self, number: u32) -> Option<(Dict, Vec<u8>, Dict)> {
        let Object::Stream(d, raw) = self.file.object(number).ok()? else { return None };
        let stream = super::content::decode(&d, &self.file.bytes()[raw])?;
        let resources = as_dict(self.file, d.get(b"Resources")).unwrap_or_default();
        Some((d, stream, resources))
    }

    /// The form again with its lines widened, or `None` if it stays as it is.
    fn widened_form(&mut self, number: u32, scale: f64) -> Result<Option<Vec<u8>>> {
        let Some((mut d, stream, resources)) = self.form(number) else { return Ok(None) };
        // The width it starts with is the caller's, already wide enough there.
        let Ok(wider) = self.widened(&stream, &resources, scale, None) else { return Ok(None) };
        if wider == stream {
            return Ok(None);
        }
        d.remove(b"DecodeParms");
        d.set(b"Filter", name("FlateDecode"));
        Ok(Some(write_stream(&d, &encode(&wider)?)))
    }
}

fn form_matrix(file: &File<'_>, d: &Dict) -> Matrix {
    let m: Vec<f64> = as_array(file, d.get(b"Matrix")).unwrap_or_default().iter().filter_map(Object::as_f64).collect();
    Matrix::try_from(m).unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::lift::whole_file;

    fn a_file(page: &str, content: &str, more: &[&str]) -> Vec<u8> {
        let mut objects = vec![
            "<</Type/Catalog/Pages 2 0 R/OpenAction 9 0 R/OCProperties<</OCGs[7 0 R]/D<</OFF[7 0 R]/AS[]>>>>>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
            format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R{page}>>"),
            format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
        ];
        objects.extend(more.iter().map(|o| (*o).to_owned()));
        whole_file(&objects.into_iter().map(String::into_bytes).collect::<Vec<_>>())
    }

    const A4: Stock =
        Stock { width: 600.0, height: 800.0, printable: [10.0, 10.0, 590.0, 790.0], upright: true, thinnest: 0.25 };

    fn no_picture(_: usize) -> Result<(u32, u32, Vec<u8>)> {
        panic!("the page can go as it is")
    }

    fn form_of(file: &File<'_>, page: usize) -> (Dict, String) {
        let page = &pages_of(file).unwrap()[page];
        let art = as_dict(file, as_dict(file, page.dict.get(b"Resources")).unwrap().get(b"XObject")).unwrap();
        let Object::Stream(d, raw) = file.resolve(art.get(b"P").unwrap()).unwrap() else { panic!("a form") };
        let drawn = crate::pdf::content::decode(&d, &file.bytes()[raw]).unwrap();
        (d, String::from_utf8(drawn).unwrap())
    }

    /// The widths set in `drawn`, in order.
    fn widths(drawn: &str) -> Vec<f64> {
        let (ops, _) = parse_only(drawn.as_bytes(), |o| o == b"w").unwrap();
        ops.iter().map(|o| o.operands[0].as_f64().unwrap()).collect()
    }

    #[test]
    fn thin_lines_are_widened_for_the_paper_and_wide_ones_are_left() {
        // Half size on paper, so a quarter point there is half a point here.
        let content = "0 w 0 0 m 9 9 l S 3 w 0 0 m 9 9 l S q .1 0 0 .1 0 0 cm 0 0 m 9 9 l S Q /F Do";
        let inner = "0 w 0 0 m 5 5 l S";
        let form = format!("<</Type/XObject/Subtype/Form/BBox[0 0 9 9]/Matrix[.5 0 0 .5 0 0]/Length {}>>stream\n{inner}\nendstream", inner.len());
        let bytes = a_file("/Resources<</XObject<</F 5 0 R>>>>", content, &[&form]);
        let side = Side { page: 0, rect: [100.0, 100.0, 200.0, 150.0], turned: false };
        let out = write(&bytes, &A4, &[side, side], &mut no_picture).expect("a job");
        let file = File::parse(&out).unwrap();
        assert_eq!(pages_of(&file).unwrap().len(), 2);
        let (d, drawn) = form_of(&file, 0);
        assert_eq!(widths(&drawn), [0.5, 3.0, 5.0], "{drawn}");
        let inside = as_dict(&file, as_dict(&file, d.get(b"Resources")).unwrap().get(b"XObject")).unwrap();
        let Object::Stream(d, raw) = file.resolve(inside.get(b"F").unwrap()).unwrap() else { panic!("a form") };
        let drawn = crate::pdf::content::decode(&d, &file.bytes()[raw]).unwrap();
        assert_eq!(widths(std::str::from_utf8(&drawn).unwrap()), [1.0]);
    }

    #[test]
    fn layers_stay_off_and_nothing_else_of_the_file_goes_along() {
        let layer = "<</Type/OCG/Name(Off)>>";
        let bytes = a_file("/Resources<</Properties<</L 7 0 R>>>>", "/OC /L BDC 0 0 9 9 re f EMC", &["null", "null", layer, "null", "<</S/JavaScript/JS(app.alert)>>"]);
        let side = Side { page: 0, rect: [0.0, 0.0, 200.0, 100.0], turned: false };
        let out = write(&bytes, &A4, &[side], &mut no_picture).expect("a job");
        let file = File::parse(&out).unwrap();
        let root = as_dict(&file, file.trailer().get(b"Root")).unwrap();
        let layers = as_dict(&file, root.get(b"OCProperties")).unwrap();
        let shown = as_dict(&file, layers.get(b"D")).unwrap();
        assert!(shown.get(b"OFF").is_some() && shown.get(b"AS").is_none());
        assert!(!out.windows(9).any(|w| w == b"app.alert"), "the script went to the printer");
    }

    #[test]
    fn a_field_with_no_look_goes_as_a_picture() {
        let bytes = a_file("/Annots[5 0 R]", "0 0 9 9 re f", &["<</Type/Annot/Subtype/Widget/FT/Tx/T(a)/V(typed)/F 4/Rect[1 1 50 20]>>"]);
        let side = Side { page: 0, rect: [0.0, 0.0, 200.0, 100.0], turned: false };
        let mut asked = Vec::new();
        write(&bytes, &A4, &[side], &mut |p| {
            asked.push(p);
            Ok((1, 1, vec![255; 4]))
        })
        .expect("a job");
        assert_eq!(asked, [0]);
    }
}
