//! Comments written as the standard annotations other programs list and edit.
//!
//! PDFium will only put a drawing into a stamp, so a comment just placed is one,
//! with the mark itself kept beside it under [`COMMENT_KEY`]. Every save writes it
//! as what it is — see [`super::measure::standardise`], which calls [`standard`].

use super::measure::{dict, name, read_text, share, text};
use super::{Dict, Object};
use crate::document::{Annotation, CommentKind};
use serde::{Deserialize, Serialize};

pub(crate) const COMMENT_KEY: &str = "PagifyComment";

/// What [`COMMENT_KEY`] holds: the mark, and where the annotation was when it was
/// written, both in PDF space and as points of the mark's own. A program that has
/// moved the annotation since moves the mark by as much.
// ponytail: the letters are kept as JSON, about 80 bytes each. Pack them if anybody
// writes pages into a comment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Kept {
    pub mark: Annotation,
    /// `/Rect`: left, bottom, right, top.
    pub rect: [f32; 4],
    /// The box of the words, and the leader's points, in PDF space.
    pub inner: [f32; 4],
    pub leader: Vec<[f32; 2]>,
}

fn numbers(values: &[f32]) -> Object {
    Object::Array(values.iter().map(|n| Object::Number(format!("{n}").into_bytes())).collect())
}

/// `annot` as the annotation its mark is. `false` when it already was.
pub(crate) fn standard(annot: &mut Dict) -> bool {
    let Some(kept) = annot.get(COMMENT_KEY.as_bytes()).and_then(read_text) else { return false };
    let Ok(Kept { mark: Annotation::Comment { what, text: words, color, words: parts, .. }, rect, inner, leader }) =
        serde_json::from_str(&kept)
    else {
        return false;
    };
    // Only one just placed: what another program has done to it since stands.
    if annot.get(b"Subj").is_some() {
        return false;
    }
    let (subtype, subject) = match what {
        CommentKind::Textbox => ("FreeText", "Text Box"),
        CommentKind::Callout => ("FreeText", "Callout"),
        CommentKind::Stamp => ("Stamp", "Stamp"),
        CommentKind::Insert => ("Caret", "Insert Text"),
        CommentKind::Replace => ("Caret", "Replace Text"),
        CommentKind::Article => ("Square", "Article"),
    };
    annot.set(b"Subtype", name(subtype));
    annot.set(b"Subj", text(subject));
    // Reworded since it was placed: that is what it says.
    if annot.get(b"Contents").is_none() {
        annot.set(b"Contents", text(&words));
    }
    match what {
        CommentKind::Article => annot.set(b"C", Object::Array([color.r, color.g, color.b].map(share).to_vec())),
        CommentKind::Textbox | CommentKind::Callout => {
            let (size, ink) = parts.first().map_or((12.0, color), |p| (p.size, p.color));
            let part = |byte: u8| (f64::from(byte) / 255.0 * 1e4).round() / 1e4;
            annot.set(
                b"DA",
                text(&format!("{} {} {} rg /Helv {size} Tf", part(ink.r), part(ink.g), part(ink.b))),
            );
            annot.set(b"BS", dict(vec![(b"W", Object::Number(b"1".to_vec())), (b"S", name("S"))]));
            annot.set(
                b"RD",
                numbers(&[inner[0] - rect[0], inner[1] - rect[1], rect[2] - inner[2], rect[3] - inner[3]].map(|n| n.max(0.0))),
            );
            if what == CommentKind::Callout {
                annot.set(b"IT", name("FreeTextCallout"));
                annot.set(b"CL", numbers(&leader.concat()));
                annot.set(b"LE", name("OpenArrow"));
            }
        }
        CommentKind::Stamp => {
            // The names readers know have no spaces: `NotApproved`.
            let known: String = words.split_whitespace().collect();
            annot.set(b"Name", name(if known.is_ascii() { &known } else { "Stamp" }));
        }
        CommentKind::Insert | CommentKind::Replace => {
            annot.set(b"IT", name(if what == CommentKind::Insert { "Insert#20Text" } else { "Replace" }));
            annot.set(b"C", Object::Array([color.r, color.g, color.b].map(share).to_vec()));
        }
    }
    true
}

/// Whether `annot` is the caret of a Replace Text, whose strike-out is the mark
/// placed just before it.
pub(crate) fn replaces(annot: &Dict) -> bool {
    annot.get(COMMENT_KEY.as_bytes()).is_some() && annot.get(b"IT").and_then(Object::as_name) == Some(b"Replace")
}

/// `strike` tied to the caret `at` that says what to put in its place.
pub(crate) fn tie(strike: &mut Dict, at: u32) {
    strike.set(b"IT", name("StrikeOutTextEdit"));
    strike.set(b"Subj", text("Replace Text"));
    strike.set(b"RT", name("Group"));
    strike.set(b"IRT", Object::Reference(at, 0));
}
