//! The scale a page is drawn at, kept where every PDF program looks for it: the
//! page's `/VP` viewports, each with a rectilinear `/Measure` (ISO 32000-1 12.9).
//!
//! **Exact, which the number alone cannot be.** PDFium holds every number as a
//! 32-bit float and writes it back that way, so a factor set as `5 / 141.732…`
//! came back seven digits long after one save. The full value is therefore also
//! written as text, which PDFium copies through untouched, and is believed only
//! while it still agrees with the number — another program that changes the scale
//! changes `/C` and knows nothing of ours.

use super::comment::{self, COMMENT_KEY, FILE_NAME_KEY};
use super::flatten::collect_pages;
use super::review::REPLY_KEY;
use super::object::Lexer;
use super::{write_object, Dict, File, Object};
use crate::document::MeasureKind;
use crate::error::{PdfError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The exact factor, as text, beside the `/X` format it belongs to.
const EXACT: &[u8] = b"PagifyFactor";

/// Real units per point, over one part of a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewport {
    /// `[left, bottom, right, top]` in the page's own space.
    pub bbox: [f64; 4],
    pub units_per_point: f64,
    pub unit: String,
}

/// A page's `/VP` as it was: `None` when it had none. What an undo puts back.
pub type StoredViewports = Option<Vec<u8>>;

pub(super) fn number(value: f64) -> Object {
    // Rust prints an `f64` in full and never with an exponent, as PDF needs.
    Object::Number(format!("{value}").into_bytes())
}

pub(super) fn name(text: &str) -> Object {
    Object::Name(text.as_bytes().to_vec())
}

pub(super) fn text(value: &str) -> Object {
    let mut hex = String::new();
    if value.is_ascii() {
        value.bytes().for_each(|b| hex.push_str(&format!("{b:02X}")));
    } else {
        hex.push_str("FEFF");
        value.encode_utf16().for_each(|u| hex.push_str(&format!("{u:04X}")));
    }
    Object::HexString(hex.into_bytes())
}

pub(super) fn read_text(object: &Object) -> Option<String> {
    let bytes = match object {
        Object::LiteralString(raw) => super::encrypt::unescape(raw),
        Object::HexString(raw) => {
            let mut digits: Vec<u8> =
                raw.iter().filter_map(|b| (*b as char).to_digit(16)).map(|d| d as u8).collect();
            if digits.len() % 2 == 1 {
                digits.push(0);
            }
            digits.chunks_exact(2).map(|p| p[0] << 4 | p[1]).collect()
        }
        _ => return None,
    };
    Some(match bytes.strip_prefix(&[0xFE, 0xFF]) {
        Some(wide) => {
            let units: Vec<u16> = wide.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])).collect();
            String::from_utf16_lossy(&units)
        }
        None => bytes.iter().map(|b| *b as char).collect(),
    })
}

/// A colour channel as PDF writes one.
pub(super) fn share(byte: u8) -> Object {
    Object::Number(format!("{}", (f64::from(byte) / 255.0 * 1e4).round() / 1e4).into_bytes())
}

pub(super) fn dict(entries: Vec<(&[u8], Object)>) -> Object {
    Object::Dict(Dict(entries.into_iter().map(|(k, v)| (k.to_vec(), v)).collect()))
}

/// The rectilinear `/Measure` for a scale. Also what a measurement carries.
pub(crate) fn measure_dictionary(units_per_point: f64, unit: &str) -> Object {
    let format = |unit: &str, factor: f64, exact: bool| {
        let mut entries = vec![
            (&b"Type"[..], name("NumberFormat")),
            (b"U", text(unit)),
            (b"C", number(factor)),
            (b"D", number(1000.0)),
        ];
        if exact {
            entries.push((EXACT, text(&format!("{factor}"))));
        }
        Object::Array(vec![dict(entries)])
    };
    dict(vec![
        (b"Type", name("Measure")),
        (b"Subtype", name("RL")),
        (b"R", text(&format!("1 in = {} {unit}", trimmed(units_per_point * 72.0)))),
        (b"X", format(unit, units_per_point, true)),
        (b"D", format(unit, 1.0, false)),
        (b"A", format(&format!("sq {unit}"), 1.0, false)),
    ])
}

