//! The comments of a document as a list: who made each and when, what was answered,
//! and what was decided about it (ISO 32000-1 12.5.6.2 and 12.5.6.3).
//!
//! An answer, a status and a check mark are each a hidden note tied to the comment
//! by `/IRT`, as Foxit and Acrobat write them. PDFium cannot write that tie, so one
//! just given names its comment under [`REPLY_KEY`], and every save turns the name
//! into the tie: see [`super::measure::standardise`].

use super::measure::{as_array, as_dict, inherited, pages_of, read_text, standardise};
use super::page_marks::Edited;
use super::{write_object, Dict, File, Object};
use crate::error::{PdfError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::RwLock;

/// The `/NM` of what an unsaved answer is to.
pub(crate) const REPLY_KEY: &str = "PagifyReplyTo";

static AUTHOR: RwLock<String> = RwLock::new(String::new());

/// Who new comments and answers are by. Nobody, until this is called.
pub fn set_author(name: &str) {
    if let Ok(mut author) = AUTHOR.write() {
        *author = name.trim().to_owned();
    }
}

pub fn author() -> String {
    AUTHOR.read().map(|a| a.clone()).unwrap_or_default()
}

/// What can be said to a comment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Answer {
    Words(String),
    Status(Status),
    Checked(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum Status {
    #[default]
    None,
    Accepted,
    Rejected,
    Cancelled,
    Completed,
    Deferred,
    Future,
}

impl Status {
    pub const ALL: [Status; 7] = [
        Status::None,
        Status::Accepted,
        Status::Rejected,
        Status::Cancelled,
        Status::Completed,
        Status::Deferred,
        Status::Future,
    ];

    /// As a file says it, and as a person reads it.
    pub fn name(self) -> &'static str {
        match self {
            Status::None => "None",
            Status::Accepted => "Accepted",
            Status::Rejected => "Rejected",
            Status::Cancelled => "Cancelled",
            Status::Completed => "Completed",
            Status::Deferred => "Deferred",
            Status::Future => "Future",
        }
    }
}

/// One comment, with what was said to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    pub page: usize,
    /// Its place in the page's own list, which every command goes by.
    pub index: usize,
    /// `Note`, `Highlight`, `Cloud`.
    pub kind: String,
    pub author: String,
    /// When it was last changed, in seconds since 1970. `None` when it does not say.
    pub when: Option<i64>,
    pub text: String,
    pub color: Option<[u8; 3]>,
    /// Left, top, right, bottom, from the top left of the page before it is turned.
    pub rect: [f32; 4],
    pub replies: Vec<Reply>,
    /// Each status it has been given, oldest first.
    pub history: Vec<(Status, String, Option<i64>)>,
    pub checked: bool,
}

