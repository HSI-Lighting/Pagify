//! The fields of a PDF form: what they hold, and putting answers in them (ISO 32000-1 12.7).
//!
//! An answer is kept in two places, and both are written here: the field's own value, which
//! other programs read, and the drawing of it on the page, which is what anybody sees.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::base_widths::WIDTHS;
use super::content::encode;
use super::form_data::Answers;
use super::form_script::{out_of_range, plain, Format, Total};
use super::measure::{as_array, as_dict, dict, four, inherited, name, number, pages_of, read_text, text};
use super::page_marks::{body, colour, form, list, shaped, short, Edited, Face, Making};
use super::{write_stream, Dict, File, Object};
use crate::error::{PdfError, Result};
use crate::text::ShapedText;

mod build;
pub(crate) use build::sign_in;
pub use build::{edit, setups, FormEdit, Setup, Spot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldKind {
    Text,
    Check,
    Radio,
    Combo,
    List,
    Button,
    Signature,
}

/// One place on a page that shows a field.
#[derive(Debug, Clone, PartialEq)]
pub struct Widget {
    pub page: usize,
    /// Left, top, right, bottom, from the page's top left corner.
    pub rect: [f32; 4],
    /// What the field holds when this box or circle is ticked.
    pub on: Option<String>,
    /// Where it comes among the page's marks, which is the order Tab goes in.
    pub order: usize,
}

/// What pressing a button does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Press {
    /// Clear these fields, or all but these; with none named, every one.
    Reset { names: Vec<String>, all_but: bool },
    Link(String),
    /// Go to this page, counted from 0.
    Page(usize),
    /// Ask for a picture, and show it on the button.
    Picture,
    /// Something Pagify does not do.
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// With the names of what it is part of, as `person.address.city`.
    pub name: String,
    /// What the form says of it to somebody pointing at it.
    pub hint: String,
    pub kind: FieldKind,
    /// The words; the name of what is ticked; what is chosen. Empty for nothing.
    pub value: Vec<String>,
    pub default: Vec<String>,
    /// What each choice is kept as, and what it is shown as.
    pub choices: Vec<(String, String)>,
    pub longest: Option<usize>,
    pub read_only: bool,
    pub required: bool,
    pub lines: bool,
    pub password: bool,
    /// Other words than the choices may be typed.
    pub editable: bool,
    /// More than one can be chosen.
    pub several: bool,
    /// One of the circles is always filled in.
    pub keeps_one: bool,
    pub format: Format,
    pub press: Option<Press>,
    pub widgets: Vec<Widget>,
    /// The size its words are drawn in; 0 to fit.
    pub size: f32,
    /// Worked out by a program of the form's own, which is not run.
    pub programmed: bool,
    range: String,
}

const OFF: &str = "Off";

impl Field {
    pub fn can_fill(&self) -> bool {
        !self.read_only && !matches!(self.kind, FieldKind::Button | FieldKind::Signature)
    }

    /// What the field holds once `given` is put in it, or why it cannot be.
    pub fn accept(&self, given: &[String]) -> std::result::Result<Vec<String>, String> {
        if !self.can_fill() {
            return Err("this field cannot be filled in.".into());
        }
        let given: Vec<String> = given.iter().filter(|v| !v.is_empty()).cloned().collect();
        let known = |v: &String| {
            let by_value = self.choices.iter().find(|(kept, _)| kept == v);
            by_value.or_else(|| self.choices.iter().find(|(_, shown)| shown == v)).map(|(kept, _)| kept.clone())
        };
        match self.kind {
            FieldKind::Text => {
                let Some(words) = given.into_iter().next() else { return Ok(Vec::new()) };
                let words = words.replace("\r\n", "\n").replace('\r', "\n");
                if !self.lines && words.contains('\n') {
                    return Err("this field takes one line.".into());
                }
                let held = self.format.accept(&words)?;
                if let Some(wrong) = out_of_range(&self.range, &held) {
                    return Err(wrong);
                }
                if let Some(longest) = self.longest.filter(|l| held.chars().count() > *l) {
                    return Err(format!("this field takes {longest} letters at most."));
                }
                Ok(if held.is_empty() { Vec::new() } else { vec![held] })
            }
            FieldKind::Check | FieldKind::Radio => {
                let Some(on) = given.into_iter().next().filter(|v| v != OFF) else { return Ok(Vec::new()) };
                match self.widgets.iter().any(|w| w.on.as_ref() == Some(&on)) {
                    true => Ok(vec![on]),
                    false => Err(format!("this field has no \u{201C}{on}\u{201D}.")),
                }
            }
            _ => given
                .iter()
                .take(if self.several { usize::MAX } else { 1 })
                .map(|v| match known(v) {
                    Some(kept) => Ok(kept),
                    None if self.editable => self.format.accept(v),
                    None => Err(format!("\u{201C}{v}\u{201D} is not one of the choices.")),
                })
                .collect(),
        }
    }

    /// What the page shows for `held`.
    fn shown(&self, held: &str) -> String {
        match self.choices.iter().find(|(kept, _)| kept == held) {
            Some((_, shown)) => shown.clone(),
            None => self.format.shown(held),
        }
    }
}