/// Six significant digits: for the sentence a person reads, never for a sum.
fn trimmed(value: f64) -> String {
    let digits = (5 - value.abs().max(1e-12).log10().floor() as i32).clamp(0, 17) as usize;
    let text = format!("{value:.digits$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').into() } else { text }
}

pub(super) fn as_dict(file: &File<'_>, object: Option<&Object>) -> Option<Dict> {
    file.resolve(object?).ok()?.as_dict().cloned()
}

pub(super) fn as_array(file: &File<'_>, object: Option<&Object>) -> Option<Vec<Object>> {
    match file.resolve(object?).ok()? {
        Object::Array(items) => Some(items),
        _ => None,
    }
}

pub(super) fn four(file: &File<'_>, object: Option<&Object>) -> Option<[f64; 4]> {
    let v: Option<Vec<f64>> =
        as_array(file, object)?.iter().map(|n| file.resolve(n).ok()?.as_f64().filter(|n| n.is_finite())).collect();
    let v: [f64; 4] = v?.try_into().ok()?;
    Some([v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
}

/// The first — largest — format of a `/X`, `/Y` or `/D` list: its factor and unit.
fn first_format(file: &File<'_>, measure: &Dict, key: &[u8]) -> Option<(f64, String)> {
    let first = as_dict(file, as_array(file, measure.get(key))?.first())?;
    let number = file.resolve(first.get(b"C")?).ok()?.as_f64()?;
    let exact = first
        .get(EXACT)
        .and_then(read_text)
        .and_then(|t| t.parse::<f64>().ok())
        .filter(|exact| (exact - number).abs() <= number.abs() * 1e-5);
    let unit = read_text(&file.resolve(first.get(b"U")?).ok()?)?;
    Some((exact.unwrap_or(number), unit))
}

fn viewport(file: &File<'_>, object: &Object) -> Option<Viewport> {
    let viewport = as_dict(file, Some(object))?;
    let bbox = four(file, viewport.get(b"BBox"))?;
    let measure = as_dict(file, viewport.get(b"Measure"))?;
    if !is_rectilinear(&measure) {
        return None;
    }
    let (across, _) = first_format(file, &measure, b"X")?;
    // A page stretched differently each way has no one scale to measure with.
    if let Some((up, _)) = first_format(file, &measure, b"Y") {
        if (up - across).abs() > across.abs() * 1e-5 {
            return None;
        }
    }
    let (distance, unit) = first_format(file, &measure, b"D")?;
    let units_per_point = across * distance;
    (units_per_point.is_finite() && units_per_point > 0.0 && !unit.trim().is_empty())
        .then_some(Viewport { bbox, units_per_point, unit })
}

/// `/RL`, which is also what a `/Measure` without a subtype is.
pub(super) fn is_rectilinear(measure: &Dict) -> bool {
    measure.get(b"Subtype").or(measure.get(b"SubType")).is_none_or(|s| s.as_name() == Some(b"RL"))
}

pub(super) fn pages_of(file: &File<'_>) -> Result<Vec<super::flatten::PageAt>> {
    let root = as_dict(file, file.trailer().get(b"Root"))
        .ok_or_else(|| PdfError::InvalidArgument("the file has no catalogue".into()))?;
    let mut pages = Vec::new();
    if let Some(tree) = root.get(b"Pages") {
        collect_pages(file, tree, None, 0, &mut BTreeSet::new(), &mut pages)?;
    }
    Ok(pages)
}

/// Every page's scales, in drawing order: where two overlap, the later one wins.
pub fn read_viewports(file: &File<'_>) -> Result<Vec<Vec<Viewport>>> {
    Ok(pages_of(file)?
        .iter()
        .map(|page| {
            as_array(file, page.dict.get(b"VP"))
                .unwrap_or_default()
                .iter()
                .filter_map(|v| viewport(file, v))
                .collect()
        })
        .collect())
}

/// What a page says under `key`, or the page tree above it does.
pub(super) fn inherited(file: &File<'_>, page: &Dict, key: &[u8]) -> Option<Object> {
    let mut node = page.clone();
    for _ in 0..64 {
        if let Some(found) = node.get(key).and_then(|v| file.resolve(v).ok()).filter(|v| *v != Object::Null) {
            return Some(found);
        }
        node = as_dict(file, node.get(b"Parent"))?;
    }
    None
}

fn media_box(file: &File<'_>, page: &Dict) -> Option<[f64; 4]> {
    four(file, Some(&inherited(file, page, b"MediaBox")?))
}

/// A drawing scale for a page made `s` times the size, so that everything still
/// measures what it did. `None` for a map's, or for no scale at all.
pub(super) fn scaled_measure(file: &File<'_>, measure: Option<&Object>, s: f64) -> Option<Object> {
    let mut measure = as_dict(file, measure).filter(is_rectilinear)?;
    let mut across = None;
    for key in [&b"X"[..], b"Y"] {
        let Some((factor, unit)) = first_format(file, &measure, key) else { continue };
        let factor = factor / s;
        let mut formats = as_array(file, measure.get(key))?;
        let mut first = as_dict(file, formats.first())?;
        first.set(b"C", number(factor));
        first.set(EXACT, text(&format!("{factor}")));
        formats[0] = Object::Dict(first);
        measure.set(key, Object::Array(formats));
        across = across.or(Some((factor, unit)));
    }
    let (factor, unit) = across?;
    measure.set(b"R", text(&format!("1 in = {} {unit}", trimmed(factor * 72.0))));
    Some(Object::Dict(measure))
}

/// `object` with nothing left to look up, so it can outlive this file.
fn direct(file: &File<'_>, object: &Object, depth: usize) -> Result<Object> {
    if depth > 16 {
        return Err(PdfError::InvalidArgument("the page's measuring scale nests too deeply".into()));
    }
    Ok(match file.resolve(object)? {
        Object::Array(items) => {
            Object::Array(items.iter().map(|i| direct(file, i, depth + 1)).collect::<Result<_>>()?)
        }
        Object::Dict(d) => Object::Dict(Dict(
            d.0.iter()
                .map(|(k, v)| Ok((k.clone(), direct(file, v, depth + 1)?)))
                .collect::<Result<_>>()?,
        )),
        other => other,
    })
}

/// The page objects to replace, and what each page's `/VP` was before.
type Edited = (Vec<(u32, Vec<u8>)>, Vec<(usize, StoredViewports)>);

fn edit(
    file: &File<'_>,
    wanted: &[usize],
    change: impl Fn(usize, &Dict) -> Result<Option<Object>>,
) -> Result<Edited> {
    let pages = pages_of(file)?;
    let (mut replacements, mut before) = (Vec::new(), Vec::new());
    for &index in wanted {
        let page = pages
            .get(index)
            .ok_or(PdfError::PageOutOfRange { index, count: pages.len() })?;
        let old = page.dict.get(b"VP").map(|vp| direct(file, vp, 0)).transpose()?;
        before.push((index, old.map(|o| {
            let mut out = Vec::new();
            write_object(&mut out, &o);
            out
        })));
        let mut dict = page.dict.clone();
        match change(index, &page.dict)? {
            Some(vp) => dict.set(b"VP", vp),
            None => dict.remove(b"VP"),
        }
        let mut body = Vec::new();
        write_object(&mut body, &Object::Dict(dict));
        replacements.push((page.number, body));
    }
    Ok((replacements, before))
}

/// One scale over the whole of each page in `wanted`. A viewport that is not a
/// plain drawing scale — a map's — is kept.
pub(crate) fn set_scale(file: &File<'_>, wanted: &[usize], units_per_point: f64, unit: &str) -> Result<Edited> {
    if !(units_per_point.is_finite() && units_per_point > 0.0) || unit.trim().is_empty() {
        return Err(PdfError::InvalidArgument("a scale needs a positive factor and a unit".into()));
    }
    edit(file, wanted, |_, page| {
        let mut kept: Vec<Object> = as_array(file, page.get(b"VP")).unwrap_or_default();
        kept.retain(|v| {
            as_dict(file, Some(v))
                .and_then(|v| as_dict(file, v.get(b"Measure")))
                .is_some_and(|m| !is_rectilinear(&m))
        });
        let bbox = media_box(file, page)
            .ok_or_else(|| PdfError::InvalidArgument("that page does not say how big it is".into()))?;
        kept.push(dict(vec![
            (b"Type", name("Viewport")),
            (b"BBox", Object::Array(bbox.iter().map(|n| number(*n)).collect())),
            (b"Measure", measure_dictionary(units_per_point, unit.trim())),
        ]));
        Ok(Some(Object::Array(kept)))
    })
}

/// Put back what [`set_scale`] reported.
pub(crate) fn restore(file: &File<'_>, before: &[(usize, StoredViewports)]) -> Result<Vec<(u32, Vec<u8>)>> {
    let wanted: Vec<usize> = before.iter().map(|(index, _)| *index).collect();
    edit(file, &wanted, |index, _| {
        let stored = before.iter().find(|(i, _)| *i == index).and_then(|(_, vp)| vp.as_ref());
        stored.map(|bytes| Lexer::new(bytes, 0).object()).transpose()
    })
    .map(|(replacements, _)| replacements)
}

/// The key a measurement's own account of itself is kept under, as text PDFium
/// copies through.
pub(crate) const MEASURE_KEY: &str = "PagifyMeasure";

/// What [`MEASURE_KEY`] holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Dimension {
    pub kind: MeasureKind,
    /// In the page's own space, unlike everything above the engine.
    pub points: Vec<[f32; 2]>,
    pub label: String,
    pub color: [u8; 4],
    pub width: f32,
    pub units_per_point: f64,
    pub unit: String,
    #[serde(default)]
    pub turns: u8,
}

/// The `/IT` each kind is known by, with its subtype and the subject Foxit and
/// Acrobat both list it under.
fn intent(kind: MeasureKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        MeasureKind::Distance => ("Line", "LineDimension", "Distance Measurement"),
        MeasureKind::Perimeter => ("PolyLine", "PolyLineDimension", "Perimeter Measurement"),
        MeasureKind::Area => ("Polygon", "PolygonDimension", "Area Measurement"),
    }
}

/// `annot` as the standard annotation for what it measures. The appearance it
/// was placed with stays, so it looks the same before and after a save.
fn standard(annot: &mut Dict, d: &Dimension) {
    let (subtype, it, subject) = intent(d.kind);
    let flat = |points: &[[f32; 2]]| {
        Object::Array(points.iter().flatten().map(|n| Object::Number(format!("{n}").into_bytes())).collect())
    };
    annot.set(b"Subtype", name(subtype));
    annot.set(b"IT", name(it));
    annot.set(b"Subj", text(subject));
    annot.set(b"Contents", text(&d.label));
    annot.set(b"C", Object::Array(d.color[..3].iter().map(|c| share(*c)).collect()));
    annot.set(b"BS", dict(vec![(b"W", Object::Number(format!("{}", d.width).into_bytes())), (b"S", name("S"))]));
    if d.kind == MeasureKind::Distance {
        annot.set(b"L", flat(&d.points));
        annot.set(b"LE", Object::Array(vec![name("ClosedArrow"), name("ClosedArrow")]));
        annot.set(b"Cap", Object::Bool(true));
        annot.set(b"CP", name("Top"));
    } else {
        annot.set(b"Vertices", flat(&d.points));
    }
    if d.units_per_point > 0.0 {
        annot.set(b"Measure", measure_dictionary(d.units_per_point, &d.unit));
    }
}

fn dimension(annot: &Dict) -> Option<Dimension> {
    serde_json::from_str(&read_text(annot.get(MEASURE_KEY.as_bytes())?)?).ok()
}

/// Every measurement and comment still held as a placed stamp, written as what it is,
/// and the articles drawn on the pages written as threads.
///
/// `append` for a file that may only be added to — a signed one. Bytes with no
/// such stamp come back as they went in.
pub(crate) fn standardise(bytes: Vec<u8>, append: bool) -> Result<Vec<u8>> {
    super::article::thread(as_standard(bytes, append)?, append)
}

fn as_standard(bytes: Vec<u8>, append: bool) -> Result<Vec<u8>> {
    let held = |key: &str| bytes.windows(key.len()).any(|w| w == key.as_bytes());
    if ![MEASURE_KEY, COMMENT_KEY, REPLY_KEY, FILE_NAME_KEY].iter().any(|key| held(key)) {
        return Ok(bytes);
    }
    let file = File::parse(&bytes)?;
    let mut replacements: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut extra: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut next = file.next_object_number()?;
    let mut done: BTreeSet<u32> = BTreeSet::new();
    let written = |object: &Object| {
        let mut body = Vec::new();
        write_object(&mut body, object);
        body
    };
    for page in pages_of(&file)? {
        let Some(annots) = page.dict.get(b"Annots") else { continue };
        if annots.as_reference().is_some_and(|(n, _)| !done.insert(n)) {
            continue;
        }
        let Object::Array(mut items) = file.resolve(annots)? else { continue };
        let mut marks: Vec<Option<Dict>> = items.iter().map(|item| as_dict(&file, Some(item))).collect();
        // PDFium writes a mark straight into the page's list. One with no object of
        // its own is one some readers never list, and nothing can answer.
        let mut fresh: BTreeSet<usize> = BTreeSet::new();
        let mut number_of = |items: &mut Vec<Object>, at: usize| {
            items[at].as_reference().map_or_else(
                || {
                    items[at] = Object::Reference(next, 0);
                    fresh.insert(at);
                    next += 1;
                    next - 1
                },
                |(n, _)| n,
            )
        };
        let mut changed: BTreeSet<usize> = BTreeSet::new();
        for at in 0..items.len() {
            let Some(annot) = marks[at].as_mut() else { continue };
            let placed = annot.get(b"Subtype").and_then(Object::as_name) == Some(b"Stamp");
            match dimension(annot).filter(|_| placed) {
                Some(d) => standard(annot, &d),
                None if comment::file_name(annot) => {}
                None if (placed || comment::is_shape(annot)) && comment::standard(annot) => {}
                None => continue,
            }
            let caret = comment::replaces(annot);
            let number = number_of(&mut items, at);
            changed.insert(at);
            // The words a Replace Text strikes out are the mark before it.
            if let Some(before) = at.checked_sub(1).filter(|_| caret) {
                if let Some(strike) = marks[before]
                    .as_mut()
                    .filter(|strike| strike.get(b"Subtype").and_then(Object::as_name) == Some(b"StrikeOut"))
                {
                    comment::tie(strike, number);
                    number_of(&mut items, before);
                    changed.insert(before);
                }
            }
        }
        // Each answer is tied to the mark it was given to.
        let named: Vec<Option<String>> =
            marks.iter().map(|m| m.as_ref().and_then(|m| read_text(m.get(b"NM")?))).collect();
        for at in 0..items.len() {
            let Some(to) = marks[at].as_ref().and_then(|m| read_text(m.get(REPLY_KEY.as_bytes())?)) else { continue };
            let Some(parent) = named.iter().position(|name| *name == Some(to.clone())).filter(|p| *p != at) else { continue };
            let number = number_of(&mut items, parent);
            number_of(&mut items, at);
            if let Some(annot) = marks[at].as_mut() {
                annot.remove(REPLY_KEY.as_bytes());
                annot.set(b"IRT", Object::Reference(number, 0));
                annot.set(b"RT", name("R"));
            }
            changed.insert(at);
        }
        for at in changed.union(&fresh) {
            let (Some(annot), Some((number, _))) = (&marks[*at], items[*at].as_reference()) else { continue };
            let body = written(&Object::Dict(annot.clone()));
            if fresh.contains(at) {
                extra.push((number, body));
            } else if done.insert(number) {
                replacements.push((number, body));
            }
        }
        if !fresh.is_empty() {
            match annots.as_reference() {
                Some((n, _)) => replacements.push((n, written(&Object::Array(items)))),
                None => {
                    let mut dict = page.dict.clone();
                    dict.set(b"Annots", Object::Array(items));
                    replacements.push((page.number, written(&Object::Dict(dict))));
                }
            }
        }
    }
    if replacements.is_empty() {
        return Ok(bytes);
    }
    if append {
        file.append_revision(&replacements, &extra)
    } else {
        file.rewrite_adding(&replacements, &extra, &Dict::default())
    }
}

/// The pages with a measurement on them, whoever made it.
pub fn measured_pages(file: &File<'_>) -> Result<Vec<usize>> {
    let measures = |annot: &Object| {
        as_dict(file, Some(annot)).is_some_and(|annot| {
            annot.get(MEASURE_KEY.as_bytes()).is_some()
                || annot.get(b"IT").and_then(Object::as_name).is_some_and(|it| {
                    [MeasureKind::Distance, MeasureKind::Perimeter, MeasureKind::Area]
                        .iter()
                        .any(|k| intent(*k).1.as_bytes() == it)
                })
        })
    };
    Ok(pages_of(file)?
        .iter()
        .enumerate()
        .filter(|(_, page)| as_array(file, page.dict.get(b"Annots")).unwrap_or_default().iter().any(measures))
        .map(|(index, _)| index)
        .collect())
}
