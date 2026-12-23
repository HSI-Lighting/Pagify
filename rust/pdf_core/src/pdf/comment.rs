//! Comments written as the standard annotations other programs list and edit.
//!
//! PDFium will only put a drawing into a stamp, so a comment just placed is one,
//! with the mark itself kept beside it under [`COMMENT_KEY`]. Every save writes it
//! as what it is — see [`super::measure::standardise`], which calls [`standard`].

use super::measure::{dict, name, read_text, share, text};
use super::{Dict, Object};
use crate::document::{Annotation, Color, CommentKind, Point, Rect};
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

fn numeral(n: f32) -> Object {
    Object::Number(format!("{n}").into_bytes())
}

fn numbers(values: &[f32]) -> Object {
    Object::Array(values.iter().copied().map(numeral).collect())
}

/// `annot` as the annotation its mark is. `false` when it already was.
pub(crate) fn standard(annot: &mut Dict) -> bool {
    let Some(kept) = annot.get(COMMENT_KEY.as_bytes()).and_then(read_text) else { return false };
    let Ok(Kept { mark: Annotation::Comment { what, text: words, color, words: parts, look, .. }, rect, inner, leader }) =
        serde_json::from_str(&kept)
    else {
        return false;
    };
    if what.is_shape() {
        return standard_shape(annot, what, color, shape_width(&look), rect, inner, &leader);
    }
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
        // A file is attached as what it is, and a shape was written above.
        _ => return false,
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
        _ => {}
    }
    true
}

/// How wide a shape's line is drawn, from the mark's own `look`.
fn shape_width(look: &str) -> f32 {
    look.parse().ok().filter(|w: &f32| w.is_finite()).unwrap_or(2.0).clamp(0.1, 12.0)
}

/// How far an arrow's head reaches back from its tip.
fn head(width: f32) -> f32 {
    6.0 + 3.0 * width
}

/// How big a cloud's bumps are along its line.
const BUMP: f32 = 16.0;

impl CommentKind {
    /// Drawn, with no words of its own on the page.
    pub fn is_shape(self) -> bool {
        use CommentKind::*;
        matches!(self, Rectangle | Oval | Polygon | Cloud | Arrow | Line | PolyLine)
    }
}

impl Annotation {
    /// A shape comment through `at`: two opposite corners for a rectangle or an oval,
    /// two ends for a line or an arrow, and every corner of the others. `None` for
    /// too few, or all in one place.
    pub fn shape(what: CommentKind, at: &[Point], color: Color, width: f32) -> Option<Annotation> {
        let width = shape_width(&width.to_string());
        let boxed = matches!(what, CommentKind::Rectangle | CommentKind::Oval);
        let wanted = if matches!(what, CommentKind::Polygon | CommentKind::Cloud) { 3 } else { 2 };
        if !what.is_shape() || at.len() < wanted {
            return None;
        }
        let over = |of: fn(f32, f32) -> f32, start: f32| {
            (at.iter().map(|p| p.x).fold(start, of), at.iter().map(|p| p.y).fold(start, of))
        };
        let ((left, top), (right, bottom)) = (over(f32::min, f32::INFINITY), over(f32::max, f32::NEG_INFINITY));
        let (w, h) = (right - left, bottom - top);
        if !w.is_finite() || !h.is_finite() || if boxed { w < 1.0 || h < 1.0 } else { w.max(h) < 1.0 } {
            return None;
        }
        let room = width / 2.0
            + match what {
                CommentKind::Cloud => BUMP / 2.0,
                CommentKind::Arrow => head(width) / 2.0,
                _ => 0.0,
            };
        Some(Annotation::Comment {
            what,
            rect: Rect { left: left - room, top: top - room, right: right + room, bottom: bottom + room },
            points: if boxed { Vec::new() } else { at.to_vec() },
            text: String::new(),
            color,
            words: Vec::new(),
            rules: Vec::new(),
            look: width.to_string(),
        })
    }
}