impl Comment {
    pub fn status(&self) -> Status {
        self.history.last().map_or(Status::None, |h| h.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub index: usize,
    pub author: String,
    pub when: Option<i64>,
    pub text: String,
    /// How many answers deep it is, from 0.
    pub depth: usize,
}

/// The comments of a file as [`crate::document::Document::plain_bytes`] gives it.
pub fn read(bytes: Vec<u8>) -> Result<Vec<Comment>> {
    let bytes = standardise(bytes, false)?;
    let file = File::parse(&bytes)?;
    let mut found = Vec::new();
    for (page, at) in pages_of(&file)?.iter().enumerate() {
        let marks = Marks::of(&file, &at.dict);
        if marks.0.is_empty() {
            continue;
        }
        let crop = inherited(&file, &at.dict, b"CropBox").or_else(|| inherited(&file, &at.dict, b"MediaBox"));
        let crop = super::measure::four(&file, crop.as_ref()).unwrap_or([0.0, 0.0, 612.0, 792.0]);
        found.extend((0..marks.0.len()).filter_map(|n| marks.comment(&file, page, n, crop)));
    }
    Ok(found)
}

/// One mark of a page: its object's number if it has one, and its dictionary.
struct Mark {
    number: Option<u32>,
    dict: Dict,
    /// The mark this one answers, or belongs with.
    parent: Option<usize>,
}

struct Marks(Vec<Mark>);

impl Marks {
    fn of(file: &File<'_>, page: &Dict) -> Marks {
        let items = as_array(file, page.get(b"Annots")).unwrap_or_default();
        let mut marks: Vec<Mark> = items
            .iter()
            .map(|item| Mark {
                number: item.as_reference().map(|(n, _)| n),
                dict: as_dict(file, Some(item)).unwrap_or_default(),
                parent: None,
            })
            .collect();
        for n in 0..marks.len() {
            let to = &marks[n].dict;
            let parent = match to.get(REPLY_KEY.as_bytes()).and_then(read_text) {
                Some(name) => marks.iter().position(|m| m.dict.get(b"NM").and_then(read_text).as_ref() == Some(&name)),
                None => {
                    let number = to.get(b"IRT").and_then(Object::as_reference).map(|(n, _)| n);
                    number.and_then(|number| marks.iter().position(|m| m.number == Some(number)))
                }
            };
            marks[n].parent = parent.filter(|p| *p != n);
        }
        Marks(marks)
    }

    fn says(&self, file: &File<'_>, n: usize, key: &[u8]) -> Option<String> {
        file.resolve(self.0[n].dict.get(key)?).ok().as_ref().and_then(read_text)
    }

    fn name(&self, n: usize, key: &[u8]) -> Option<String> {
        self.0[n].dict.get(key).and_then(Object::as_name).map(|name| String::from_utf8_lossy(name).into_owned())
    }

    fn when(&self, file: &File<'_>, n: usize) -> Option<i64> {
        [&b"M"[..], b"CreationDate"].iter().find_map(|key| seconds(&self.says(file, n, key)?))
    }

    /// Everything said to `n`, in the order given, each with how deep it is.
    fn below(&self, n: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::from([n]);
        self.gather(n, 0, &mut seen, &mut out);
        out
    }

    fn gather(&self, n: usize, depth: usize, seen: &mut BTreeSet<usize>, out: &mut Vec<(usize, usize)>) {
        for (at, _) in self.0.iter().enumerate().filter(|(_, m)| m.parent == Some(n)) {
            // A file may tie two marks to each other.
            if seen.insert(at) {
                out.push((at, depth));
                self.gather(at, depth + 1, seen, out);
            }
        }
    }

    fn comment(&self, file: &File<'_>, page: usize, n: usize, crop: [f64; 4]) -> Option<Comment> {
        let mark = &self.0[n];
        if mark.parent.is_some() || mark.dict.get(b"IRT").is_some() {
            return None;
        }
        let subtype = self.name(n, b"Subtype")?;
        let subject = self.says(file, n, b"Subj").unwrap_or_default();
        // Pagify's own signatures, pictures and Draw tab shapes: part of the page
        // once it is saved, and an article's box is a guide for reading.
        let own = |key: &[u8]| mark.dict.get(key).is_some();
        if own(b"PagifyMarkup") || own(b"PagifySignature") || (subtype == "Square" && subject == "Article") {
            return None;
        }
        if subtype == "Stamp" && own(b"PagifyColor") && !own(b"PagifyComment") && !own(b"PagifyMeasure") {
            return None;
        }
        let kind = match subtype.as_str() {
            "Text" => "Note",
            "FreeText" if self.name(n, b"IT").as_deref() == Some("FreeTextTypewriter") => "Typewriter",
            "FreeText" if mark.dict.get(b"CL").is_some() => "Callout",
            "FreeText" => "Text Box",
            "Line" | "Polygon" | "PolyLine" if subject.contains("Measurement") => subject.as_str(),
            "Line" if mark.dict.get(b"LE").is_some_and(|le| has_arrow(file, le)) => "Arrow",
            "Line" => "Line",
            "Square" => "Rectangle",
            "Circle" => "Oval",
            "Polygon" if mark.dict.get(b"BE").is_some() => "Cloud",
            "Polygon" => "Polygon",
            "PolyLine" => "PolyLine",
            "Highlight" => "Highlight",
            "Underline" => "Underline",
            "Squiggly" => "Squiggly",
            "StrikeOut" => "Strike Out",
            "Caret" if subject == "Replace Text" => "Replace Text",
            "Caret" => "Insert Text",
            "Stamp" => "Stamp",
            "Ink" => "Pencil",
            "FileAttachment" => "File",
            _ => return None,
        };
        let [l, b, r, t] = super::measure::four(file, mark.dict.get(b"Rect"))?;
        let color = as_array(file, mark.dict.get(b"C")).and_then(|c| {
            let c: Vec<f64> = c.iter().filter_map(Object::as_f64).collect();
            let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            match c[..] {
                [g] => Some([byte(g); 3]),
                [r, g, b] => Some([byte(r), byte(g), byte(b)]),
                _ => None,
            }
        });
        let (mut replies, mut history, mut checked) = (Vec::new(), Vec::new(), false);
        let is_status = |at: usize| mark_state(&self.0[at].dict).is_some();
        for (at, depth) in self.below(n) {
            // A strike-out goes with the caret that says what replaces it.
            if self.name(at, b"RT").as_deref() == Some("Group") {
                continue;
            }
            let (by, when) = (self.says(file, at, b"T").unwrap_or_default(), self.when(file, at));
            match mark_state(&self.0[at].dict) {
                Some((model, state)) => {
                    // Of the comment, not of an answer to it. Each may be tied to the
                    // status before it.
                    let mut up = self.0[at].parent;
                    while let Some(p) = up.filter(|p| *p != n && is_status(*p)) {
                        up = self.0[p].parent;
                    }
                    if up != Some(n) {
                    } else if model == "Marked" {
                        checked = state == "Marked";
                    } else if let Some(status) = Status::ALL.into_iter().find(|s| s.name() == state) {
                        history.push((status, by, when));
                    }
                }
                None => {
                    let text = self.says(file, at, b"Contents").unwrap_or_default();
                    replies.push(Reply { index: at, author: by, when, text, depth });
                }
            }
        }
        Some(Comment {
            page,
            index: n,
            kind: kind.to_owned(),
            author: self.says(file, n, b"T").unwrap_or_default(),
            when: self.when(file, n),
            text: self.says(file, n, b"Contents").unwrap_or_default(),
            color,
            rect: [(l - crop[0]) as f32, (crop[3] - t) as f32, (r - crop[0]) as f32, (crop[3] - b) as f32],
            replies,
            history,
            checked,
        })
    }
}

fn has_arrow(file: &File<'_>, ends: &Object) -> bool {
    as_array(file, Some(ends))
        .is_some_and(|ends| ends.iter().any(|e| e.as_name().is_some_and(|e| e.ends_with(b"Arrow"))))
}

/// The model and state of a status, however the file writes them.
fn mark_state(mark: &Dict) -> Option<(String, String)> {
    let state = read_text(mark.get(b"State")?)?;
    let model = mark.get(b"StateModel").and_then(read_text).unwrap_or_else(|| {
        if matches!(state.as_str(), "Marked" | "Unmarked") { "Marked".into() } else { "Review".into() }
    });
    Some((model, state))
}

/// Take the mark at `index` off `page`, with every answer to it and its pop-up; and,
/// for a `whole` comment, the marks that belong with it.
pub(crate) fn without(file: &File<'_>, page: usize, index: usize, whole: bool) -> Result<Edited> {
    let missing = || PdfError::InvalidArgument("that comment is not there any more".into());
    let pages = pages_of(file)?;
    let at = pages.get(page).ok_or_else(missing)?;
    let marks = Marks::of(file, &at.dict);
    if index >= marks.0.len() {
        return Err(missing());
    }
    let answers = |n: &usize| whole || marks.name(*n, b"RT").as_deref() != Some("Group");
    let mut gone: BTreeSet<usize> = marks.below(index).into_iter().map(|(n, _)| n).filter(answers).collect();
    gone.insert(index);
    let numbers: BTreeSet<u32> = gone.iter().filter_map(|n| marks.0[*n].number).collect();
    let popups = |n: &usize| marks.0[*n].dict.get(b"Popup").and_then(Object::as_reference).map(|(n, _)| n);
    let popups: BTreeSet<u32> = gone.iter().filter_map(popups).collect();
    gone.extend((0..marks.0.len()).filter(|n| {
        let mark = &marks.0[*n];
        mark.number.is_some_and(|n| popups.contains(&n))
            || mark.dict.get(b"Parent").and_then(Object::as_reference).is_some_and(|(n, _)| numbers.contains(&n))
    }));
    let items = as_array(file, at.dict.get(b"Annots")).unwrap_or_default();
    let left: Vec<Object> = items.into_iter().enumerate().filter(|(n, _)| !gone.contains(n)).map(|(_, item)| item).collect();
    let body = |object: &Object| {
        let mut out = Vec::new();
        write_object(&mut out, object);
        out
    };
    let mut edited = Edited::default();
    match at.dict.get(b"Annots").and_then(Object::as_reference) {
        Some((n, _)) => edited.replaced.push((n, body(&Object::Array(left)))),
        None => {
            let mut dict = at.dict.clone();
            dict.set(b"Annots", Object::Array(left));
            edited.replaced.push((at.number, body(&Object::Dict(dict))));
        }
    }
    edited.dropped = gone.iter().filter_map(|n| marks.0[*n].number).collect();
    Ok(edited)
}

/// A PDF date in seconds since 1970; what it leaves out is the first there is, and
/// without a zone it is taken as Greenwich's.
pub fn seconds(date: &str) -> Option<i64> {
    let date = date.trim().strip_prefix("D:").unwrap_or(date.trim());
    let digits = date.len() - date.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (stamp, zone) = date.split_at(digits.min(14));
    let part = |from: usize, len: usize, or: i64| match stamp.get(from..from + len) {
        Some(part) => part.parse::<i64>().ok(),
        None => Some(or),
    };
    let (y, m, d) = (stamp.get(..4)?.parse::<i64>().ok()?, part(4, 2, 1)?, part(6, 2, 1)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from the civil date, the inverse of what `sign::now` does.
    let shifted = if m > 2 { y } else { y - 1 };
    let era = shifted.div_euclid(400);
    let yoe = shifted.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let ahead = match zone.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let digits: String = zone[1..].chars().filter(char::is_ascii_digit).collect();
            let of = |r: std::ops::Range<usize>| digits.get(r).and_then(|d| d.parse::<i64>().ok()).unwrap_or(0);
            (of(0..2) * 3600 + of(2..4) * 60) * if sign == '-' { -1 } else { 1 }
        }
        _ => 0,
    };
    Some(days * 86_400 + part(8, 2, 0)? * 3600 + part(10, 2, 0)? * 60 + part(12, 2, 0)? - ahead)
}

#[cfg(test)]
mod tests {
    use super::seconds;

    #[test]
    fn a_date_is_read_with_its_zone() {
        assert_eq!(seconds("D:19700101000000Z"), Some(0));
        assert_eq!(seconds("D:20261223113000+04'00'"), seconds("D:20261223073000Z"));
        assert_eq!(seconds("D:20240229"), Some(1_709_164_800));
        assert_eq!(seconds("D:2024"), Some(1_704_067_200));
        assert_eq!(seconds("yesterday"), None);
        assert_eq!(seconds("D:20261399"), None);
    }
}