/// A name's own letters: `#20` is a space.
pub(super) fn spelled(raw: &[u8]) -> String {
    let mut out = Vec::new();
    let mut at = 0;
    while at < raw.len() {
        let code = raw.get(at + 1..at + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match code.filter(|_| raw[at] == b'#') {
            Some(code) => {
                out.push(code);
                at += 3;
            }
            None => {
                out.push(raw[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| e.into_bytes().iter().map(|b| *b as char).collect())
}

/// The part of a page that is seen.
fn sheet_of(file: &File<'_>, page: &Dict) -> [f64; 4] {
    let crop = inherited(file, page, b"CropBox").or_else(|| inherited(file, page, b"MediaBox"));
    four(file, crop.as_ref()).unwrap_or([0.0, 0.0, 612.0, 792.0])
}

/// Where a field is in the file, beside what it is.
struct Found {
    field: Field,
    /// The object its value goes in.
    number: u32,
    widgets: Vec<Drawn>,
    looks: String,
    align: i64,
    comb: bool,
}

struct Drawn {
    at: Spot,
    number: u32,
    dict: Dict,
    on: Option<Vec<u8>>,
}

struct Reader<'f, 'a> {
    file: &'f File<'a>,
    form: Dict,
}

impl<'f, 'a> Reader<'f, 'a> {
    fn new(file: &'f File<'a>) -> Option<Self> {
        let root = as_dict(file, file.trailer().get(b"Root"))?;
        Some(Reader { file, form: as_dict(file, root.get(b"AcroForm"))? })
    }

    fn held(&self, d: &Dict, key: &[u8]) -> Option<Object> {
        self.file.resolve(d.get(key)?).ok().filter(|o| *o != Object::Null)
    }

    fn words(&self, d: &Dict, key: &[u8]) -> Option<String> {
        read_text(&self.held(d, key)?)
    }

    /// Words, or a name, or several of either; a long text may be a stream.
    fn values(&self, object: Option<Object>) -> Vec<String> {
        match object {
            Some(Object::Array(items)) => items.iter().flat_map(|i| self.values(self.file.resolve(i).ok())).collect(),
            Some(Object::Name(raw)) => Some(spelled(&raw)).filter(|n| n != OFF).into_iter().collect(),
            Some(stream @ Object::Stream(..)) => vec![self.script(&stream)],
            Some(other) => read_text(&other).filter(|t| !t.is_empty()).into_iter().collect(),
            None => Vec::new(),
        }
    }

    fn script(&self, object: &Object) -> String {
        match self.file.resolve(object) {
            Ok(Object::Stream(d, raw)) => {
                let bytes = super::content::decode(&d, &self.file.bytes()[raw]).unwrap_or_default();
                read_text(&Object::HexString(bytes.iter().flat_map(|b| format!("{b:02X}").into_bytes()).collect())).unwrap_or_default()
            }
            Ok(other) => read_text(&other).unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    /// The JavaScript run on `event`, of the field or its first place.
    fn on(&self, dicts: &[&Dict], event: &[u8]) -> String {
        let action = dicts.iter().find_map(|d| as_dict(self.file, as_dict(self.file, d.get(b"AA"))?.get(event)));
        action.and_then(|a| a.get(b"JS").map(|js| self.script(js))).unwrap_or_default()
    }

    /// Every field that has a place on a page.
    fn fields(&self) -> Result<Vec<Found>> {
        let mut found: Vec<Found> = Vec::new();
        let mut by_number: BTreeMap<u32, usize> = BTreeMap::new();
        for (page, at) in pages_of(self.file)?.iter().enumerate() {
            let crop = sheet_of(self.file, &at.dict);
            for (order, item) in as_array(self.file, at.dict.get(b"Annots")).unwrap_or_default().iter().enumerate() {
                let Some((own, _)) = item.as_reference() else { continue };
                let Some(d) = as_dict(self.file, Some(item)) else { continue };
                if d.get(b"Subtype").and_then(Object::as_name) != Some(b"Widget") {
                    continue;
                }
                let Some([l, b, r, t]) = four(self.file, d.get(b"Rect")) else { continue };
                // The field is the first above it with a name of its own.
                let (mut number, mut field, mut names) = (own, d.clone(), Vec::new());
                let mut above = Some((own, d.clone()));
                for _ in 0..64 {
                    let Some((n, up)) = above.take() else { break };
                    if let Some(called) = self.words(&up, b"T") {
                        if names.is_empty() {
                            (number, field) = (n, up.clone());
                        }
                        names.insert(0, called);
                    }
                    let parent = up.get(b"Parent").and_then(Object::as_reference);
                    above = parent.and_then(|(n, _)| Some((n, as_dict(self.file, up.get(b"Parent"))?)));
                }
                if names.is_empty() {
                    continue;
                }
                let index = match by_number.get(&number) {
                    Some(index) => *index,
                    None => {
                        let Some(new) = self.field(number, &field, &d, names.join(".")) else { continue };
                        by_number.insert(number, found.len());
                        found.push(new);
                        found.len() - 1
                    }
                };
                let to = &mut found[index];
                let on = matches!(to.field.kind, FieldKind::Check | FieldKind::Radio).then(|| self.on_state(&d));
                // Hidden, or not to be seen: still filled in, but nothing to click.
                let flags = self.held(&d, b"F").and_then(|f| f.as_i64()).unwrap_or(0);
                if flags & (2 | 32) == 0 {
                    to.field.widgets.push(Widget {
                        page,
                        rect: [(l - crop[0]) as f32, (crop[3] - t) as f32, (r - crop[0]) as f32, (crop[3] - b) as f32],
                        on: on.as_ref().map(|on| spelled(on)),
                        order,
                    });
                }
                to.widgets.push(Drawn { at: (page, order), number: own, dict: d, on });
            }
        }
        Ok(found)
    }

    /// What a box is called when it is ticked.
    fn on_state(&self, widget: &Dict) -> Vec<u8> {
        let drawn = as_dict(self.file, widget.get(b"AP"));
        let states = [&b"N"[..], b"D"].iter().find_map(|key| {
            let states = self.held(drawn.as_ref()?, key)?;
            match states {
                Object::Dict(d) => d.0.into_iter().map(|(k, _)| k).find(|k| k != OFF.as_bytes()),
                _ => None,
            }
        });
        states.unwrap_or_else(|| b"Yes".to_vec())
    }

    fn field(&self, own: u32, d: &Dict, widget: &Dict, called: String) -> Option<Found> {
        let from = |key: &[u8]| inherited(self.file, d, key).or_else(|| self.held(widget, key));
        let whole = |key: &[u8]| from(key).and_then(|v| v.as_i64());
        let flags = whole(b"Ff").unwrap_or(0);
        let has = |bit: u32| flags & (1 << (bit - 1)) != 0;
        let kind = match from(b"FT")?.as_name()? {
            b"Tx" => FieldKind::Text,
            b"Ch" if has(18) => FieldKind::Combo,
            b"Ch" => FieldKind::List,
            b"Btn" if has(17) => FieldKind::Button,
            b"Btn" if has(16) => FieldKind::Radio,
            b"Btn" => FieldKind::Check,
            b"Sig" => FieldKind::Signature,
            _ => return None,
        };
        let one = |o: &Object| self.file.resolve(o).ok().as_ref().and_then(read_text).unwrap_or_default();
        let choices = match from(b"Opt") {
            Some(Object::Array(items)) if matches!(kind, FieldKind::Combo | FieldKind::List) => items
                .iter()
                .map(|item| match as_array(self.file, Some(item)).as_deref() {
                    Some([kept, shown, ..]) => (one(kept), one(shown)),
                    Some([both]) => (one(both), one(both)),
                    _ => (one(item), one(item)),
                })
                .collect(),
            _ => Vec::new(),
        };
        let scripts = [d, widget];
        let total = Total::of(&self.on(&scripts, b"C"));
        let press = (kind == FieldKind::Button).then(|| self.press(widget, d)).flatten();
        let looks = from(b"DA").or_else(|| self.held(&self.form, b"DA")).as_ref().and_then(read_text).unwrap_or_default();
        Some(Found {
            number: own,
            widgets: Vec::new(),
            align: whole(b"Q").or_else(|| self.held(&self.form, b"Q")?.as_i64()).unwrap_or(0),
            comb: has(25) && !has(13) && !has(14) && !has(21),
            field: Field {
                hint: from(b"TU").as_ref().and_then(read_text).unwrap_or_default(),
                kind,
                value: match (kind, from(b"V")) {
                    // Who signed there.
                    (FieldKind::Signature, Some(Object::Dict(by))) => vec![self.words(&by, b"Name").filter(|n| !n.is_empty()).unwrap_or_else(|| "somebody".into())],
                    (_, value) => self.values(value),
                },
                default: self.values(from(b"DV")),
                choices,
                longest: whole(b"MaxLen").and_then(|n| usize::try_from(n).ok()).filter(|n| *n > 0),
                read_only: has(1),
                required: has(2),
                lines: kind == FieldKind::Text && has(13),
                password: kind == FieldKind::Text && has(14),
                editable: kind == FieldKind::Combo && has(19),
                several: kind == FieldKind::List && has(22),
                keeps_one: kind == FieldKind::Radio && has(15),
                format: Format::of(&self.on(&scripts, b"F")),
                press,
                widgets: Vec::new(),
                size: Looks::of(&looks).size as f32,
                programmed: total == Some(Total::Program),
                range: self.on(&scripts, b"V"),
                name: called,
            },
            looks,
        })
    }

    fn press(&self, widget: &Dict, field: &Dict) -> Option<Press> {
        let events = as_dict(self.file, widget.get(b"AA").or_else(|| field.get(b"AA")));
        let action = as_dict(self.file, widget.get(b"A").or_else(|| field.get(b"A")))
            .or_else(|| as_dict(self.file, events.as_ref()?.get(b"U").or_else(|| events.as_ref()?.get(b"D"))))?;
        Some(match action.get(b"S").and_then(Object::as_name)? {
            b"ResetForm" => {
                let named = as_array(self.file, action.get(b"Fields")).unwrap_or_default();
                let names = named.iter().filter_map(|n| match n {
                    Object::Reference(..) => self.full_name(as_dict(self.file, Some(n))?),
                    words => read_text(words),
                });
                let flags = self.held(&action, b"Flags").and_then(|f| f.as_i64()).unwrap_or(0);
                Press::Reset { names: names.collect(), all_but: flags & 1 != 0 }
            }
            b"URI" => Press::Link(self.words(&action, b"URI")?),
            b"GoTo" => {
                let to = as_array(self.file, action.get(b"D")).and_then(|d| d.first()?.as_reference());
                let page = to.and_then(|(n, _)| pages_of(self.file).ok()?.iter().position(|p| p.number == n));
                page.map_or(Press::Other, Press::Page)
            }
            b"JavaScript" if self.script(action.get(b"JS")?).contains("buttonImportIcon") => Press::Picture,
            _ => Press::Other,
        })
    }

    fn full_name(&self, field: Dict) -> Option<String> {
        let (mut names, mut node) = (Vec::new(), Some(field));
        for _ in 0..64 {
            let Some(d) = node.take() else { break };
            names.extend(self.words(&d, b"T"));
            node = as_dict(self.file, d.get(b"Parent"));
        }
        names.reverse();
        (!names.is_empty()).then(|| names.join("."))
    }

    /// The fields that are worked out, in the order the form gives.
    fn in_order(&self, found: &[Found]) -> Vec<(usize, Total)> {
        let order = as_array(self.file, self.form.get(b"CO")).unwrap_or_default();
        let place = |f: &Found| {
            let is = |o: &Object| o.as_reference().is_some_and(|(n, _)| n == f.number || f.widgets.iter().any(|w| w.number == n));
            order.iter().position(is).unwrap_or(usize::MAX)
        };
        let mut totals: Vec<_> = found
            .iter()
            .enumerate()
            .filter_map(|(n, f)| {
                let d = as_dict(self.file, Some(&Object::Reference(f.number, 0)))?;
                let widget = f.widgets.first().map(|w| &w.dict).unwrap_or(&d);
                Some((place(f), n, Total::of(&self.on(&[&d, widget], b"C"))?))
            })
            .collect();
        totals.sort_by_key(|t| (t.0, t.1));
        totals.into_iter().map(|(_, n, total)| (n, total)).collect()
    }
}

/// The fields that are worked out, and from what, in the order that is done.
pub fn totals(file: &File<'_>) -> Result<Vec<(String, Total)>> {
    let Some(reader) = Reader::new(file) else { return Ok(Vec::new()) };
    let found = reader.fields()?;
    Ok(reader.in_order(&found).into_iter().map(|(n, total)| (found[n].field.name.clone(), total)).collect())
}

/// Every field of a file as [`crate::document::Document::plain_bytes`] gives it, page by page.
pub fn read(file: &File<'_>) -> Result<Vec<Field>> {
    let Some(reader) = Reader::new(file) else { return Ok(Vec::new()) };
    let mut fields: Vec<Field> = Vec::new();
    for found in reader.fields()? {
        // Two forms put together may each have a field of this name: they are one.
        match fields.iter_mut().find(|f| f.name == found.field.name && f.kind == found.field.kind) {
            Some(same) => same.widgets.extend(found.field.widgets),
            None => fields.push(found.field),
        }
    }
    Ok(fields)
}

/// Whether this is a form only Adobe's own programs can show: its pages are made as it opens.
pub fn is_adobe_only(file: &File<'_>) -> bool {
    Reader::new(file).is_some_and(|r| r.form.get(b"XFA").is_some() && r.fields().is_ok_and(|f| f.is_empty()))
}

/// Put `values` in the fields of those names and draw them, and with `follow` work out what
/// follows from them. Also returns what every field changed held before.
///
/// `faces` are fonts to look in for letters that the form's own font does not have.
pub fn fill(file: &File<'_>, values: &Answers, faces: &[String], follow: bool) -> Result<(Edited, Answers)> {
    let reader = Reader::new(file).ok_or_else(|| PdfError::InvalidArgument("this document has no form to fill in".into()))?;
    let mut found = reader.fields()?;
    if forbids_answers(file) {
        return Err(PdfError::InvalidArgument("this document was signed so that nothing in it may be changed".into()));
    }
    let was: Vec<Vec<String>> = found.iter().map(|f| f.field.value.clone()).collect();
    let mut changed = BTreeSet::new();
    for (called, value) in values {
        let mut any = false;
        for (n, f) in found.iter_mut().enumerate().filter(|(_, f)| f.field.name == *called) {
            f.field.value.clone_from(value);
            changed.insert(n);
            any = true;
        }
        if !any {
            return Err(PdfError::InvalidArgument(format!("this form has no field called \u{201C}{called}\u{201D}")));
        }
    }
    for (n, total) in if follow { reader.in_order(&found) } else { Vec::new() } {
        let Total::Of(sum, names) = total else { continue };
        let mut of = Vec::new();
        for called in &names {
            let inside = format!("{called}.");
            let named = found.iter().filter(|f| f.field.name == *called || f.field.name.starts_with(&inside));
            let mut seen = BTreeSet::new();
            of.extend(named.filter(|f| seen.insert(&f.field.name)).map(|f| {
                f.field.value.first().and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0)
            }));
        }
        let value = vec![plain(sum.of(&of))];
        if found[n].field.value != value {
            found[n].field.value = value;
            changed.insert(n);
        }
    }

    let before = changed.iter().map(|&n| (found[n].field.name.clone(), was[n].clone())).collect();
    let mut making = Making { next: file.next_object_number()?, added: Vec::new() };
    let mut replaced: BTreeMap<u32, Dict> = BTreeMap::new();
    let mut pen = Pen { reader: &reader, faces, plain: None, art: None };
    // Such a form has whoever opens it draw every field, which not everybody does, and which
    // would undo the drawing done here: all is drawn now, and nobody is asked to.
    let ask = reader.held(&reader.form, b"NeedAppearances") == Some(Object::Bool(true));
    for f in found.iter().enumerate().filter(|(n, _)| ask && !changed.contains(n)).map(|(_, f)| f) {
        for w in &f.widgets {
            let mut d = replaced.remove(&w.number).unwrap_or_else(|| w.dict.clone());
            let drawn = as_dict(file, d.get(b"AP")).is_some_and(|ap| ap.get(b"N").is_some());
            match f.field.kind {
                FieldKind::Check | FieldKind::Radio if !drawn => {
                    let on = w.on.clone().unwrap_or_default();
                    d.set(b"AP", pen.tick(&mut making, &w.dict, &on, f.field.kind, &Looks::of(&f.looks).colour)?);
                    let ticked = f.field.value.first().is_some_and(|v| *v == spelled(&on));
                    d.set(b"AS", Object::Name(if ticked { on } else { OFF.into() }));
                }
                FieldKind::Text | FieldKind::Combo | FieldKind::List => {
                    // One with letters nothing here has keeps what it had.
                    if let Ok(drawing) = pen.draw(&mut making, f, &w.dict) {
                        d.set(b"AP", dict(vec![(b"N", drawing)]));
                    }
                }
                FieldKind::Button if !drawn => {
                    if let Ok(drawing) = pen.draw(&mut making, f, &w.dict) {
                        d.set(b"AP", dict(vec![(b"N", drawing)]));
                    }
                }
                _ => {}
            }
            replaced.insert(w.number, d);
        }
    }
    for n in changed {
        let f = &found[n];
        let mut d = as_dict(file, Some(&Object::Reference(f.number, 0))).unwrap_or_default();
        d = replaced.remove(&f.number).unwrap_or(d);
        let ticks = matches!(f.field.kind, FieldKind::Check | FieldKind::Radio);
        let value = match f.field.value.as_slice() {
            [] if ticks => Some(name(OFF)),
            [] => None,
            [on] if ticks => {
                let raw = f.widgets.iter().filter_map(|w| w.on.as_ref()).find(|raw| spelled(raw) == *on);
                Some(Object::Name(raw.cloned().unwrap_or_else(|| OFF.into())))
            }
            [one] => Some(text(one)),
            several => Some(Object::Array(several.iter().map(|v| text(v)).collect())),
        };
        match &value {
            Some(value) => d.set(b"V", value.clone()),
            // Not only taken off: what is above it may have one, which it would then get.
            None if inherited(file, &d, b"V").is_some() && d.get(b"Parent").is_some() => d.set(b"V", text("")),
            None => d.remove(b"V"),
        }
        // The same words with their own colours and so on, which these are not.
        d.remove(b"RV");
        if f.field.kind == FieldKind::List {
            let at = f.field.choices.iter().enumerate().filter(|(_, (kept, _))| f.field.value.contains(kept));
            d.set(b"I", Object::Array(at.map(|(n, _)| number(n as f64)).collect()));
        } else {
            d.remove(b"I");
        }
        replaced.insert(f.number, d);
        for w in &f.widgets {
            let mut d = replaced.remove(&w.number).unwrap_or_else(|| w.dict.clone());
            if ticks {
                let on = w.on.clone().unwrap_or_default();
                let ticked = value.as_ref().and_then(Object::as_name) == Some(&on);
                let drawn = as_dict(file, d.get(b"AP")).is_some_and(|ap| matches!(reader.held(&ap, b"N"), Some(Object::Dict(_))));
                if !drawn {
                    d.set(b"AP", pen.tick(&mut making, &w.dict, &on, f.field.kind, &Looks::of(&f.looks).colour)?);
                }
                d.set(b"AS", Object::Name(if ticked { on } else { OFF.into() }));
            } else {
                let mut ap = as_dict(file, d.get(b"AP")).unwrap_or_default();
                ap.set(b"N", pen.draw(&mut making, f, &w.dict)?);
                d.set(b"AP", Object::Dict(ap));
            }
            replaced.insert(w.number, d);
        }
    }
    // The other description of the form, which Adobe's programs would show in place of this one.
    if ask || reader.form.get(b"XFA").is_some() {
        let mut kept = reader.form.clone();
        kept.remove(b"NeedAppearances");
        keep_form(file, kept, &mut replaced);
    }
    let replaced = replaced.into_iter().map(|(n, d)| (n, body(&Object::Dict(d)))).collect();
    Ok((Edited { replaced, added: making.added, dropped: Vec::new() }, before))
}

/// Say in the file what its form is, without the other description Adobe's programs had of it.
fn keep_form(file: &File<'_>, mut form: Dict, replaced: &mut BTreeMap<u32, Dict>) {
    form.remove(b"XFA");
    let root = file.trailer().get(b"Root").cloned();
    let mut catalogue = as_dict(file, root.as_ref()).unwrap_or_default();
    match (catalogue.get(b"AcroForm").and_then(Object::as_reference), root.as_ref().and_then(Object::as_reference)) {
        (Some((n, _)), _) => drop(replaced.insert(n, form)),
        (None, Some((n, _))) => {
            catalogue.set(b"AcroForm", Object::Dict(form));
            replaced.insert(n, catalogue);
        }
        _ => {}
    }
}

/// Whether who signed the document said that nothing in it may change, answers included.
fn forbids_answers(file: &File<'_>) -> bool {
    let certified = || {
        let root = as_dict(file, file.trailer().get(b"Root"))?;
        let signed = as_dict(file, as_dict(file, root.get(b"Perms"))?.get(b"DocMDP"))?;
        let rules = as_array(file, signed.get(b"Reference"))?;
        let rule = rules.iter().find_map(|r| as_dict(file, as_dict(file, Some(r))?.get(b"TransformParams")))?;
        file.resolve(rule.get(b"P")?).ok()?.as_i64()
    };
    certified() == Some(1)
}

/// The fields of a form set back to what they started as: all, or as a button of it says.
pub fn cleared(fields: &[Field], which: Option<(&[String], bool)>) -> Answers {
    let meant = |f: &Field| match which {
        None | Some(([], _)) => true,
        Some((names, all_but)) => {
            let named = |n: &String| f.name == *n || f.name.strip_prefix(n.as_str()).is_some_and(|rest| rest.starts_with('.'));
            names.iter().any(named) != all_but
        }
    };
    let holds = |f: &&Field| !matches!(f.kind, FieldKind::Button | FieldKind::Signature);
    fields
        .iter()
        .filter(holds)
        .filter(|f| meant(f) && f.value != f.default)
        .map(|f| (f.name.clone(), f.default.clone()))
        .collect()
}

/// Answers from another file, sorted into what this form can take and what not.
#[derive(Debug, Default, PartialEq)]
pub struct Taken {
    /// What to put in: only what is not already there.
    pub values: Answers,
    /// How many of the answers have a field here.
    pub matched: usize,
    /// The names that no field here has.
    pub unknown: Vec<String>,
    /// The fields that cannot hold what came for them, and why.
    pub refused: Vec<(String, String)>,
}

pub fn take(fields: &[Field], given: Answers) -> Taken {
    let mut out = Taken::default();
    for (called, value) in given {
        let Some(field) = fields.iter().find(|f| f.name == called) else {
            out.unknown.push(called);
            continue;
        };
        out.matched += 1;
        if !field.can_fill() {
            continue;
        }
        // A table has several choices in one cell.
        let accepted = field.accept(&value).or_else(|why| match value.as_slice() {
            [one] if field.several => field.accept(&one.split(',').map(|v| v.trim().to_owned()).collect::<Vec<_>>()),
            _ => Err(why),
        });
        match accepted {
            Ok(value) if value == field.value => {}
            Ok(value) => out.values.push((called, value)),
            Err(why) => out.refused.push((called, why)),
        }
    }
    out
}

/// What a field says of how its words look, as `/Helv 12 Tf 0 g`.
struct Looks {
    font: Vec<u8>,
    size: f64,
    colour: String,
}

impl Looks {
    fn of(looks: &str) -> Looks {
        let mut out = Looks { font: Vec::new(), size: 0.0, colour: String::new() };
        let mut held: Vec<&str> = Vec::new();
        for word in looks.split_whitespace() {
            match word {
                "Tf" => {
                    out.size = held.pop().and_then(|s| s.parse().ok()).filter(|s: &f64| s.is_finite()).unwrap_or(0.0).abs();
                    out.font = held.pop().unwrap_or("").trim_start_matches('/').into();
                }
                "g" | "rg" | "k" if held.iter().all(|n| n.parse::<f64>().is_ok()) => out.colour = format!("{} {word}\n", held.join(" ")),
                _ if word.starts_with('/') || word.parse::<f64>().is_ok() => {
                    held.push(word);
                    continue;
                }
                _ => {}
            }
            held.clear();
        }
        if out.colour.is_empty() {
            out.colour = "0 g\n".into();
        }
        out
    }
}

/// A font the words of a field are written in, with how it is found on the page.
enum Ink {
    /// One of the form's, or Helvetica: a byte a letter.
    Bytes { font: Object, widths: Vec<f64> },
    /// Cut from one of the computer's.
    Cut { face: Face, lines: Vec<ShapedText>, up: f64, down: f64 },
}

/// How far letters go above and below their line, of Helvetica.
const UP: f64 = 0.905;
const DOWN: f64 = 0.212;

impl Ink {
    fn up_down(&self) -> (f64, f64) {
        match self {
            Ink::Bytes { .. } => (UP, DOWN),
            Ink::Cut { up, down, .. } => (*up, *down),
        }
    }

    fn font(&self) -> &Object {
        match self {
            Ink::Bytes { font, .. } => font,
            Ink::Cut { face, .. } => &face.reference,
        }
    }
}

fn wide(widths: &[f64], line: &str) -> f64 {
    let bytes = super::embed::win_ansi(line).unwrap_or_default();
    bytes.iter().map(|b| widths.get(usize::from(*b)).copied().unwrap_or(0.0)).sum()
}

struct Pen<'r, 'f, 'a> {
    reader: &'r Reader<'f, 'a>,
    faces: &'r [String],
    /// Helvetica, once it is wanted.
    plain: Option<Object>,
    /// How large the picture of a button is, when it is not in the file yet.
    art: Option<(f64, f64)>,
}

impl Pen<'_, '_, '_> {
    /// The form's font of that name, if it has the letters of `words` and says how wide they are.
    fn own(&self, called: &[u8], words: &str) -> Option<Ink> {
        let file = self.reader.file;
        let resources = as_dict(file, self.reader.form.get(b"DR"))?;
        let entry = as_dict(file, resources.get(b"Font"))?.get(called)?.clone();
        let font = as_dict(file, Some(&entry))?;
        let base = String::from_utf8_lossy(font.get(b"BaseFont")?.as_name()?).into_owned();
        // A font cut down to some letters may not have these.
        if !matches!(font.get(b"Subtype")?.as_name()?, b"Type1" | b"TrueType" | b"MMType1") || base.contains('+') {
            return None;
        }
        if ["Symbol", "Dingbats", "Wingdings", "Webdings"].iter().any(|s| base.contains(s)) {
            return None;
        }
        let all = match self.reader.held(&font, b"Encoding") {
            None => false,
            Some(Object::Name(n)) => n == b"WinAnsiEncoding",
            Some(Object::Dict(d)) => {
                let codes = as_array(file, d.get(b"Differences")).unwrap_or_default();
                let mut code = 0;
                for item in &codes {
                    match item {
                        Object::Name(_) if (32..127).contains(&code) && !matches!(code, 39 | 96) => return None,
                        Object::Name(_) => code += 1,
                        other => code = other.as_i64()?,
                    }
                }
                false
            }
            _ => return None,
        };
        let plain = |c: char| matches!(c, ' '..='~') && !matches!(c, '\'' | '`');
        if super::embed::win_ansi(words).is_none() || !(all || words.chars().all(plain)) {
            return None;
        }
        let widths = match as_array(file, font.get(b"Widths")) {
            Some(given) => {
                let first = self.reader.held(&font, b"FirstChar")?.as_i64()?;
                let mut widths = vec![0.0; 256];
                for (n, w) in given.iter().enumerate() {
                    let w = file.resolve(w).ok()?.as_f64()?;
                    if let Some(to) = usize::try_from(first + n as i64).ok().and_then(|at| widths.get_mut(at)) {
                        *to = w / 1000.0;
                    }
                }
                widths
            }
            None => standard(&base)?,
        };
        Some(Ink::Bytes { font: entry, widths })
    }

    fn ink(&mut self, making: &mut Making, looks: &Looks, lines: &[String]) -> Result<Ink> {
        let words = lines.concat();
        if let Some(ink) = self.own(&looks.font, &words) {
            return Ok(ink);
        }
        if super::embed::win_ansi(&words).is_some() {
            let font = self.plain.get_or_insert_with(|| {
                making.add(body(&dict(vec![
                    (b"Type", name("Font")),
                    (b"Subtype", name("Type1")),
                    (b"BaseFont", name("Helvetica")),
                    (b"Encoding", name("WinAnsiEncoding")),
                ])))
            });
            return Ok(Ink::Bytes { font: font.clone(), widths: standard("Helvetica").unwrap_or_default() });
        }
        let called = self.faces.iter().find(|f| lines.iter().all(|l| crate::text::covers(f, l))).ok_or_else(|| {
            PdfError::InvalidArgument(format!("no font on this computer has all the letters of \u{201C}{words}\u{201D}"))
        })?;
        let lines: Vec<(String, ShapedText)> = lines.iter().map(|l| shaped(called, l)).collect::<Result<_>>()?;
        let metrics = crate::text::line_metrics(called)?;
        let face = Face::new(called, &lines, making)?;
        let lines = lines.into_iter().map(|(_, s)| s).collect();
        Ok(Ink::Cut { face, lines, up: metrics.ascent.into(), down: metrics.descent.into() })
    }

    /// The box itself: its size, the way it is turned, and its paper and edge.
    fn frame(&self, widget: &Dict, cells: Option<usize>, round: bool) -> (f64, f64, [f64; 6], f64, String) {
        let file = self.reader.file;
        let [l, b, r, t] = four(file, widget.get(b"Rect")).unwrap_or_default();
        let looks = as_dict(file, widget.get(b"MK")).unwrap_or_default();
        let turn = self.reader.held(&looks, b"R").and_then(|r| r.as_i64()).unwrap_or(0).rem_euclid(360);
        let (w, h) = (r - l, t - b);
        let (w, h, turned) = match turn {
            90 => (h, w, [0.0, 1.0, -1.0, 0.0, w, 0.0]),
            180 => (w, h, [-1.0, 0.0, 0.0, -1.0, w, h]),
            270 => (h, w, [0.0, -1.0, 1.0, 0.0, 0.0, h]),
            _ => (w, h, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        };
        let paint = |key: &[u8], ops: [&str; 3]| {
            let c: Vec<f64> = as_array(file, looks.get(key))?.iter().filter_map(Object::as_f64).collect();
            let op = match c.len() {
                1 => ops[0],
                3 => ops[1],
                4 => ops[2],
                _ => return None,
            };
            Some(format!("{} {op}\n", c.into_iter().map(short).collect::<Vec<_>>().join(" ")))
        };
        let style = as_dict(file, widget.get(b"BS")).unwrap_or_default();
        let old = as_array(file, widget.get(b"Border")).and_then(|b| b.get(2)?.as_f64());
        let line = self.reader.held(&style, b"W").and_then(|w| w.as_f64()).or(old).unwrap_or(1.0).clamp(0.0, 20.0);
        let kind = style.get(b"S").and_then(Object::as_name).unwrap_or(b"S").to_vec();
        let mut out = String::new();
        if let Some(paper) = paint(b"BG", ["g", "rg", "k"]) {
            let _ = match round {
                true => write!(out, "q {paper}{}f Q\n", circle(w, h, w.min(h) / 2.0)),
                false => write!(out, "q {paper}0 0 {} {} re f Q\n", short(w), short(h)),
            };
        }
        let edge = paint(b"BC", ["G", "RG", "K"]).filter(|_| line > 0.0);
        let drawn = edge.is_some();
        if let Some(edge) = edge {
            let dash = as_array(file, style.get(b"D")).and_then(|d| d.first()?.as_f64()).unwrap_or(3.0);
            let dash = if kind == b"D" { format!("[{}] 0 d ", short(dash.max(0.1))) } else { String::new() };
            let half = line / 2.0;
            let _ = match kind.as_slice() {
                _ if round => write!(out, "q {edge}{} w {dash}{}s Q\n", short(line), circle(w, h, (w.min(h) - line) / 2.0)),
                b"U" => write!(out, "q {edge}{} w 0 {half} m {} {half} l S Q\n", short(line), short(w)),
                _ => write!(out, "q {edge}{} w {dash}{} {} {} {} re S Q\n", short(line), short(half), short(half), short(w - line), short(h - line)),
            };
            let cells = cells.unwrap_or(1).min(1000);
            for n in 1..cells {
                let x = short(w * n as f64 / cells as f64);
                let _ = write!(out, "q {edge}{} w {x} 0 m {x} {} l S Q\n", short(line), short(h));
            }
        }
        let raised = matches!(kind.as_slice(), b"B" | b"I");
        let inside = if drawn { line * if raised { 2.0 } else { 1.0 } } else { line.min(1.0) };
        (w, h, turned, inside, out)
    }

    fn finish(making: &mut Making, w: f64, h: f64, turned: [f64; 6], uses: Option<(&[u8], Object)>, out: &str) -> Result<Object> {
        let resources = uses.map(|(what, one)| (what, dict(vec![(b"F", one)]))).into_iter().collect();
        let mut d = form([0.0, 0.0, w, h], resources);
        d.remove(b"Group");
        d.set(b"Matrix", list(&turned));
        Ok(making.add(write_stream(&d, &encode(out.as_bytes())?)))
    }

    fn draw(&mut self, making: &mut Making, f: &Found, widget: &Dict) -> Result<Object> {
        let (w, h, turned, edge, mut out) = self.frame(widget, f.field.longest.filter(|_| f.comb), false);
        let looks = Looks::of(&f.looks);
        let field = &f.field;
        let is_list = field.kind == FieldKind::List;
        if let Some((art, x, y, wide, tall)) = self.art_of(field.kind, widget) {
            // As large as it goes, in the middle.
            let by = ((w - 2.0 * edge) / wide).min((h - 2.0 * edge) / tall).max(0.0);
            let at = [by, 0.0, 0.0, by, (w - wide * by) / 2.0 - x * by, (h - tall * by) / 2.0 - y * by];
            let _ = write!(out, "q {} cm /F Do Q\n", at.map(short).join(" "));
            return Self::finish(making, w, h, turned, Some((b"XObject", art)), &out);
        }
        let held = match field.kind {
            FieldKind::Button => as_dict(self.reader.file, widget.get(b"MK")).and_then(|mk| self.reader.words(&mk, b"CA")).unwrap_or_default(),
            _ => field.value.first().map(|v| field.shown(v)).unwrap_or_default(),
        };
        let held = if field.password { "*".repeat(held.chars().count()) } else { held.replace('\t', "    ") };
        let mut lines: Vec<String> = if is_list {
            field.choices.iter().map(|(_, shown)| shown.clone()).collect()
        } else if field.lines {
            held.lines().map(str::to_owned).collect()
        } else {
            vec![held]
        };
        if lines.iter().all(String::is_empty) {
            return Self::finish(making, w, h, turned, None, &out);
        }
        let side = edge + 2.0;
        let (room, tall) = ((w - 2.0 * side).max(1.0), (h - 2.0 * edge).max(1.0));
        let mut ink = self.ink(making, &looks, &lines)?;
        let mut size = looks.size;
        if field.lines && !is_list {
            // Broken into lines first, as wide as the box; the longest word last.
            let sizes = if size > 0.0 { vec![size] } else { (8..=24).rev().map(|s| f64::from(s) / 2.0).collect() };
            for s in sizes {
                size = s;
                let broken = self.broken(&ink, &lines, room / s)?;
                let (up, down) = ink.up_down();
                let fits = broken.len() as f64 * (up + down) * s <= tall;
                if fits || s <= 4.0 || looks.size > 0.0 {
                    lines = broken;
                    break;
                }
            }
            // Shaped again, line by line.
            if matches!(ink, Ink::Cut { .. }) {
                ink = self.ink(making, &looks, &lines)?;
            }
        } else if size == 0.0 {
            let (up, down) = ink.up_down();
            size = if is_list { 12.0 } else { tall / (up + down) };
            if !is_list && !(f.comb && field.longest.is_some()) {
                size = size.min(room / self.width(&ink, &lines, 0).max(1e-6)).clamp(4.0, 144.0);
            }
        }
        let (up, down) = ink.up_down();
        let step = (up + down) * size;
        out.push_str("/Tx BMC\nq\n");
        let _ = write!(out, "{} {} {} {} re W n\n", short(edge), short(edge), short((w - 2.0 * edge).max(0.0)), short(tall));
        // The first line shown in a list: where it was, or as far as the first one chosen.
        let chosen: Vec<bool> = field.choices.iter().map(|(kept, _)| is_list && field.value.contains(kept)).collect();
        let fits = ((tall / step) as usize).max(1);
        let first = if is_list { chosen.iter().position(|c| *c).map_or(0, |c| (c + 1).saturating_sub(fits)) } else { 0 };
        for (n, line) in lines.iter().enumerate().skip(first) {
            let row = (n - first) as f64;
            let foot = if is_list || field.lines {
                h - edge - if field.lines { 1.0f64.min(tall - step).max(0.0) } else { 0.0 } - row * step - up * size
            } else {
                (h - step) / 2.0 + down * size
            };
            if foot + up * size < edge {
                break;
            }
            if chosen.get(n) == Some(&true) {
                let _ = write!(out, "0.6 0.757 0.855 rg {} {} {} {} re f\n", short(edge), short(foot - down * size), short(w - 2.0 * edge), short(step));
            }
            if let (true, Some(cells)) = (f.comb, field.longest) {
                let cell = w / cells as f64;
                let empty = match f.align {
                    1 => cells.saturating_sub(line.chars().count()) / 2,
                    2 => cells.saturating_sub(line.chars().count()),
                    _ => 0,
                };
                for (n, c) in line.chars().enumerate() {
                    let one = [c.to_string()];
                    let ink = match &ink {
                        Ink::Bytes { font, widths } => Ink::Bytes { font: font.clone(), widths: widths.clone() },
                        // ponytail: a font of its own for each letter; share one if such combs turn up large.
                        Ink::Cut { .. } => self.ink(making, &looks, &one)?,
                    };
                    let x = cell * ((empty + n) as f64 + 0.5) - self.width(&ink, &one, 0) * size / 2.0;
                    if let Ink::Bytes { .. } = ink {
                        self.show(&ink, &mut out, &one, 0, &looks.colour, size, x, foot);
                    }
                }
                continue;
            }
            let spare = w - self.width(&ink, &lines, n) * size;
            let x = match f.align {
                _ if is_list => side,
                _ if field.kind == FieldKind::Button => spare / 2.0,
                1 => spare / 2.0,
                2 => spare - side,
                _ => side,
            };
            self.show(&ink, &mut out, &lines, n, &looks.colour, size, x, foot);
        }
        out.push_str("Q\nEMC\n");
        Self::finish(making, w, h, turned, Some((b"Font", ink.font().clone())), &out)
    }

    /// The picture of a button that shows one: where it starts, and its size.
    fn art_of(&self, kind: FieldKind, widget: &Dict) -> Option<(Object, f64, f64, f64, f64)> {
        let looks = as_dict(self.reader.file, widget.get(b"MK")).filter(|_| kind == FieldKind::Button)?;
        let shown = self.reader.held(&looks, b"TP").and_then(|t| t.as_i64()).unwrap_or(0) != 0;
        let art = looks.get(b"I").filter(|_| shown)?;
        let [l, b, r, t] = match self.art {
            Some((w, h)) => [0.0, 0.0, w, h],
            None => four(self.reader.file, as_dict(self.reader.file, Some(art))?.get(b"BBox"))?,
        };
        (r > l && t > b).then(|| (art.clone(), l, b, r - l, t - b))
    }

    fn width(&self, ink: &Ink, lines: &[String], n: usize) -> f64 {
        match ink {
            Ink::Bytes { widths, .. } => wide(widths, &lines[n]),
            Ink::Cut { lines, .. } => lines[n].width().into(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show(&self, ink: &Ink, out: &mut String, lines: &[String], n: usize, colour: &str, size: f64, x: f64, y: f64) {
        out.push_str(colour);
        match ink {
            Ink::Bytes { .. } => {
                let hex: String = super::embed::win_ansi(&lines[n]).unwrap_or_default().iter().map(|b| format!("{b:02X}")).collect();
                let _ = write!(out, "BT /F {} Tf {} {} Td <{hex}> Tj ET\n", short(size), short(x), short(y));
            }
            Ink::Cut { face, lines, .. } => face.show(out, &lines[n], size, x, y),
        }
    }

    /// `lines` with each broken where it passes `room`, in sizes of the font.
    fn broken(&self, ink: &Ink, lines: &[String], room: f64) -> Result<Vec<String>> {
        let called = self.faces.iter().find(|f| lines.iter().all(|l| crate::text::covers(f, l)));
        let measure = |s: &str| -> Result<f64> {
            Ok(match (ink, called) {
                (Ink::Bytes { widths, .. }, _) => wide(widths, s),
                (Ink::Cut { .. }, Some(f)) => crate::text::shape(f, s)?.width().into(),
                _ => 0.0,
            })
        };
        let mut out = Vec::new();
        for line in lines {
            let mut now = String::new();
            for word in line.split_inclusive(' ') {
                if !now.is_empty() && measure(&format!("{now}{}", word.trim_end()))? > room {
                    out.push(std::mem::take(&mut now));
                }
                now.push_str(word);
                // One word longer than the box goes on under itself.
                while now.chars().count() > 1 && measure(now.trim_end())? > room {
                    let mut keep = now.chars().count() - 1;
                    while keep > 1 && measure(&now.chars().take(keep).collect::<String>())? > room {
                        keep -= 1;
                    }
                    let rest = now.chars().skip(keep).collect();
                    out.push(now.chars().take(keep).collect());
                    now = rest;
                }
            }
            out.push(now);
        }
        Ok(out)
    }

    /// The two drawings of a box or circle that came with none.
    fn tick(&self, making: &mut Making, widget: &Dict, on: &[u8], kind: FieldKind, colour: &str) -> Result<Object> {
        let looks = as_dict(self.reader.file, widget.get(b"MK")).unwrap_or_default();
        let sign = self.reader.words(&looks, b"CA").and_then(|c| c.chars().next()).filter(char::is_ascii_graphic);
        let sign = sign.unwrap_or(if kind == FieldKind::Radio { 'l' } else { '4' });
        // A circle is in a circle, as every program draws it.
        let round = kind == FieldKind::Radio && sign == 'l';
        let (w, h, turned, edge, out) = self.frame(widget, None, round);
        let font = making.add(body(&dict(vec![(b"Type", name("Font")), (b"Subtype", name("Type1")), (b"BaseFont", name("ZapfDingbats"))])));
        let size = (w.min(h) - 2.0 * edge).max(2.0) * if round { 0.65 } else { 0.8 };
        let ticked = format!("{out}q {colour}BT /F {} Tf {} {} Td <{:02X}> Tj ET Q\n", short(size), short((w - 0.8 * size) / 2.0), short((h - 0.7 * size) / 2.0), sign as u32);
        let ticked = Self::finish(making, w, h, turned, Some((b"Font", font)), &ticked)?;
        let empty = Self::finish(making, w, h, turned, None, &out)?;
        let mut states = Dict::default();
        states.set(on, ticked);
        states.set(OFF.as_bytes(), empty);
        Ok(dict(vec![(b"N", Object::Dict(states))]))
    }
}

/// A circle in the middle of a box.
fn circle(w: f64, h: f64, r: f64) -> String {
    let (x, y, k) = (w / 2.0, h / 2.0, r * 0.5523);
    let curve = |p: [f64; 6]| p.map(short).join(" ") + " c ";
    format!("{} {} m ", short(x + r), short(y))
        + &curve([x + r, y + k, x + k, y + r, x, y + r])
        + &curve([x - k, y + r, x - r, y + k, x - r, y])
        + &curve([x - r, y - k, x - k, y - r, x, y - r])
        + &curve([x + k, y - r, x + r, y - k, x + r, y])
}

/// The widths of a font every reader has, by whatever it is called here.
fn standard(called: &str) -> Option<Vec<f64>> {
    let called = called.to_lowercase();
    let (bold, slanted) = (called.contains("bold"), called.contains("italic") || called.contains("oblique"));
    let family = match () {
        _ if called.contains("courier") => return Some(vec![0.6; 256]),
        _ if called.contains("times") => match (bold, slanted) {
            (false, false) => "Times-Roman",
            (true, false) => "Times-Bold",
            (false, true) => "Times-Italic",
            _ => "Times-BoldItalic",
        },
        _ if called.contains("helvetica") || called.contains("arial") => if bold { "Helvetica-Bold" } else { "Helvetica" },
        _ => return None,
    };
    let (_, widths) = WIDTHS.iter().find(|(n, _)| *n == family)?;
    Some(std::iter::repeat_n(0, 32).chain(widths.iter().copied()).map(|w| f64::from(w) / 1000.0).collect())
}