/// The drawing of a shape: `inner` its box and `at` its points, in PDF space.
pub(crate) fn shape_drawing(what: CommentKind, color: Color, look: &str, inner: [f32; 4], at: &[[f32; 2]]) -> String {
    use std::fmt::Write;
    let width = shape_width(look);
    let ink = [color.r, color.g, color.b].map(|c| format!("{:.4}", f32::from(c) / 255.0)).join(" ");
    let mut out = format!("q {ink} RG {ink} rg {width} w 1 j ");
    let half = width / 2.0;
    let [l, b, r, t] = [inner[0] + half, inner[1] + half, inner[2] - half, inner[3] - half];
    let line = |out: &mut String, at: &[[f32; 2]]| {
        for (n, p) in at.iter().enumerate() {
            let _ = write!(out, "{:.3} {:.3} {} ", p[0], p[1], if n == 0 { "m" } else { "l" });
        }
    };
    match what {
        CommentKind::Rectangle => {
            let _ = write!(out, "{l:.3} {b:.3} {:.3} {:.3} re S ", r - l, t - b);
        }
        CommentKind::Oval => {
            let (cx, cy, rx, ry) = ((l + r) / 2.0, (b + t) / 2.0, (r - l) / 2.0, (t - b) / 2.0);
            let (kx, ky) = (rx * 0.552_285, ry * 0.552_285);
            let _ = write!(out, "{r:.3} {cy:.3} m ");
            for [a, c, d] in [
                [[r, cy + ky], [cx + kx, t], [cx, t]],
                [[cx - kx, t], [l, cy + ky], [l, cy]],
                [[l, cy - ky], [cx - kx, b], [cx, b]],
                [[cx + kx, b], [r, cy - ky], [r, cy]],
            ] {
                let _ = write!(out, "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c ", a[0], a[1], c[0], c[1], d[0], d[1]);
            }
            out.push_str("s ");
        }
        CommentKind::Cloud => {
            let next = |n: usize| at[(n + 1) % at.len()];
            let area: f32 = at.iter().enumerate().map(|(n, p)| p[0] * next(n)[1] - next(n)[0] * p[1]).sum();
            // Bumps always face out, whichever way round it was clicked.
            let out_is = if area > 0.0 { 1.0 } else { -1.0 };
            let _ = write!(out, "{:.3} {:.3} m ", at[0][0], at[0][1]);
            for (n, from) in at.iter().enumerate() {
                let (dx, dy) = (next(n)[0] - from[0], next(n)[1] - from[1]);
                let length = dx.hypot(dy);
                if length < 0.01 {
                    continue;
                }
                let bumps = (length / BUMP).round().max(1.0);
                // A little over a third of a bump out at its middle.
                let far = length / bumps * 0.5 * out_is;
                let (ox, oy) = (dy / length * far, -dx / length * far);
                for i in 0..bumps as usize {
                    let at = |share: f32| [from[0] + dx * share, from[1] + dy * share];
                    let (s, e) = (at(i as f32 / bumps), at((i + 1) as f32 / bumps));
                    let _ = write!(
                        out,
                        "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c ",
                        s[0] + ox, s[1] + oy, e[0] + ox, e[1] + oy, e[0], e[1]
                    );
                }
            }
            out.push_str("s ");
        }
        CommentKind::Arrow => {
            let (from, tip) = (at[0], at[1]);
            let (dx, dy) = (from[0] - tip[0], from[1] - tip[1]);
            let length = dx.hypot(dy).max(1e-3);
            let back = head(width).min(length);
            let (ux, uy) = (dx / length, dy / length);
            let foot = [tip[0] + ux * back, tip[1] + uy * back];
            let side = |s: f32| [foot[0] - uy * back * 0.4 * s, foot[1] + ux * back * 0.4 * s];
            line(&mut out, &[from, foot]);
            out.push_str("S ");
            line(&mut out, &[side(1.0), tip, side(-1.0)]);
            out.push_str("f ");
        }
        _ => {
            line(&mut out, at);
            out.push_str(if what == CommentKind::Polygon { "s " } else { "S " });
        }
    }
    out.push('Q');
    out
}

/// A shape as the annotation other programs list and edit. Written again each time it
/// has been drawn anew here; left alone once another program has moved it.
fn standard_shape(
    annot: &mut Dict,
    what: CommentKind,
    color: Color,
    width: f32,
    rect: [f32; 4],
    inner: [f32; 4],
    at: &[[f32; 2]],
) -> bool {
    let now: Option<Vec<f64>> = match annot.get(b"Rect") {
        Some(Object::Array(items)) => items.iter().map(Object::as_f64).collect(),
        _ => None,
    };
    if !now.is_some_and(|now| now.len() == 4 && now.iter().zip(rect).all(|(n, r)| (n - f64::from(r)).abs() < 0.01)) {
        return false;
    }
    let was = annot.clone();
    let (subtype, subject) = match what {
        CommentKind::Rectangle => ("Square", "Rectangle"),
        CommentKind::Oval => ("Circle", "Oval"),
        CommentKind::Polygon => ("Polygon", "Polygon"),
        CommentKind::Cloud => ("Polygon", "Cloud"),
        CommentKind::PolyLine => ("PolyLine", "PolyLine"),
        CommentKind::Arrow => ("Line", "Arrow"),
        _ => ("Line", "Line"),
    };
    annot.set(b"Subtype", name(subtype));
    annot.set(b"Subj", text(subject));
    annot.set(b"C", Object::Array([color.r, color.g, color.b].map(share).to_vec()));
    annot.set(b"BS", dict(vec![(b"W", numeral(width)), (b"S", name("S"))]));
    match what {
        CommentKind::Rectangle | CommentKind::Oval => {
            annot.set(
                b"RD",
                numbers(&[inner[0] - rect[0], inner[1] - rect[1], rect[2] - inner[2], rect[3] - inner[3]].map(|n| n.max(0.0))),
            );
        }
        CommentKind::Line | CommentKind::Arrow => {
            annot.set(b"L", numbers(&at.concat()));
            if what == CommentKind::Arrow {
                annot.set(b"IT", name("LineArrow"));
                annot.set(b"LE", Object::Array(vec![name("None"), name("ClosedArrow")]));
                annot.set(b"IC", Object::Array([color.r, color.g, color.b].map(share).to_vec()));
            }
        }
        _ => {
            annot.set(b"Vertices", numbers(&at.concat()));
            if what == CommentKind::Cloud {
                annot.set(b"IT", name("PolygonCloud"));
                annot.set(b"BE", dict(vec![(b"S", name("C")), (b"I", numeral(2.0))]));
            }
        }
    }
    *annot != was
}

/// Whether `annot` is a shape drawn here, saved before or not.
pub(crate) fn is_shape(annot: &Dict) -> bool {
    let kept = annot.get(COMMENT_KEY.as_bytes()).and_then(read_text).and_then(|k| serde_json::from_str(&k).ok());
    matches!(kept, Some(Kept { mark: Annotation::Comment { what, .. }, .. }) if what.is_shape())
}

/// What an attached file's icon is called, until a save says it as a name: PDFium
/// writes only text.
pub(crate) const FILE_NAME_KEY: &str = "PagifyIcon";

/// An attached file's icon, a paper clip, and how big it is.
pub(crate) const FILE_SIZE: (f32, f32) = (14.0, 24.0);
pub(crate) const FILE_ICON: &str = "0.84 0.19 0.19 RG 1.6 w 1 J 1 j \
    11 17 m 11 6 l 11 0.4 3 0.4 3 6 c 3 18 l 3 23.6 9.4 23.6 9.4 18 c 9.4 7.4 l 9.4 4.6 5.6 4.6 5.6 7.4 c 5.6 16 l S";

/// [`FILE_NAME_KEY`] as `/Name`. `false` for what has none.
pub(crate) fn file_name(annot: &mut Dict) -> bool {
    let Some(icon) = annot.get(FILE_NAME_KEY.as_bytes()).and_then(read_text) else { return false };
    annot.remove(FILE_NAME_KEY.as_bytes());
    annot.set(b"Name", name(&icon));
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
