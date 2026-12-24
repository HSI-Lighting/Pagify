//! A page's content stream: reading it, and putting text back without it.
//!
//! # What this is for
//!
//! Taking locked text off a page. An image is its own object, so
//! [`super::File::rewrite`] can replace it and touch nothing else; text is
//! drawn **inline**, in the sequence of operators that paints the page. Removing
//! some of it means editing that sequence.
//!
//! The rule is the same one the rest of `crate::pdf` follows: **everything not
//! being removed is copied through byte for byte.** The operators that draw the
//! surviving text are never re-emitted, never re-spaced and never re-encoded —
//! they are the same bytes they always were. Only the operators that showed the
//! locked words are cut out.
//!
//! That is the whole difference from letting PDFium do it.
//! `FPDFPage_GenerateContent` rebuilds the entire stream from its object model,
//! and measured on a catalogue page it reordered a paragraph nobody had
//! touched.

use crate::error::{PdfError, Result};

use super::object::{Lexer, Object};

/// One operator and the operands in front of it, and where it sat.
#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    pub operator: Vec<u8>,
    pub operands: Vec<Object>,
    /// Where this whole operation lies in the stream, operands included, so it
    /// can be cut out without disturbing a byte either side.
    pub span: std::ops::Range<usize>,
}

impl Operation {
    /// Whether this operation paints text.
    ///
    /// The four that take a string: `Tj` and `'` and `"` show one, `TJ` shows
    /// an array of them with spacing numbers between.
    pub fn shows_text(&self) -> bool {
        matches!(self.operator.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"")
    }

    /// Whether this operation draws **at least one glyph** — a show-text
    /// operator with a character code in it.
    ///
    /// **The one that has an object in PDFium.** `[-120] TJ` (spacing and no
    /// string) and `() Tj` move the pen or nothing and make no text object, so
    /// a count of operators that includes them no longer equals a count of
    /// objects — and "the *n*th object is the *n*th operator" is how a run is
    /// found by count. Moving a run whose line goes on after it writes exactly
    /// such operators (`[n] TJ`, to displace the glyphs and put the pen back),
    /// so after one move the count was two out, the count-based lookup refused
    /// the whole page, and every later move of a run on it — and the undo of
    /// the first, which is a move — failed with "drawn in a way this cannot
    /// follow".
    pub fn draws_glyphs(&self) -> bool {
        self.shows_text()
            && pieces(self).iter().any(|piece| matches!(piece, Piece::Codes(codes) if !codes.is_empty()))
    }
}

/// Split a content stream into its operations.
///
/// Operands accumulate until an operator ends them, which is how PostScript's
/// postfix notation works and why this cannot be a simple token walk: the
/// operator comes *after* the values it takes.
///
/// Inline images are skipped whole. `BI … ID <binary> EI` puts raw image bytes
/// straight in the stream, and those bytes are as likely to contain `EI` as
/// anything else — so the scan looks for a delimiter followed by whitespace,
/// and a stream this cannot resolve is refused rather than mis-cut.
pub fn parse(bytes: &[u8]) -> Result<Vec<Operation>> {
    let mut lexer = Lexer::new(bytes, 0);
    let mut out = Vec::new();
    let mut operands: Vec<Object> = Vec::new();
    let mut start = 0usize;

    loop {
        lexer.skip_space();
        if lexer.at >= bytes.len() {
            return Ok(out);
        }
        if operands.is_empty() {
            start = lexer.at;
        }

        match bytes[lexer.at] {
            // Everything that begins a value rather than a keyword.
            b'/' | b'(' | b'[' | b'<' | b'0'..=b'9' | b'+' | b'-' | b'.' => {
                operands.push(lexer.object()?);
            }
            b']' | b')' | b'>' | b'}' | b'{' => {
                // A stray delimiter: the stream is not what it claims to be,
                // and guessing past it would cut the wrong bytes.
                return Err(PdfError::InvalidArgument(format!(
                    "a stray {:?} in the content stream at {}",
                    bytes[lexer.at] as char, lexer.at
                )));
            }
            _ => {
                let operator = lexer.token().to_vec();
                if operator.is_empty() {
                    return Err(PdfError::InvalidArgument(
                        "the content stream stopped making sense".into(),
                    ));
                }
                if operator == b"BI" {
                    lexer.at = skip_inline_image(bytes, lexer.at)?;
                    operands.clear();
                    continue;
                }
                // `true`, `false` and `null` are values, not operators.
                match operator.as_slice() {
                    b"true" => {
                        operands.push(Object::Bool(true));
                        continue;
                    }
                    b"false" => {
                        operands.push(Object::Bool(false));
                        continue;
                    }
                    b"null" => {
                        operands.push(Object::Null);
                        continue;
                    }
                    _ => {}
                }
                out.push(Operation {
                    operator,
                    operands: std::mem::take(&mut operands),
                    span: start..lexer.at,
                });
            }
        }
    }
}

/// The operations of `bytes` whose operator `wanted` picks, as [`parse`] reads them, and
/// the stretches between operations that hold something: the inline images, and operands no
/// operator took.
///
/// For a question about a few operators on a page of millions: AutoCAD's plans are 68 MB of
/// `0 w … m … l S`, and keeping every one to ask which fonts are used took a save three
/// seconds a page, twice over (2026-12-24).
pub fn parse_only(bytes: &[u8], wanted: impl Fn(&[u8]) -> bool) -> Result<(Vec<Operation>, Vec<std::ops::Range<usize>>)> {
    parse_some(bytes, |o| if wanted(o) { Keep::Whole } else { Keep::Nothing })
}

/// What [`parse_some`] keeps of an operation.
enum Keep {
    Nothing,
    /// The operator and where it lies, its operands left out.
    Place,
    Whole,
}

fn parse_some(bytes: &[u8], keep: impl Fn(&[u8]) -> Keep) -> Result<(Vec<Operation>, Vec<std::ops::Range<usize>>)> {
    let mut lexer = Lexer::new(bytes, 0);
    let (mut out, mut between) = (Vec::new(), Vec::new());
    // Where the operands of the next operator begin, once there is one.
    let mut start: Option<usize> = None;
    loop {
        lexer.skip_space();
        let at = lexer.at;
        let Some(&first) = bytes.get(at) else {
            between.extend(start.map(|start| start..bytes.len()));
            return Ok((out, between));
        };
        match first {
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                lexer.token();
                start.get_or_insert(at);
            }
            b'/' | b'(' | b'[' | b'<' => {
                lexer.object()?;
                start.get_or_insert(at);
            }
            b']' | b')' | b'>' | b'}' | b'{' => {
                return Err(PdfError::InvalidArgument(format!("a stray {:?} in the content stream at {at}", first as char)));
            }
            _ => match lexer.token() {
                b"" => return Err(PdfError::InvalidArgument("the content stream stopped making sense".into())),
                b"true" | b"false" | b"null" => {
                    start.get_or_insert(at);
                }
                b"BI" => {
                    lexer.at = skip_inline_image(bytes, lexer.at)?;
                    between.push(start.take().unwrap_or(at)..lexer.at);
                }
                operator => {
                    let from = start.take().unwrap_or(at);
                    match keep(operator) {
                        Keep::Nothing => {}
                        Keep::Place => {
                            out.push(Operation { operator: operator.to_vec(), operands: Vec::new(), span: from..lexer.at })
                        }
                        Keep::Whole => {
                            for mut op in parse(&bytes[from..lexer.at])? {
                                op.span = op.span.start + from..op.span.end + from;
                                out.push(op);
                            }
                        }
                    }
                }
            },
        }
    }
}

/// [`parse`] for a change to a page's words: without the operators that only build and paint
/// paths, which are nearly all of a drawing and never bear on its words. All of them where
/// the page has rules this app drew under its words, which are found by their paths.
pub fn parse_for_words(bytes: &[u8]) -> Result<Vec<Operation>> {
    if bytes.windows(10).any(|w| w == b"PagifyRule") {
        return parse(bytes);
    }
    let path = |o: &[u8]| {
        matches!(
            o,
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
                | b"n" | b"W" | b"W*" | b"w" | b"J" | b"j" | b"M" | b"d" | b"i" | b"ri" | b"sh"
        )
    };
    Ok(parse_only(bytes, |o| !path(o))?.0)
}

/// [`parse`] for a change to things on the page: every operation, those that only draw a path
/// or set its pen without their numbers, which nothing here asks for and which are most of
/// what reading a drawing takes.
pub fn parse_for_objects(bytes: &[u8]) -> Result<Vec<Operation>> {
    let pen = |o: &[u8]| matches!(o, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"w" | b"J" | b"j" | b"M" | b"d" | b"i" | b"ri");
    Ok(parse_some(bytes, |o| if pen(o) { Keep::Place } else { Keep::Whole })?.0)
}

/// Past an inline image, to just after its `EI`.
pub(super) fn skip_inline_image(bytes: &[u8], from: usize) -> Result<usize> {
    // The data begins after `ID` and one whitespace byte.
    let id = bytes[from..]
        .windows(2)
        .position(|w| w == b"ID")
        .map(|n| from + n + 2)
        .ok_or_else(|| PdfError::InvalidArgument("an inline image with no data".into()))?;
    let mut at = id + 1;

    while at + 1 < bytes.len() {
        if &bytes[at..at + 2] == b"EI"
            && bytes.get(at.wrapping_sub(1)).is_some_and(|b| b.is_ascii_whitespace())
            && bytes.get(at + 2).is_none_or(|b| b.is_ascii_whitespace())
        {
            return Ok(at + 2);
        }
        at += 1;
    }
    Err(PdfError::InvalidArgument("an inline image that never ends".into()))
}

/// Where a show-text operator draws, in the page's own space.
///
/// # Why the origin is enough
///
/// Knowing how *far* a string reaches would need the font's glyph widths, and
/// those live in the font dictionary behind an encoding. The **origin** does
/// not: it falls out of the text matrix and the graphics state alone, which are
/// both right there in the stream. That is enough to say which run PDFium is
/// talking about, and PDFium already knows how far each run reaches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Origin {
    /// Index into the operations this came from.
    pub operation: usize,
    /// Where the text starts, in unscaled PDF user space — y up from the
    /// bottom-left, as the file has it.
    pub x: f32,
    pub y: f32,
}

/// A show-text operator, where it draws, and in which font.
///
/// The font is the resource *name* — `/F3` — as the stream selects it. Turning
/// that into a font takes the page's resource dictionary, which lives in the
/// file rather than the stream, so it is left to the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub origin: Origin,
    /// The name last given to `Tf`, if any.
    pub font: Option<Vec<u8>>,
    pub size: f32,
    /// Which line of text this belongs to.
    ///
    /// **Not a guess from where it sits.** Two show-text operators are on the
    /// same line when nothing between them moved the text down — that is a fact
    /// about the stream's own state machine, and it is what says a line's
    /// hyphen, drawn by a `Tj` of its own, is part of the line before it.
    /// Grouping by proximity instead swept up neighbouring runs and made
    /// matching worse.
    pub line: usize,
    /// How much the text matrix and the graphics state between them magnify
    /// this text on the page.
    ///
    /// **Not cosmetic.** A `TJ` displacement is in thousandths of *unscaled*
    /// text space and reaches the page multiplied by the font size **and** by
    /// this. Plenty of producers write `1 Tf` and put the real size in the
    /// matrix, so leaving it out overstated every gap by an order of magnitude
    /// — which looked exactly like the text having been shoved sideways.
    pub scale: f32,
    /// `Tc` and `Tw` in force here — see [`State::char_spacing`].
    pub char_spacing: f32,
    pub word_spacing: f32,
    /// The direction the text runs in on the page — the text matrix's x-axis, as
    /// a unit vector. What says whether a point is *along this line*: where a
    /// continuation of the run is drawn is somewhere further down it, and the
    /// origin alone cannot say so, because the walk does not know how far the
    /// glyphs advanced.
    pub axis: (f32, f32),
}

/// Multiply two PDF matrices, `a b c d e f`.
fn multiply(m: [f32; 6], n: [f32; 6]) -> [f32; 6] {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn numbers(operands: &[Object], count: usize) -> Option<Vec<f32>> {
    let start = operands.len().checked_sub(count)?;
    operands[start..].iter().map(|o| o.as_f64().map(|n| n as f32)).collect()
}

/// Walk the stream and report where each show-text operator begins.
///
/// Tracks exactly what decides that and no more: the graphics state stack
/// (`q`/`Q`/`cm`) and the text state (`BT`, `Tm`, `Td`, `TD`, `T*`, `TL`, and
/// the two operators that move to the next line before showing).
pub fn origins(operations: &[Operation]) -> Vec<Origin> {
    placed(operations).into_iter().map(|p| p.origin).collect()
}

/// The graphics and text state in force **while an operation draws**.
///
/// One entry per operation, in the same order. A positioning operator's own
/// effect is already in its entry — `states[i]` for a `Tm` is the matrix that
/// `Tm` just set — because the question every caller asks is "what was in force
/// when this drew", and for the operators that draw, the two are the same
/// thing.
///
/// **Why this is exposed rather than kept inside [`placed`].** Moving a run
/// without re-emitting the page means writing a `Tm` that puts the text back
/// where it was, shifted — and that needs the absolute text matrix, which only
/// this walk knows. See `PdfiumDocument::move_run_in_stream`.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    /// The current transformation matrix, from `q`/`Q`/`cm`.
    pub ctm: [f32; 6],
    /// The text matrix: where the next glyph goes.
    pub text: [f32; 6],
    /// The line matrix, which `Td`, `TD` and `T*` move from.
    ///
    /// **Not the same as [`State::text`] once anything has been drawn**, and
    /// the difference is what a restoring `Tm` has to respect: putting the text
    /// matrix back but leaving the line matrix shifted moves every line after
    /// the one that was touched.
    pub line: [f32; 6],
    /// The name last given to `Tf`, if any.
    pub font: Option<Vec<u8>>,
    /// The size last given to `Tf`.
    pub size: f32,
    /// Horizontal scaling, as a factor — `Tz` divided by a hundred.
    ///
    /// Every horizontal displacement in text space is multiplied by it,
    /// including the one a lone number in a `TJ` array makes. Left out, a run
    /// set at 50% would move twice as far as it was asked to.
    pub horizontal_scale: f32,
    /// The name last given to `gs`, if any — the ExtGState in force, which is
    /// where an object's opacity lives. Saved and restored with `q`/`Q` like
    /// the rest of the graphics state.
    pub ext_gstate: Option<Vec<u8>>,
    /// Character spacing, from `Tc` (and `"`): what the pen moves by after
    /// **every** glyph, on top of the glyph's own width. A glyph's advance box
    /// stops before it, so a run taken out of a line has to give it back or the
    /// words after it close up by one character space.
    pub char_spacing: f32,
    /// Word spacing, from `Tw` (and `"`): added after a single-byte code 32 only.
    pub word_spacing: f32,
    /// Text rise, from `Ts`: how far glyphs are drawn above the baseline.
    ///
    /// **Not a pen movement.** Rise offsets where a glyph is painted and leaves
    /// the pen exactly where it was, which is what makes it the one way to move
    /// a run vertically without disturbing the words after it on the same line.
    pub rise: f32,
    /// Which line of text this belongs to — see [`Placed::line`].
    pub line_number: usize,
    /// Text rendering mode from `Tr`: 0 fill, 1 stroke, 2 fill+stroke, 3
    /// invisible, 4–7 add to the clip. Lifting refuses 4–7 — a clip set by
    /// text is not a state a copied run can carry on its own.
    pub render_mode: i32,
}

impl State {
    /// How wide the text and page matrices draw a glyph for its height: 1 where they
    /// magnify both alike, 0.4 for a heading squeezed to 40% by its `Tm`. The height is
    /// taken square to the baseline, so slanted or turned text is not squeezed by it.
    pub fn squeeze(&self) -> f32 {
        let at = multiply(self.text, self.ctm);
        let along = at[0].hypot(at[1]);
        let height = (at[0] * at[3] - at[1] * at[2]).abs() / along.max(1e-6);
        let squeeze = along / height.max(1e-6);
        if squeeze.is_finite() && (0.05..=20.0).contains(&squeeze) { squeeze } else { 1.0 }
    }
}

/// Whether a show-text operator has already drawn on the line `at` belongs to.
///
/// **Why the walk cannot answer this for itself.** [`states`] keeps no glyph
/// advances (it has no font metrics), so after `(ont) Tj` the walk's text matrix
/// is still where `ont` *started*. For the first operator of a line that is right;
/// for any later one it is short by the width of everything drawn before it, and a
/// `Tm` written from it puts the words back at the start of the line.
pub fn follows_a_show_on_its_line(operations: &[Operation], at: usize) -> bool {
    for operation in operations[..at].iter().rev() {
        if operation.shows_text() {
            return true;
        }
        if matches!(operation.operator.as_slice(), b"Td" | b"TD" | b"T*" | b"Tm" | b"BT") {
            return false;
        }
    }
    false
}

/// Walk the stream, keeping every matrix it sets.
pub fn states(operations: &[Operation]) -> Vec<State> {
    let mut out = Vec::with_capacity(operations.len());
    walk(operations, |_| true, |_, state| out.push(state));
    out
}

/// The walk itself: the state after each operation `wanted` picks, handed to `take` with the
/// operation's number.
fn walk(operations: &[Operation], wanted: impl Fn(&Operation) -> bool, mut take: impl FnMut(usize, State)) {
    let mut ctm = IDENTITY;
    // Saved by `q` with the transform: character and word spacing are part of
    // the graphics state, so a `Q` puts them back.
    let mut stack: Vec<([f32; 6], Option<Vec<u8>>, f32, f32)> = Vec::new();
    let (mut char_spacing, mut word_spacing) = (0.0f32, 0.0f32);
    // The text matrix, and the line matrix each new line starts from.
    let (mut text, mut line) = (IDENTITY, IDENTITY);
    let mut leading = 0.0f32;
    let (mut font, mut size) = (None::<Vec<u8>>, 0.0f32);
    let (mut horizontal_scale, mut rise) = (1.0f32, 0.0f32);
    let mut render_mode = 0i32;
    let mut ext_gstate: Option<Vec<u8>> = None;
    // Bumped by everything that starts a new line of text, so operators that
    // continue one another share a number.
    let mut line_number = 0usize;

    for (index, operation) in operations.iter().enumerate() {
        match operation.operator.as_slice() {
            b"q" => stack.push((ctm, ext_gstate.clone(), char_spacing, word_spacing)),
            b"Q" => {
                let (c, g, tc, tw) = stack.pop().unwrap_or((IDENTITY, None, 0.0, 0.0));
                ctm = c;
                ext_gstate = g;
                char_spacing = tc;
                word_spacing = tw;
            }
            b"Tc" => {
                if let Some(n) = numbers(&operation.operands, 1) {
                    char_spacing = n[0];
                }
            }
            b"Tw" => {
                if let Some(n) = numbers(&operation.operands, 1) {
                    word_spacing = n[0];
                }
            }
            b"gs" => {
                if let Some(Object::Name(name)) = operation.operands.first() {
                    ext_gstate = Some(name.clone());
                }
            }
            b"cm" => {
                if let Some(n) = numbers(&operation.operands, 6) {
                    ctm = multiply([n[0], n[1], n[2], n[3], n[4], n[5]], ctm);
                }
            }
            b"BT" => {
                text = IDENTITY;
                line = IDENTITY;
                line_number += 1;
            }
            b"Tm" => {
                if let Some(n) = numbers(&operation.operands, 6) {
                    let moved = (n[5] - line[5]).abs() > 0.01;
                    line = [n[0], n[1], n[2], n[3], n[4], n[5]];
                    text = line;
                    // A `Tm` that only moves along the line continues it; one
                    // that changes the vertical starts a new one.
                    if moved {
                        line_number += 1;
                    }
                }
            }
            b"Tf" => {
                if let [.., Object::Name(name), rest] = operation.operands.as_slice() {
                    font = Some(name.clone());
                    size = rest.as_f64().unwrap_or(0.0) as f32;
                }
            }
            b"TL" => {
                if let Some(n) = numbers(&operation.operands, 1) {
                    leading = n[0];
                }
            }
            b"Tz" => {
                if let Some(n) = numbers(&operation.operands, 1) {
                    horizontal_scale = n[0] / 100.0;
                }
            }
            b"Ts" => {
                if let Some(n) = numbers(&operation.operands, 1) {
                    rise = n[0];
                }
            }
            b"Tr" => {
                if let Some(n) = numbers(&operation.operands, 1) {
                    render_mode = n[0] as i32;
                }
            }
            b"Td" => {
                if let Some(n) = numbers(&operation.operands, 2) {
                    line = multiply([1.0, 0.0, 0.0, 1.0, n[0], n[1]], line);
                    text = line;
                    if n[1].abs() > 0.01 {
                        line_number += 1;
                    }
                }
            }
            b"TD" => {
                if let Some(n) = numbers(&operation.operands, 2) {
                    // `TD` sets the leading to the negated vertical move, then
                    // does what `Td` does.
                    leading = -n[1];
                    line = multiply([1.0, 0.0, 0.0, 1.0, n[0], n[1]], line);
                    text = line;
                    if n[1].abs() > 0.01 {
                        line_number += 1;
                    }
                }
            }
            b"T*" => {
                line = multiply([1.0, 0.0, 0.0, 1.0, 0.0, -leading], line);
                text = line;
                line_number += 1;
            }
            _ => {}
        }

        // `"` sets both spacings, then does what `'` does.
        if operation.operator.as_slice() == b"\"" {
            if let (Some(aw), Some(ac)) = (
                operation.operands.first().and_then(Object::as_f64),
                operation.operands.get(1).and_then(Object::as_f64),
            ) {
                word_spacing = aw as f32;
                char_spacing = ac as f32;
            }
        }
        // `'` and `"` move to the next line before drawing.
        if operation.shows_text() && matches!(operation.operator.as_slice(), b"'" | b"\"") {
            line = multiply([1.0, 0.0, 0.0, 1.0, 0.0, -leading], line);
            text = line;
            line_number += 1;
        }

        if !wanted(operation) {
            continue;
        }
        take(index, State {
            ctm,
            text,
            line,
            font: font.clone(),
            size,
            horizontal_scale,
            ext_gstate: ext_gstate.clone(),
            char_spacing,
            word_spacing,
            rise,
            line_number,
            render_mode,
        });
    }
}

/// The same walk, keeping the font each operator draws in.
pub fn placed(operations: &[Operation]) -> Vec<Placed> {
    let mut drawing = Vec::new();
    walk(operations, Operation::draws_glyphs, |index, state| drawing.push((index, state)));
    drawing
        .into_iter()
        .map(|(index, state)| {
            let at = multiply(state.text, state.ctm);
            // The length of the transformed x-axis: what one unit of text space
            // measures on the page.
            let scale = (at[0] * at[0] + at[1] * at[1]).sqrt();
            // **The glyph's own origin, not the text matrix's.** Per the PDF
            // spec the matrix that actually places a glyph is
            // `[Tfs*Th 0 0 Tfs 0 Trise] * Tm * CTM` — rise is a translation
            // of the *glyph's local* origin, `(0, Trise)` in unscaled text
            // space, applied before `Tm`/`CTM`, not an adjustment to the pen
            // position `Td`/`Tm` leave for what comes after (see `rise`'s own
            // doc on `State` — "leaves the pen exactly where it was"). `at`
            // alone is where text-space `(0, 0)` lands; transforming
            // `(0, rise)` through the same `Tm * CTM` instead adds this.
            // Left out, every run drawn with a non-zero `Ts` (superscript
            // units, footnote marks — ordinary in a datasheet) reports an
            // origin off by roughly the rise itself, which is routinely
            // enough to clear `run_operators`'s own 4pt matching tolerance —
            // reported from use as Edit Object refusing to touch such a run
            // at all ("those words are drawn in a way this cannot follow"),
            // and a latent risk for every other caller of this function that
            // locates a run by its origin: a near-miss under the tolerance
            // could match a neighbouring run instead of refusing outright.
            let (rise_x, rise_y) = (at[2] * state.rise, at[3] * state.rise);
            let axis = if scale > 1e-6 { (at[0] / scale, at[1] / scale) } else { (1.0, 0.0) };
            Placed {
                origin: Origin { operation: index, x: at[4] + rise_x, y: at[5] + rise_y },
                font: state.font,
                size: state.size,
                scale,
                char_spacing: state.char_spacing,
                word_spacing: state.word_spacing,
                line: state.line_number,
                axis,
            }
        })
        .collect()
}

/// One piece of what a show-text operator draws.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Character codes, as bytes — `width` of them to a code.
    Codes(Vec<u8>),
    /// A `TJ` spacing number, in thousandths of the font size.
    Kern(f32),
}

/// What an operator shows, as codes and the spacing between them.
///
/// Literal strings come back with their escapes resolved, so a caller counting
/// codes counts glyphs rather than backslashes.
pub fn pieces(operation: &Operation) -> Vec<Piece> {
    fn string_bytes(object: &Object) -> Option<Vec<u8>> {
        match object {
            Object::LiteralString(raw) => Some(unescape(raw)),
            Object::HexString(raw) => {
                let digits: Vec<u8> = raw.iter().copied().filter(u8::is_ascii_hexdigit).collect();
                Some(
                    digits
                        .chunks(2)
                        .map(|pair| {
                            // An odd trailing digit is padded with zero, as the
                            // specification says.
                            let high = (pair[0] as char).to_digit(16).unwrap_or(0) as u8;
                            let low = pair
                                .get(1)
                                .and_then(|b| (*b as char).to_digit(16))
                                .unwrap_or(0) as u8;
                            high << 4 | low
                        })
                        .collect(),
                )
            }
            _ => None,
        }
    }

    let mut out = Vec::new();
    for operand in &operation.operands {
        match operand {
            Object::Array(items) => {
                for item in items {
                    if let Some(bytes) = string_bytes(item) {
                        out.push(Piece::Codes(bytes));
                    } else if let Some(number) = item.as_f64() {
                        out.push(Piece::Kern(number as f32));
                    }
                }
            }
            other => {
                if let Some(bytes) = string_bytes(other) {
                    out.push(Piece::Codes(bytes));
                }
            }
        }
    }
    out
}

/// A literal string's real bytes, escapes resolved.
fn unescape(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut at = 0usize;
    while at < raw.len() {
        if raw[at] != b'\\' {
            out.push(raw[at]);
            at += 1;
            continue;
        }
        at += 1;
        let Some(next) = raw.get(at) else { break };
        match next {
            b'n' => {
                out.push(b'\n');
                at += 1;
            }
            b'r' => {
                out.push(b'\r');
                at += 1;
            }
            b't' => {
                out.push(b'\t');
                at += 1;
            }
            b'b' => {
                out.push(0x08);
                at += 1;
            }
            b'f' => {
                out.push(0x0C);
                at += 1;
            }
            // A backslash before a newline continues the line and adds nothing.
            b'\n' => at += 1,
            b'\r' => {
                at += 1;
                if raw.get(at) == Some(&b'\n') {
                    at += 1;
                }
            }
            b'0'..=b'7' => {
                let mut value = 0u16;
                let mut digits = 0;
                while digits < 3 && raw.get(at).is_some_and(|b| (b'0'..=b'7').contains(b)) {
                    value = value * 8 + u16::from(raw[at] - b'0');
                    at += 1;
                    digits += 1;
                }
                out.push(value as u8);
            }
            other => {
                out.push(*other);
                at += 1;
            }
        }
    }
    out
}

/// A show-text operator that draws nothing and moves the pen by `advance`
/// points — what stands in for an operator taken out whole when something
/// continues its line.
///
/// A `Tj` removed outright takes its advance with it, and a fragment that
/// shares the text object — `HSI` then ` Lighting`, one operator each — slides
/// left into the gap. This keeps the gap: a `TJ` with only a spacing number,
/// negated, in thousandths of the font size, as the numbers in `without_codes`
/// are. Nothing where the size cannot carry it.
pub fn advance_only(font: &[u8], size: f32, scale: f32, advance: f32) -> Vec<u8> {
    let per_point = size * scale;
    if per_point.abs() <= f32::EPSILON || advance == 0.0 {
        return Vec::new();
    }
    let mut out = b"/".to_vec();
    out.extend_from_slice(font);
    out.extend_from_slice(format!(" {size} Tf [ {} ] TJ", -advance / per_point * 1000.0).as_bytes());
    out
}

/// Rebuild a show-text operator with some of its codes removed.
///
/// # Holding the rest of the line still
///
/// Taking codes out of the middle of a string would slide everything after them
/// to the left. `advance` says how wide the removed run was on the page, in
/// points; a `TJ` number of the same size — negated, in thousandths of the font
/// size — puts the gap back, so what survives stays exactly where it was.
///
/// Codes are re-emitted as a **hex string** whatever they arrived as. It is the
/// one form that carries any byte without an escape to get wrong, and the
/// bytes themselves are unchanged — this re-encodes how they are written, never
/// what they say.
pub fn without_codes(
    operation: &Operation,
    dropped: &[(usize, f32)],
    font: &[u8],
    size: f32,
    scale: f32,
    width: usize,
) -> Vec<u8> {
    let mut kept: Vec<Piece> = Vec::new();
    let mut code = 0usize;
    // How much has been taken out since the last surviving glyph, in points.
    // Flushed as one spacing number **where the gap is**, which is the whole
    // point: put it anywhere else and the surviving text either side moves.
    let mut gap = 0.0f32;

    // A `TJ` number reaches the page as `number/1000 x size x scale`, and is
    // *subtracted* from the horizontal position — so closing a gap of `w`
    // points takes a negative number of `w x 1000 / (size x scale)`.
    let per_point = size * scale;
    let mut flush = |kept: &mut Vec<Piece>, gap: &mut f32| {
        if *gap != 0.0 && per_point.abs() > f32::EPSILON {
            kept.push(Piece::Kern(-*gap / per_point * 1000.0));
        }
        *gap = 0.0;
    };

    // Whether the last glyph seen was one being removed. A spacing number that
    // follows a removed glyph sat *inside* the removed run, and its
    // displacement is already counted — the advance handed in is measured from
    // one glyph's origin to the next, across whatever kerning lay between. Kept
    // as well, it is applied twice and the survivors drift.
    let mut after_dropped = false;

    for piece in pieces(operation) {
        match piece {
            Piece::Kern(number) => {
                if !after_dropped {
                    kept.push(Piece::Kern(number));
                }
            }
            Piece::Codes(bytes) => {
                let mut run: Vec<u8> = Vec::new();
                for chunk in bytes.chunks(width.max(1)) {
                    match dropped.iter().find(|(index, _)| *index == code) {
                        Some((_, advance)) => {
                            after_dropped = true;
                            // Everything before the gap is emitted first, so the
                            // spacing number lands between the two halves.
                            if !run.is_empty() {
                                kept.push(Piece::Codes(std::mem::take(&mut run)));
                            }
                            gap += advance;
                        }
                        None => {
                            after_dropped = false;
                            flush(&mut kept, &mut gap);
                            run.extend_from_slice(chunk);
                        }
                    }
                    code += 1;
                }
                if !run.is_empty() {
                    kept.push(Piece::Codes(run));
                }
            }
        }
    }
    // A gap at the very end needs no number: nothing follows it to be moved.

    if !kept.iter().any(|p| matches!(p, Piece::Codes(bytes) if !bytes.is_empty())) {
        // Nothing survived, so nothing is drawn — and no font is selected for a
        // string that is not there.
        return Vec::new();
    }

    let mut out = Vec::new();
    out.push(b'/');
    out.extend_from_slice(font);
    out.extend_from_slice(format!(" {size} Tf [").as_bytes());
    for piece in &kept {
        match piece {
            Piece::Codes(bytes) => {
                out.push(b'<');
                for byte in bytes {
                    out.extend_from_slice(format!("{byte:02X}").as_bytes());
                }
                out.push(b'>');
            }
            Piece::Kern(number) => out.extend_from_slice(format!(" {number} ").as_bytes()),
        }
    }
    out.extend_from_slice(b"] TJ");
    out
}

/// Rebuild a show-text operator with a stretch of its codes replaced.
///
/// The sibling of [`without_codes`], for changing words rather than removing
/// them. Everything outside `range` keeps its own bytes and its own kerning;
/// only the codes named are swapped for `replacement`.
///
/// No gap is closed here. Removing text leaves a hole that has to be held open
/// or the rest of the line slides; **replacing** it legitimately changes the
/// width, which is what editing a word means.
pub fn replacing_codes(
    operation: &Operation,
    range: std::ops::Range<usize>,
    replacement: &[u8],
    font: &[u8],
    size: f32,
    width: usize,
) -> Vec<u8> {
    replacing_pieces(operation, range, &[Piece::Codes(replacement.to_vec())], font, size, width)
}

/// The spacing a producer put between the glyphs of a line: a `TJ` number after
/// each glyph, and the one after each space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tracking {
    pub glyph: f32,
    pub space: f32,
}

/// The [`Tracking`] a stretch of codes was drawn with, or `None` where it was not
/// spaced out by numbers of its own.
///
/// Two things look like this. A justified or letter-spaced line carries one number
/// after (nearly) every glyph, next to a `Tc` that offsets it:
/// `[<0021>-124<0084>-124 ...] TJ` under `-0.164 Tc`. A producer that opens the gaps
/// between words puts its number after each space instead:
/// `[(V )-113(C)(onstant )-113 ...]`. Either way the numbers sit *inside* the
/// stretch, and retyping it drops every number inside it while `Tc` stays in
/// force: each glyph came out about a point tighter than it was drawn, a space
/// added almost nothing, and the words ran together. Writing the new codes with
/// the same numbers puts the line back.
///
/// What most of the gaps after glyphs carry, and what most of those after spaces
/// carry. A gap with no number carries nothing, and the pair-kerns that sit on top
/// of the tracking are the few that disagree. `spaces[i]` is whether code `i` of
/// the operator is a space. `None` when under three gaps carry a number at all (a
/// word with a pair-kern is not tracked), or neither figure moves anything.
pub fn tracking(
    operation: &Operation,
    range: std::ops::Range<usize>,
    width: usize,
    spaces: &[bool],
) -> Option<Tracking> {
    let after = gaps_after(operation, width);
    // The gaps *inside* the stretch: after every code but its last.
    let inside = after.get(range.start..range.end.saturating_sub(1))?;
    if inside.iter().flatten().count() < 3 {
        return None;
    }
    let (mut after_glyphs, mut after_spaces) = (Vec::new(), Vec::new());
    for (at, number) in inside.iter().enumerate() {
        let class = if spaces.get(range.start + at).copied().unwrap_or(false) {
            &mut after_spaces
        } else {
            &mut after_glyphs
        };
        class.push(number.unwrap_or(0.0));
    }
    // What most of a class carries: its median, if half the class is within a unit.
    fn typical(mut numbers: Vec<f32>) -> Option<f32> {
        numbers.sort_by(|a, b| a.total_cmp(b));
        let median = *numbers.get(numbers.len() / 2)?;
        (numbers.iter().filter(|n| (**n - median).abs() <= 1.0).count() * 2 >= numbers.len())
            .then_some(median)
    }
    // Scattered gaps after glyphs carry nothing; scattered gaps after spaces (a
    // line justified by hand) are given what the glyphs carry.
    let glyph = typical(after_glyphs);
    let space = typical(after_spaces).or(glyph).unwrap_or(0.0);
    let glyph = glyph.unwrap_or(0.0);
    let kept = |n: f32| if n.abs() > 0.5 { n } else { 0.0 };
    let found = Tracking { glyph: kept(glyph), space: kept(space) };
    (found.glyph != 0.0 || found.space != 0.0).then_some(found)
}

/// The `TJ` number straight after each code, if there is one, in the
/// operator's own code order. This is where a table row keeps its columns:
/// the gap that opens "Luminaire name" to ":" is one number after the "e",
/// not a space code, and the median in [`tracking`] must not blur it with
/// the ordinary word spaces.
pub fn gaps_after(operation: &Operation, width: usize) -> Vec<Option<f32>> {
    let mut after: Vec<Option<f32>> = Vec::new();
    for piece in pieces(operation) {
        match piece {
            Piece::Codes(bytes) => after.extend(bytes.chunks(width.max(1)).map(|_| None)),
            Piece::Kern(number) => {
                if let Some(last) = after.last_mut() {
                    *last = Some(last.unwrap_or(0.0) + number);
                }
            }
        }
    }
    after
}

/// `codes` as pieces, the [`Tracking`] after every glyph but the last (the number
/// after the stretch's last glyph is the original's, which the rebuild keeps).
/// `text` is what `codes` spell, a character to a code; where it is not, or there
/// is no tracking, one run of codes as given.
pub fn tracked(codes: &[u8], width: usize, tracking: Option<Tracking>, text: &str) -> Vec<Piece> {
    tracked_with_spaces(codes, width, tracking, &[], text)
}

/// [`tracked`], with each of the old line's spaces carrying **its own** gap,
/// in order. A table row spaces its words unevenly — an ordinary gap between
/// "Luminaire" and "name", a column-wide one before the ":" — and the median
/// in [`tracking`] repeated after every space spread the retyped row across
/// the page (reported from use). Spaces past the end of `space_gaps` fall
/// back to the median, and `tracking`'s glyph gap still applies to glyphs.
pub fn tracked_with_spaces(
    codes: &[u8],
    width: usize,
    tracking: Option<Tracking>,
    space_gaps: &[f32],
    text: &str,
) -> Vec<Piece> {
    let glyphs: Vec<&[u8]> = codes.chunks(width.max(1)).collect();
    let chars: Vec<char> = text.chars().collect();
    if chars.len() != glyphs.len() {
        return vec![Piece::Codes(codes.to_vec())];
    }
    let mut out: Vec<Piece> = Vec::new();
    for (glyph_bytes, number) in glyphs.iter().zip(numbers_after(&chars, tracking, space_gaps)) {
        match out.last_mut() {
            Some(Piece::Codes(bytes)) => bytes.extend_from_slice(glyph_bytes),
            _ => out.push(Piece::Codes(glyph_bytes.to_vec())),
        }
        if number != 0.0 {
            out.push(Piece::Kern(number));
        }
    }
    out
}

/// The spacing number [`tracked_with_spaces`] puts after each of `chars`
/// (0 after the last): the one rule for how retyped words are spaced, so that
/// a line spread to a width afterwards (`Stretch::spread`) is written with
/// exactly the spacing it was measured with. When it was not, a line whose
/// spaces had their own gaps measured 12 pt wider than it was then written,
/// and was spread 12 pt short of its width.
pub fn numbers_after(chars: &[char], tracking: Option<Tracking>, space_gaps: &[f32]) -> Vec<f32> {
    let (glyph, space) = tracking.map_or((0.0, 0.0), |t| (t.glyph, t.space));
    // Only while the new words have no more spaces than the old line: a
    // person who pads a value with typed spaces is not asking for the
    // old line's column gap after each of them.
    let space_gaps: &[f32] =
        if chars.iter().filter(|c| c.is_whitespace()).count() <= space_gaps.len() { space_gaps } else { &[] };
    let mut spaces_seen = 0usize;
    chars
        .iter()
        .enumerate()
        .map(|(at, c)| {
            let number = if c.is_whitespace() {
                let old = space_gaps.get(spaces_seen).copied();
                spaces_seen += 1;
                old.unwrap_or(space)
            } else {
                glyph
            };
            if at + 1 < chars.len() { number } else { 0.0 }
        })
        .collect()
}

/// [`replacing_codes`] with the replacement given as pieces — codes and the
/// spacing numbers between them — rather than as one run of codes: what writes a
/// line whose words are spaced apart to fill a width.
pub fn replacing_pieces(
    operation: &Operation,
    range: std::ops::Range<usize>,
    replacement: &[Piece],
    font: &[u8],
    size: f32,
    width: usize,
) -> Vec<u8> {
    let mut kept: Vec<Piece> = Vec::new();
    let mut code = 0usize;
    let mut put = false;

    for piece in pieces(operation) {
        match piece {
            // Kerning inside the replaced stretch goes with it; the new text
            // brings its own spacing.
            Piece::Kern(number) => {
                if !(code > range.start && code < range.end) {
                    kept.push(Piece::Kern(number));
                }
            }
            Piece::Codes(bytes) => {
                let mut run: Vec<u8> = Vec::new();
                for chunk in bytes.chunks(width.max(1)) {
                    if range.contains(&code) {
                        if !run.is_empty() {
                            kept.push(Piece::Codes(std::mem::take(&mut run)));
                        }
                        if !put {
                            kept.extend(replacement.iter().cloned());
                            put = true;
                        }
                    } else {
                        run.extend_from_slice(chunk);
                    }
                    code += 1;
                }
                if !run.is_empty() {
                    kept.push(Piece::Codes(run));
                }
            }
        }
    }
    if !put {
        kept.extend(replacement.iter().cloned());
    }

    let mut out = Vec::new();
    out.push(b'/');
    out.extend_from_slice(font);
    out.extend_from_slice(format!(" {size} Tf [").as_bytes());
    for piece in &kept {
        match piece {
            Piece::Codes(bytes) => {
                out.push(b'<');
                for byte in bytes {
                    out.extend_from_slice(format!("{byte:02X}").as_bytes());
                }
                out.push(b'>');
            }
            Piece::Kern(number) => out.extend_from_slice(format!(" {number} ").as_bytes()),
        }
    }
    out.extend_from_slice(b"] TJ");
    out
}

/// What a show-text operator draws, as its codes with the spacing number after
/// each — the form a stretch of it can be taken from and shown again in.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Coded {
    /// A spacing number before the first code.
    pub leading: Option<f32>,
    /// Each code's bytes, and the spacing numbers that followed it, summed.
    pub codes: Vec<(Vec<u8>, Option<f32>)>,
}

/// `operation`'s codes, `width` bytes to a code, each with the spacing after it.
pub fn coded(operation: &Operation, width: usize) -> Coded {
    let mut out = Coded::default();
    for piece in pieces(operation) {
        match piece {
            Piece::Codes(bytes) => out.codes.extend(bytes.chunks(width.max(1)).map(|chunk| (chunk.to_vec(), None))),
            Piece::Kern(number) => match out.codes.last_mut() {
                Some((_, after)) => *after = Some(after.unwrap_or(0.0) + number),
                None => out.leading = Some(out.leading.unwrap_or(0.0) + number),
            },
        }
    }
    out
}

impl Coded {
    /// The codes in `range` as they were drawn: each with the spacing number
    /// that followed it, so the pen moves exactly as it did. Not the number
    /// before the first code of the operator, which is [`Self::leading`].
    pub fn pieces(&self, range: std::ops::Range<usize>) -> Vec<Piece> {
        let end = range.end.min(self.codes.len());
        let start = range.start.min(end);
        let mut out: Vec<Piece> = Vec::new();
        for (bytes, after) in &self.codes[start..end] {
            match out.last_mut() {
                Some(Piece::Codes(run)) => run.extend_from_slice(bytes),
                _ => out.push(Piece::Codes(bytes.clone())),
            }
            if let Some(number) = after {
                out.push(Piece::Kern(*number));
            }
        }
        out
    }
}

/// `pieces` shown: one `[…] TJ`, codes as hex strings and spacing numbers
/// between them.
pub fn show_pieces(pieces: &[Piece]) -> Vec<u8> {
    let mut out = vec![b'['];
    for piece in pieces {
        match piece {
            Piece::Codes(bytes) => {
                out.push(b'<');
                for byte in bytes {
                    out.extend_from_slice(format!("{byte:02X}").as_bytes());
                }
                out.push(b'>');
            }
            Piece::Kern(number) => out.extend_from_slice(format!(" {number} ").as_bytes()),
        }
    }
    out.extend_from_slice(b"] TJ");
    out
}

/// Cut some operations out, copying every other byte through unchanged.
///
/// **The point of the whole module.** What is left is not re-emitted: the bytes
/// between the cuts are the bytes that were there, so the surviving text draws
/// exactly as it drew before.
pub fn remove(bytes: &[u8], operations: &[&Operation]) -> Vec<u8> {
    let edits: Vec<(std::ops::Range<usize>, Vec<u8>)> =
        operations.iter().map(|o| (o.span.clone(), Vec::new())).collect();
    splice(bytes, &edits)
}

/// Swap some spans for new bytes, copying every other byte through unchanged.
///
/// The general form of [`remove`] — an empty replacement is a cut. What is not
/// named here is not touched, which is the guarantee the whole module rests on.
pub fn splice(bytes: &[u8], edits: &[(std::ops::Range<usize>, Vec<u8>)]) -> Vec<u8> {
    let mut edits: Vec<&(std::ops::Range<usize>, Vec<u8>)> = edits.iter().collect();
    edits.sort_by_key(|(span, _)| span.start);

    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0usize;
    for (span, replacement) in edits {
        if span.start < at {
            // Overlapping spans would rewrite the same bytes twice and corrupt
            // what follows. Skipped rather than trusted.
            continue;
        }
        out.extend_from_slice(&bytes[at..span.start]);
        // Newlines around it, so what is put in — or the join left by taking
        // something out — cannot fuse with a neighbouring token.
        out.push(b'\n');
        out.extend_from_slice(replacement);
        out.push(b'\n');
        at = span.end;
    }
    out.extend_from_slice(&bytes[at..]);
    out
}

/// Whether any stream in a file's `bytes` that could be a page's own content
/// says `needle`. `false` is a promise; `true` is only a maybe, and is the
/// answer whenever the file cannot be read well enough to tell.
///
/// Read front to back, not through the cross-reference table, which may be a
/// stream this crate does not read: every stream object is decoded with
/// [`decode`], unless its dictionary says it is something a page's content
/// cannot be — anything with a `/Type` or `/Subtype` (images, forms, fonts,
/// object streams) or a font's `/Length1`. A stream that does not decode, an
/// object that does not read, an `endstream` that cannot be found and an
/// encrypted file (`/Encrypt`) are all maybes.
pub fn may_name(bytes: &[u8], needle: &[u8]) -> bool {
    let find = |hay: &[u8], what: &[u8]| hay.windows(what.len()).position(|w| w == what);
    // A stream with no filter, and an encrypted file, are read as they lie.
    if find(bytes, needle).is_some() || find(bytes, b"/Encrypt").is_some() {
        return true;
    }
    let mut at = 0;
    while let Some(found) = find(&bytes[at..], b"obj") {
        let start = at + found;
        at = start + 3;
        // `12 0 obj`, not `endobj` or a word that happens to hold the letters.
        if !matches!(start.checked_sub(1).map(|i| bytes[i]), Some(b' ' | b'\t' | b'\r' | b'\n' | b'\0' | b'\x0c')) {
            continue;
        }
        let mut lexer = Lexer::new(bytes, at);
        let (dict, data) = match lexer.object() {
            Ok(Object::Stream(dict, data)) => (dict, data),
            Ok(_) => continue,
            // An indirect `/Length`, which the lexer does not follow: it stops
            // just past `stream`. The dictionary again without it, and the
            // data up to `endstream`.
            Err(PdfError::Unsupported(_)) => {
                let data = lexer.at;
                let Some(keyword) = bytes[..data].windows(6).rposition(|w| w == b"stream") else { return true };
                let Ok(Object::Dict(dict)) = Lexer::new(&bytes[..keyword], at).object() else { return true };
                let Some(length) = find(&bytes[data..], b"endstream") else { return true };
                (dict, data..data + length)
            }
            Err(_) => return true,
        };
        at = data.end;
        let not_content = [&b"Type"[..], b"Subtype", b"Length1"].iter().any(|key| dict.get(key).is_some());
        if not_content || dict.get(b"Filter").is_none() {
            continue;
        }
        match decode(&dict, &bytes[data]) {
            Some(content) if find(&content, needle).is_none() => {}
            _ => return true,
        }
    }
    false
}

/// Decode a stream, whatever it says it is encoded with — as long as every
/// filter on it is one this reads.
///
/// `FlateDecode` and `LZWDecode`, each with or without a predictor;
/// `ASCIIHexDecode`, `ASCII85Decode` and `RunLengthDecode`; and any chain of
/// them, applied in the order the `/Filter` array gives, with `/DecodeParms`
/// beside it — one dictionary, or an array with an entry (or `null`) per
/// filter. Anything else — an image encoding, a filter this does not know —
/// comes back as `None` rather than as a guess, and the caller leaves that
/// page alone.
pub fn decode(dict: &super::Dict, raw: &[u8]) -> Option<Vec<u8>> {
    let filters: Vec<Vec<u8>> = match dict.get(b"Filter") {
        None => Vec::new(),
        Some(Object::Name(name)) => vec![name.clone()],
        Some(Object::Array(items)) => items
            .iter()
            .map(|item| match item {
                Object::Name(name) => Some(name.clone()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    if filters.len() > MAX_FILTER_CHAIN {
        return None;
    }
    let parms: Vec<Option<super::Dict>> = match dict.get(b"DecodeParms") {
        None | Some(Object::Null) => vec![None; filters.len()],
        Some(Object::Dict(d)) => {
            // One dictionary is the one-filter form; beside several filters
            // it is not well formed, and is not guessed at.
            if filters.len() != 1 {
                return None;
            }
            vec![Some(d.clone())]
        }
        Some(Object::Array(items)) => {
            let mut out: Vec<Option<super::Dict>> = items
                .iter()
                .map(|item| match item {
                    Object::Dict(d) => Some(Some(d.clone())),
                    Object::Null => Some(None),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            out.resize(filters.len(), None);
            out
        }
        _ => return None,
    };

    let mut data = raw.to_vec();
    for (filter, parm) in filters.iter().zip(parms) {
        data = apply_filter(filter, parm.as_ref(), &data)?;
        // Bounded at every stage. Deflate manages about a thousand to one on
        // the right input, so a megabyte of stream became a gigabyte of
        // content on the first edit; fonts and `/ToUnicode` come through
        // here too. Found by audit. Over the limit reads as "cannot decode",
        // and the caller leaves the page alone — the same as for a filter it
        // does not know.
        if data.len() as u64 > INFLATED_LIMIT {
            return None;
        }
    }
    Some(data)
}

/// One filter undone, with its own parameters.
fn apply_filter(filter: &[u8], parms: Option<&super::Dict>, data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;

    // A predictor rides on the two compressing filters, and changes the
    // bytes after decompression: undone after, or refused where its
    // parameters are ones this does not read.
    let predictor = parms.map(Predictor::from).unwrap_or_default();
    match filter {
        b"FlateDecode" | b"Fl" => {
            if !predictor.readable() {
                return None;
            }
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(data)
                .take(INFLATED_LIMIT + 1)
                .read_to_end(&mut out)
                .ok()?;
            if out.len() as u64 > INFLATED_LIMIT {
                return None;
            }
            predictor.undo(out)
        }
        b"LZWDecode" | b"LZW" => {
            if !predictor.readable() {
                return None;
            }
            // `/EarlyChange`: whether the code width grows one code before
            // it has to, which is what every writer since TIFF does and the
            // default.
            let early = parms
                .and_then(|p| p.get(b"EarlyChange"))
                .and_then(Object::as_f64)
                .map(|n| n != 0.0)
                .unwrap_or(true);
            predictor.undo(lzw_decode(data, early, INFLATED_LIMIT)?)
        }
        b"ASCIIHexDecode" | b"AHx" => ascii_hex_decode(data),
        b"ASCII85Decode" | b"A85" => ascii_85_decode(data),
        b"RunLengthDecode" | b"RL" => run_length_decode(data, INFLATED_LIMIT),
        _ => None,
    }
}

/// Pairs of hex digits, whitespace between them ignored, `>` ending the
/// data, a lone final digit read as if followed by a zero.
fn ascii_hex_decode(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high: Option<u8> = None;
    for &byte in data {
        if byte == b'>' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let digit = (byte as char).to_digit(16)? as u8;
        match high.take() {
            None => high = Some(digit),
            Some(h) => out.push(h << 4 | digit),
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
    Some(out)
}

/// Groups of five characters `!` to `u` for four bytes, `z` for four zero
/// bytes, `~>` ending the data, whitespace ignored, an optional `<~` in
/// front, and a short final group padded the way the writer dropped it.
fn ascii_85_decode(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 4 / 5);
    let mut group: Vec<u8> = Vec::with_capacity(5);
    let mut at = 0usize;
    if data.starts_with(b"<~") {
        at = 2;
    }
    let flush = |group: &mut Vec<u8>, out: &mut Vec<u8>| -> Option<()> {
        if group.is_empty() {
            return Some(());
        }
        if group.len() == 1 {
            return None;
        }
        let short = 5 - group.len();
        let mut value: u32 = 0;
        for i in 0..5 {
            let digit = group.get(i).map(|c| (c - b'!') as u32).unwrap_or(84);
            value = value.checked_mul(85)?.checked_add(digit)?;
        }
        let bytes = value.to_be_bytes();
        out.extend_from_slice(&bytes[..4 - short]);
        group.clear();
        Some(())
    };
    while at < data.len() {
        let byte = data[at];
        at += 1;
        match byte {
            b'~' => break,
            b'z' if group.is_empty() => out.extend_from_slice(&[0, 0, 0, 0]),
            b'!'..=b'u' => {
                group.push(byte);
                if group.len() == 5 {
                    flush(&mut group, &mut out)?;
                }
            }
            b if b.is_ascii_whitespace() => {}
            _ => return None,
        }
    }
    flush(&mut group, &mut out)?;
    Some(out)
}

/// A length byte and what follows it: 0 to 127 copies that many plus one
/// bytes, 129 to 255 repeats the next byte 257 minus that many times, 128
/// ends the data.
fn run_length_decode(data: &[u8], limit: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        let length = data[at] as usize;
        at += 1;
        match length {
            128 => break,
            0..=127 => {
                let end = at + length + 1;
                out.extend_from_slice(data.get(at..end)?);
                at = end;
            }
            _ => {
                let byte = *data.get(at)?;
                at += 1;
                out.extend(std::iter::repeat_n(byte, 257 - length));
            }
        }
        if out.len() as u64 > limit {
            return None;
        }
    }
    Some(out)
}

/// A predictor from a stream's `/DecodeParms`: the transform a writer applied
/// to the bytes before deflating them, to make them deflate better, which a
/// reader undoes after inflating.
///
/// Two families. The PNG predictors (10 to 15) put a filter-type byte in front
/// of every row and filter each row against itself and the row above, exactly
/// as PNG does — 15 means each row says which. The TIFF predictor (2) is
/// horizontal differencing: each sample is stored as the difference from the
/// one before it in the row. 1 is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Predictor {
    kind: u32,
    colors: u32,
    bits_per_component: u32,
    columns: u32,
}

impl Default for Predictor {
    fn default() -> Self {
        Predictor { kind: 1, colors: 1, bits_per_component: 8, columns: 1 }
    }
}

impl From<&super::Dict> for Predictor {
    fn from(parms: &super::Dict) -> Self {
        let number = |key: &[u8], fallback: u32| -> u32 {
            parms
                .get(key)
                .and_then(Object::as_f64)
                .filter(|n| *n >= 0.0)
                .map(|n| n as u32)
                .unwrap_or(fallback)
        };
        Predictor {
            kind: number(b"Predictor", 1),
            colors: number(b"Colors", 1),
            bits_per_component: number(b"BitsPerComponent", 8),
            columns: number(b"Columns", 1),
        }
    }
}

impl Predictor {
    /// Whether this is a predictor the reader undoes: none, TIFF at eight bits
    /// a sample, or any PNG one — with parameters that describe a row.
    fn readable(&self) -> bool {
        let sane = (1..=64).contains(&self.colors)
            && matches!(self.bits_per_component, 1 | 2 | 4 | 8 | 16)
            && (1..=1 << 20).contains(&self.columns);
        match self.kind {
            1 => true,
            2 => sane && self.bits_per_component == 8,
            10..=15 => sane,
            _ => false,
        }
    }

    /// Bytes in one row of samples.
    fn row_length(&self) -> usize {
        let bits = self.columns as usize * self.colors as usize * self.bits_per_component as usize;
        bits.div_ceil(8)
    }

    /// Bytes in one pixel, rounded up — what the PNG filters look back by.
    fn bytes_per_pixel(&self) -> usize {
        (self.colors as usize * self.bits_per_component as usize).div_ceil(8).max(1)
    }

    /// The data as it was before the predictor was applied.
    fn undo(&self, data: Vec<u8>) -> Option<Vec<u8>> {
        match self.kind {
            1 => Some(data),
            2 => Some(self.undo_tiff(data)),
            10..=15 => self.undo_png(&data),
            _ => None,
        }
    }

    fn undo_tiff(&self, mut data: Vec<u8>) -> Vec<u8> {
        let row = self.row_length().max(1);
        let colors = self.colors as usize;
        for line in data.chunks_mut(row) {
            for i in colors..line.len() {
                line[i] = line[i].wrapping_add(line[i - colors]);
            }
        }
        data
    }

    fn undo_png(&self, data: &[u8]) -> Option<Vec<u8>> {
        let row = self.row_length();
        let bpp = self.bytes_per_pixel();
        let mut out = Vec::with_capacity(data.len());
        let mut previous = vec![0u8; row];
        // Each stored row is a filter byte and then the row; a short last row
        // is what a writer that padded nothing leaves, and is taken as far as
        // it goes.
        for stored in data.chunks(row + 1) {
            let (Some(&filter), line) = (stored.first(), &stored[1.min(stored.len())..]) else {
                break;
            };
            let mut current = line.to_vec();
            for i in 0..current.len() {
                let left = if i >= bpp { current[i - bpp] } else { 0 };
                let up = previous.get(i).copied().unwrap_or(0);
                let upper_left = if i >= bpp { previous.get(i - bpp).copied().unwrap_or(0) } else { 0 };
                let add = match filter {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => ((left as u16 + up as u16) / 2) as u8,
                    4 => paeth(left, up, upper_left),
                    // A filter type PNG does not define: the row is not one
                    // this can read, and guessing at it is not reading it.
                    _ => return None,
                };
                current[i] = current[i].wrapping_add(add);
            }
            out.extend_from_slice(&current);
            if current.len() == row {
                previous = current;
            } else {
                previous.clear();
                previous.extend_from_slice(&current);
                previous.resize(row, 0);
            }
        }
        Some(out)
    }
}

/// PNG's Paeth predictor: whichever of left, up and upper-left is nearest the
/// linear estimate `left + up - upper_left`.
fn paeth(left: u8, up: u8, upper_left: u8) -> u8 {
    let p = left as i16 + up as i16 - upper_left as i16;
    let (pa, pb, pc) = ((p - left as i16).abs(), (p - up as i16).abs(), (p - upper_left as i16).abs());
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        upper_left
    }
}

/// Undo LZW as PDF writes it: codes of 9 to 12 bits, most significant bit
/// first, 256 clearing the table and 257 ending the data.
///
/// The table starts as the 256 single bytes; every code after the first
/// adds an entry — the previous string plus the first byte of this one —
/// and the code width grows as the table does, one code early when
/// `early_change` says so (the default, and what every writer since TIFF
/// does). A code the table does not have yet is the one being added: the
/// previous string plus its own first byte. Anything else is not LZW, and
/// comes back as `None`. Bounded like inflation, for the same reason.
fn lzw_decode(data: &[u8], early_change: bool, limit: u64) -> Option<Vec<u8>> {
    const CLEAR: usize = 256;
    const END: usize = 257;
    let fresh = || -> Vec<Vec<u8>> {
        let mut table: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
        table.push(Vec::new()); // 256, never read
        table.push(Vec::new()); // 257, never read
        table
    };
    let mut table = fresh();
    let mut width = 9usize;
    let mut previous: Option<Vec<u8>> = None;
    let mut out = Vec::new();

    // A bit reader over the data, most significant bit first.
    let mut bit = 0usize;
    let total = data.len() * 8;
    let mut read = |width: usize| -> Option<usize> {
        if bit + width > total {
            return None;
        }
        let mut code = 0usize;
        for _ in 0..width {
            let byte = data[bit / 8];
            let one = (byte >> (7 - (bit % 8))) & 1;
            code = (code << 1) | one as usize;
            bit += 1;
        }
        Some(code)
    };

    loop {
        // Data that simply ends is taken as ended: writers omit the end code.
        let Some(code) = read(width) else { break };
        match code {
            CLEAR => {
                table = fresh();
                width = 9;
                previous = None;
            }
            END => break,
            _ => {
                let entry = if code < table.len() {
                    table[code].clone()
                } else if code == table.len() {
                    // The code being defined by this very step.
                    let mut entry = previous.clone()?;
                    let first = *entry.first()?;
                    entry.push(first);
                    entry
                } else {
                    return None;
                };
                out.extend_from_slice(&entry);
                if out.len() as u64 > limit {
                    return None;
                }
                if let Some(mut previous) = previous.take() {
                    previous.push(entry[0]);
                    if table.len() < 4096 {
                        table.push(previous);
                    }
                }
                previous = Some(entry);
                // **The decoder's table is one entry behind the writer's**:
                // the writer added an entry when it emitted this code, and
                // this side adds it on reading the next. So the width grows
                // when the writer's next code — this table's length plus
                // one — reaches the limit, one code early when the writer
                // did that too. Checked against PDFium's reading of a file
                // written by that rule.
                let writers_next = table.len() + 1 + usize::from(early_change);
                if writers_next >= 1 << width && width < 12 {
                    width += 1;
                }
            }
        }
    }
    Some(out)
}

/// The most a single stream is allowed to inflate to.
///
/// No real content stream, font or CMap comes near it; a hostile one is
/// stopped a long way short of the memory it was aiming for.
pub const INFLATED_LIMIT: u64 = 128 * 1024 * 1024;

/// The longest `/Filter` chain this will run.
///
/// Every stage is capped at [`INFLATED_LIMIT`] on its own, but that bounds
/// one hop, not the chain — a `/Filter` array can name as many stages as an
/// attacker likes, and one deflated-inside-deflated-inside-deflated stream
/// pays out close to the limit at every single one, for a total cost of
/// stages × the limit from a small file. No real document nests more than a
/// couple of filters; eight is generous headroom. Found by audit.
pub const MAX_FILTER_CHAIN: usize = 8;

/// What one thread deflates at a time in [`encode_in_pieces`].
const ENCODED_AT_ONCE: usize = 4 << 20;

/// [`encode`] of a large stream on every core: a drawing's page is 68 MB and took a second for
/// every edit. Each piece is deflated by itself up to a byte boundary, which is what lets them
/// be laid end to end as one ordinary zlib stream.
fn encode_in_pieces(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let pieces: Vec<&[u8]> = data.chunks(ENCODED_AT_ONCE).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done: Vec<std::sync::OnceLock<std::io::Result<Vec<u8>>>> = pieces.iter().map(|_| Default::default()).collect();
    // The compressor itself and not flate2's writer: that one gives a flush a small buffer and
    // does not ask again for what did not fit, so with zlib-rs (which the desktop app builds
    // with) a piece could end between two bytes and the whole stream was unreadable.
    let deflate = |at: usize| -> std::io::Result<Vec<u8>> {
        let (mut left, last) = (pieces[at], at + 1 == pieces.len());
        let flush = if last { flate2::FlushCompress::Finish } else { flate2::FlushCompress::Sync };
        let mut packer = flate2::Compress::new(flate2::Compression::default(), false);
        let mut out = Vec::with_capacity(left.len() / 4 + 1024);
        loop {
            let before = packer.total_in();
            let status = packer.compress_vec(left, &mut out, flush)?;
            left = &left[(packer.total_in() - before) as usize..];
            // Room left over is how it says that everything is out.
            let all_out = out.len() < out.capacity();
            if status == flate2::Status::StreamEnd || (!last && left.is_empty() && all_out) {
                return Ok(out);
            }
            out.reserve(out.capacity().max(1024));
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()).min(8) {
            scope.spawn(|| loop {
                let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if at >= pieces.len() {
                    return;
                }
                let _ = done[at].set(deflate(at));
            });
        }
    });
    let mut out = vec![0x78, 0x9C];
    for piece in done {
        out.extend(piece.into_inner().expect("every piece was taken")?);
    }
    // Adler-32, as zlib ends with; 5552 bytes are what the sums hold before they must be reduced.
    let (mut a, mut b) = (1u32, 0u32);
    for run in data.chunks(5552) {
        for byte in run {
            a += u32::from(*byte);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    out.extend((b << 16 | a).to_be_bytes());
    Ok(out)
}

/// Deflate a stream back, at the default level.
pub fn encode(data: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write;

    if data.len() >= 2 * ENCODED_AT_ONCE {
        return encode_in_pieces(data)
            .map_err(|e| PdfError::Pdfium(format!("the content stream could not be written: {e}")));
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(data)
        .and_then(|()| encoder.finish())
        .map_err(|e| PdfError::Pdfium(format!("the content stream could not be written: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_stream_deflated_in_pieces_is_one_stream() {
        let data: Vec<u8> = (0..1_300_000u32).flat_map(|n| format!("{} w\n", n * 7919 % 100_003).into_bytes()).collect();
        assert!(data.len() >= 2 * ENCODED_AT_ONCE);
        let packed = encode(&data).expect("encode");
        let mut back = Vec::new();
        // Refuses a wrong checksum.
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&packed[..]), &mut back).expect("inflate");
        assert!(back == data);
    }

    /// The two short reads keep what they say they do, in the same places.
    #[test]
    fn the_reads_for_words_and_for_objects_are_parse_with_the_paths_left_out() {
        let page = b"q 1 0 0 1 5 5 cm 0 w 1 2 m 3 4 l S 0 0 9 9 re f BT /F1 12 Tf (a) Tj ET Q 5 5 m 6 6 7 7 8 8 c h B*";
        let all = parse(page).expect("parse");
        let objects = parse_for_objects(page).expect("objects");
        assert_eq!(objects.len(), all.len());
        for (short, whole) in objects.iter().zip(&all) {
            assert_eq!((&short.operator, &short.span), (&whole.operator, &whole.span));
            assert!(short.operands == whole.operands || short.operands.is_empty());
        }
        let names: Vec<_> = parse_for_words(page).expect("words").into_iter().map(|o| String::from_utf8(o.operator).unwrap()).collect();
        assert_eq!(names, ["q", "cm", "BT", "Tf", "Tj", "ET", "Q"]);
    }

    /// A question about a few operators gets what reading them all would have found, and
    /// everything the operations leave between them.
    #[test]
    fn parse_only_finds_what_parse_does() {
        let page = b"q 1 0 0 1 5 5 cm /GS0 gs % a (comment\n0 w 1 2 m 3 4 l S BT /F1 12 Tf [(a) -20 <41>] TJ (b \\) c) ' ET \
            /P <</MCID 0>> BDC true /X1 Do EMC BI /CS /CS1 /W 1 ID \x00EIx EI /Pat scn Q";
        let all = parse(page).expect("parse");
        let (every, between) = parse_only(page, |_| true).expect("parse_only");
        assert_eq!(every, all);
        assert_eq!(between.iter().map(|r| &page[r.clone()][..2]).collect::<Vec<_>>(), [b"BI"]);
        let few = |o: &[u8]| matches!(o, b"Tf" | b"TJ" | b"Do" | b"scn");
        let (some, _) = parse_only(page, few).expect("parse_only");
        assert_eq!(some, all.into_iter().filter(|o| few(&o.operator)).collect::<Vec<_>>());
        assert_eq!(some.len(), 4);

        assert_eq!(parse_only(b"q 5 /X", |_| true).expect("operands left over").1, [2..6]);
        for broken in [&b"q ] Q"[..], b"(never closes", b"BI /W 1 ID abc"] {
            assert!(parse(broken).is_err() && parse_only(broken, |_| false).is_err());
        }
    }

    /// `may_name` finds a name in compressed page content, promises its
    /// absence only when every content stream was read, and passes over what
    /// cannot be page content.
    #[test]
    fn may_name_reads_compressed_content_and_is_a_maybe_when_it_cannot() {
        use std::io::Write;
        let deflate = |data: &[u8]| {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(data).expect("deflate");
            z.finish().expect("deflate")
        };
        // `/Length` written as a number, as PDFium does, or as a reference.
        let object = |number: u32, dict: &str, data: &[u8]| {
            let length = if dict.contains("/Length") { String::new() } else { format!("/Length {}", data.len()) };
            let mut out = format!("{number} 0 obj\n<<{dict}{length}>>stream\r\n").into_bytes();
            out.extend_from_slice(data);
            out.extend_from_slice(b"\r\nendstream\nendobj\n");
            out
        };
        let file = |objects: &[Vec<u8>]| {
            let mut out = b"%PDF-1.7\n1 0 obj\n<</Type/Catalog>>\nendobj\n".to_vec();
            objects.iter().for_each(|o| out.extend_from_slice(o));
            out.extend_from_slice(b"trailer\n<</Root 1 0 R>>\n%%EOF\n");
            out
        };
        // Long enough to be compressed rather than stored, so the name is not
        // in the file as it lies.
        let marked = deflate(&b"BT /PagifyText <</id 3>> BDC (Hi) Tj EMC ET\n".repeat(40));
        let plain = deflate(&b"0 0 m 100 100 l S\n".repeat(40));
        let with_mark = file(&[object(2, "/Filter/FlateDecode", &marked)]);
        assert!(!with_mark.windows(10).any(|w| w == b"PagifyText"), "the sample was stored, not compressed");

        assert!(may_name(&with_mark, b"PagifyText"), "missed in compressed content");
        assert!(
            may_name(&file(&[object(2, "/Filter/FlateDecode/Length 5 0 R", &marked)]), b"PagifyText"),
            "missed behind an indirect /Length"
        );
        assert!(!may_name(&file(&[object(2, "/Filter/FlateDecode", &plain)]), b"PagifyText"), "a file without it was a maybe");
        assert!(
            !may_name(&file(&[object(2, "/Filter/FlateDecode", &plain), object(3, "/Subtype/Image/Filter/FlateDecode", &marked)]), b"PagifyText"),
            "an image was read as page content"
        );
        assert!(may_name(&file(&[object(2, "/Filter/DCTDecode", &plain)]), b"PagifyText"), "a stream it cannot read was a promise");
        let mut unended = file(&[object(2, "/Filter/FlateDecode", &plain)]);
        unended.extend_from_slice(b"4 0 obj\n<</Filter/FlateDecode>>\nstream\n");
        assert!(may_name(&unended, b"PagifyText"), "a stream with no end was a promise");
        let mut encrypted = file(&[object(2, "/Filter/FlateDecode", &plain)]);
        encrypted.extend_from_slice(b"trailer\n<</Encrypt 9 0 R>>\n");
        assert!(may_name(&encrypted, b"PagifyText"), "an encrypted file was a promise");
    }

    /// The ASCII filters and run-length, each against a value worked out by
    /// hand, and a chain of three with parameters beside the one that takes
    /// them.
    #[test]
    fn the_ascii_and_run_length_filters_and_a_chain_of_them_are_undone() {
        let mut dict = super::super::Dict(Vec::new());

        // Hex: whitespace ignored, `>` ends it, an odd digit is padded.
        dict.set(b"Filter", Object::Name(b"ASCIIHexDecode".to_vec()));
        assert_eq!(decode(&dict, b"48 65\n6C6c 6F7>rubbish").as_deref(), Some(&b"Hello\x70"[..]));
        assert!(decode(&dict, b"4G").is_none(), "not hex was decoded");

        // Base 85: the well-known encoding of "Hello, World", `z`, a short
        // final group, and the optional `<~`.
        dict.set(b"Filter", Object::Name(b"ASCII85Decode".to_vec()));
        assert_eq!(decode(&dict, b"87cURD_*#4DfTZ)~>").as_deref(), Some(&b"Hello, World"[..]));
        assert_eq!(decode(&dict, b"<~z87cURD]i,\"Ebo80~>").as_deref(), Some(&b"\0\0\0\0Hello World!"[..]));
        assert_eq!(decode(&dict, b"87cURDZ~>").as_deref(), Some(&b"Hello"[..]));
        assert!(decode(&dict, b"87cURDZv~>").is_none(), "a character past `u` was accepted");

        // Run length: a literal run, a repeat, and the end.
        dict.set(b"Filter", Object::Name(b"RunLengthDecode".to_vec()));
        assert_eq!(
            decode(&dict, &[2, b'a', b'b', b'c', 254, b'x', 128, 0, b'?']).as_deref(),
            Some(&b"abcxxx"[..])
        );

        // A chain: deflate, then run-length, then hex — undone in the order
        // given, the deflate stage's predictor beside it and nothing for the
        // others.
        use std::io::Write;
        let plain = b"BT /F1 12 Tf (chained) Tj ET".to_vec();
        let mut predicted = Vec::new();
        for byte in &plain {
            predicted.push(0u8); // filter type None, one column
            predicted.push(*byte);
        }
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&predicted).expect("deflate");
        let deflated = encoder.finish().expect("deflate");
        let mut run_length = Vec::new();
        for chunk in deflated.chunks(100) {
            run_length.push((chunk.len() - 1) as u8);
            run_length.extend_from_slice(chunk);
        }
        run_length.push(128);
        let hex: Vec<u8> = run_length.iter().map(|b| format!("{b:02X}")).collect::<String>().into_bytes();

        let mut parms = super::super::Dict(Vec::new());
        parms.set(b"Predictor", Object::Number(b"12".to_vec()));
        parms.set(b"Columns", Object::Number(b"1".to_vec()));
        dict.set(
            b"Filter",
            Object::Array(vec![
                Object::Name(b"ASCIIHexDecode".to_vec()),
                Object::Name(b"RunLengthDecode".to_vec()),
                Object::Name(b"FlateDecode".to_vec()),
            ]),
        );
        dict.set(b"DecodeParms", Object::Array(vec![Object::Null, Object::Null, Object::Dict(parms)]));
        assert_eq!(decode(&dict, &hex).as_deref(), Some(plain.as_slice()));

        // A filter this does not know anywhere in the chain refuses the lot.
        dict.set(
            b"Filter",
            Object::Array(vec![Object::Name(b"ASCIIHexDecode".to_vec()), Object::Name(b"DCTDecode".to_vec())]),
        );
        dict.remove(b"DecodeParms");
        assert!(decode(&dict, &hex).is_none());
    }

    /// `RunLengthDecode`, nested `stages` deep: applying it once peels off
    /// the outermost layer and reveals the encoding one layer in, so a chain
    /// of exactly `stages` copies of the filter decodes it all the way down
    /// to `payload`.
    fn nested_run_length(stages: usize, payload: u8) -> Vec<u8> {
        let mut bytes = vec![payload];
        for _ in 0..stages {
            let len = (bytes.len() - 1) as u8;
            let mut next = vec![len];
            next.extend_from_slice(&bytes);
            bytes = next;
        }
        bytes
    }

    /// **A `/Filter` chain longer than this refuses outright.** Each stage is
    /// bounded to [`INFLATED_LIMIT`] on its own, but that bounds one hop, not
    /// the chain — an attacker naming enough stages pays out close to the
    /// limit at every one of them, for a cost of stages × the limit from a
    /// tiny file. Found by audit.
    #[test]
    fn a_filter_chain_longer_than_the_cap_is_refused() {
        let mut dict = super::super::Dict(Vec::new());
        let chain_of = |n: usize| {
            Object::Array(std::iter::repeat(Object::Name(b"RunLengthDecode".to_vec())).take(n).collect())
        };

        // At the cap, a chain this deep is ordinary, if pointless — it still
        // decodes all the way through.
        dict.set(b"Filter", chain_of(MAX_FILTER_CHAIN));
        let at_cap = nested_run_length(MAX_FILTER_CHAIN, 0x41);
        assert_eq!(
            decode(&dict, &at_cap).as_deref(),
            Some(&[0x41][..]),
            "a chain at the cap was refused"
        );

        // One filter past it refuses outright, even though the same nested
        // encoding one layer deeper is just as decodable — the cap is on the
        // chain's length, not on whether the chain would have worked.
        let over = MAX_FILTER_CHAIN + 1;
        dict.set(b"Filter", chain_of(over));
        let past_cap = nested_run_length(over, 0x41);
        assert!(decode(&dict, &past_cap).is_none(), "a chain past the cap was decoded anyway");
    }

    /// **The specification's own example** (ISO 32000, 7.4.4.2): the input
    /// `45 45 45 45 45 65 45 45 45 66` is written as the codes
    /// `256 45 258 258 65 259 66 257`, which pack to `80 0B 60 50 22 0C 0C
    /// 85 01`.
    #[test]
    fn lzw_decodes_the_specifications_example() {
        let encoded = [0x80u8, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        let mut dict = super::super::Dict(Vec::new());
        dict.set(b"Filter", Object::Name(b"LZWDecode".to_vec()));
        assert_eq!(
            decode(&dict, &encoded).as_deref(),
            Some(&[45u8, 45, 45, 45, 45, 65, 45, 45, 45, 66][..])
        );
    }

    /// A stream long enough for the code width to grow to twelve bits and
    /// the table to be cleared, written by an encoder that follows the rules
    /// as PDF states them, read back exactly.
    #[test]
    fn lzw_grows_its_code_width_and_survives_a_clear() {
        // A writer: 9-bit codes upward, early change, clear at 4094.
        fn lzw_encode(data: &[u8]) -> Vec<u8> {
            let mut bits: Vec<u8> = Vec::new();
            let mut table: std::collections::HashMap<Vec<u8>, usize> =
                (0..=255u8).map(|b| (vec![b], b as usize)).collect();
            let mut next = 258usize;
            let mut width = 9usize;
            let mut emit = |code: usize, width: usize, bits: &mut Vec<u8>| {
                for b in 0..width {
                    bits.push(((code >> (width - 1 - b)) & 1) as u8);
                }
            };
            emit(256, width, &mut bits);
            let mut w: Vec<u8> = Vec::new();
            for &byte in data {
                let mut wc = w.clone();
                wc.push(byte);
                if table.contains_key(&wc) {
                    w = wc;
                } else {
                    emit(table[&w], width, &mut bits);
                    table.insert(wc, next);
                    next += 1;
                    if next + 1 >= 1 << width && width < 12 {
                        width += 1;
                    }
                    if next >= 4094 {
                        emit(256, width, &mut bits);
                        table = (0..=255u8).map(|b| (vec![b], b as usize)).collect();
                        next = 258;
                        width = 9;
                    }
                    w = vec![byte];
                }
            }
            if !w.is_empty() {
                emit(table[&w], width, &mut bits);
            }
            emit(257, width, &mut bits);
            while bits.len() % 8 != 0 {
                bits.push(0);
            }
            bits.chunks(8).map(|c| c.iter().fold(0u8, |acc, b| (acc << 1) | b)).collect()
        }

        // Varied enough to fill the table several times over.
        let plain: Vec<u8> = (0..60_000u32)
            .map(|i| ((i * 7919) % 251) as u8 ^ ((i / 13) % 7) as u8)
            .collect();
        let encoded = lzw_encode(&plain);
        let mut dict = super::super::Dict(Vec::new());
        dict.set(b"Filter", Object::Name(b"LZWDecode".to_vec()));
        assert_eq!(decode(&dict, &encoded).as_deref(), Some(plain.as_slice()));

        // And rubbish is not LZW: a code past the table's end.
        assert!(decode(&dict, &[0xFF, 0xFF, 0xFF, 0xFF]).is_none());
    }

    /// Every PNG filter type, and the TIFF one, undone — against what a
    /// writer following the specification produces.
    #[test]
    fn predictors_are_undone_row_by_row() {
        use std::io::Write;
        // Four rows of six bytes, two samples of three components each.
        let plain: Vec<u8> = (0u8..24).map(|n| n.wrapping_mul(37).wrapping_add(11)).collect();
        let (columns, colors) = (2u32, 3u32);
        let row = 6usize;
        let bpp = 3usize;

        // PNG, each row filtered with its own type (0, 1, 2, 3 then 4).
        let mut stored = Vec::new();
        let mut previous = vec![0u8; row];
        for (r, line) in plain.chunks(row).enumerate() {
            let filter = (r % 5) as u8;
            stored.push(filter);
            for i in 0..row {
                let left = if i >= bpp { line[i - bpp] } else { 0 };
                let up = previous[i];
                let upper_left = if i >= bpp { previous[i - bpp] } else { 0 };
                let predicted = match filter {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => ((left as u16 + up as u16) / 2) as u8,
                    _ => paeth(left, up, upper_left),
                };
                stored.push(line[i].wrapping_sub(predicted));
            }
            previous = line.to_vec();
        }
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&stored).expect("deflate");
        let packed = encoder.finish().expect("deflate");

        let mut parms = super::super::Dict(Vec::new());
        parms.set(b"Predictor", Object::Number(b"15".to_vec()));
        parms.set(b"Colors", Object::Number(colors.to_string().into_bytes()));
        parms.set(b"Columns", Object::Number(columns.to_string().into_bytes()));
        let mut dict = super::super::Dict(Vec::new());
        dict.set(b"Filter", Object::Name(b"FlateDecode".to_vec()));
        dict.set(b"DecodeParms", Object::Dict(parms.clone()));
        assert_eq!(decode(&dict, &packed).as_deref(), Some(plain.as_slice()), "PNG predictors");

        // TIFF: each sample stored as the difference from the one before it.
        let mut differenced = plain.clone();
        for line in differenced.chunks_mut(row) {
            for i in (colors as usize..row).rev() {
                line[i] = line[i].wrapping_sub(line[i - colors as usize]);
            }
        }
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&differenced).expect("deflate");
        let packed = encoder.finish().expect("deflate");
        parms.set(b"Predictor", Object::Number(b"2".to_vec()));
        dict.set(b"DecodeParms", Object::Dict(parms.clone()));
        assert_eq!(decode(&dict, &packed).as_deref(), Some(plain.as_slice()), "TIFF predictor");

        // And what is not read is refused, not guessed: a predictor number
        // PDF does not define, and TIFF at a depth this does not do.
        parms.set(b"Predictor", Object::Number(b"7".to_vec()));
        dict.set(b"DecodeParms", Object::Dict(parms.clone()));
        assert!(decode(&dict, &packed).is_none());
        parms.set(b"Predictor", Object::Number(b"2".to_vec()));
        parms.set(b"BitsPerComponent", Object::Number(b"16".to_vec()));
        dict.set(b"DecodeParms", Object::Dict(parms));
        assert!(decode(&dict, &packed).is_none());
    }

    /// **A stream that inflates past the limit is not decoded.** Found by
    /// audit: a megabyte of zeros deflates to about a kilobyte and came back
    /// as a gigabyte on the first edit.
    #[test]
    fn a_stream_that_inflates_past_the_limit_is_refused() {
        use std::io::Write;
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        let block = vec![0u8; 1024 * 1024];
        let over = INFLATED_LIMIT as usize / block.len() + 1;
        for _ in 0..over {
            encoder.write_all(&block).expect("deflate");
        }
        let bomb = encoder.finish().expect("deflate");
        assert!(bomb.len() < 2 * 1024 * 1024, "the bomb did not compress: {} bytes", bomb.len());

        let mut dict = super::super::Dict(Vec::new());
        dict.set(b"Filter", Object::Name(b"FlateDecode".to_vec()));
        assert!(decode(&dict, &bomb).is_none(), "the bomb was inflated");

        // Under the limit, the same stream decodes.
        let mut small = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        small.write_all(&block).expect("deflate");
        let small = small.finish().expect("deflate");
        assert_eq!(decode(&dict, &small).map(|d| d.len()), Some(block.len()));
    }

    fn ops(bytes: &[u8]) -> Vec<Operation> {
        parse(bytes).expect("parse")
    }

    #[test]
    fn operands_belong_to_the_operator_that_follows_them() {
        let found = ops(b"1 0 0 1 72 720 cm");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].operator, b"cm");
        assert_eq!(found[0].operands.len(), 6);
    }

    #[test]
    fn the_text_showing_operators_are_recognised() {
        let found = ops(b"BT /F1 12 Tf (Hello) Tj [(A) -250 (B)] TJ ET");
        let showing: Vec<&[u8]> =
            found.iter().filter(|o| o.shows_text()).map(|o| o.operator.as_slice()).collect();
        assert_eq!(showing, vec![&b"Tj"[..], b"TJ"]);
    }

    /// The span has to cover the operands too, or cutting an operation leaves
    /// its arguments behind as gibberish.
    #[test]
    fn an_operations_span_covers_its_operands() {
        let stream = b"BT (Hello) Tj ET";
        let found = ops(stream);
        let tj = found.iter().find(|o| o.operator == b"Tj").expect("Tj");
        assert_eq!(&stream[tj.span.clone()], b"(Hello) Tj");
    }

    /// **The guarantee.** Everything not cut comes through byte for byte.
    #[test]
    fn removing_one_operation_leaves_every_other_byte_alone() {
        let stream = b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (secret) Tj 0 -14 Td (public) Tj ET";
        let found = ops(stream);
        let secret = found
            .iter()
            .find(|o| o.operands.iter().any(|v| *v == Object::LiteralString(b"secret".to_vec())))
            .expect("the Tj");

        let edited = remove(stream, &[secret]);
        let text = String::from_utf8_lossy(&edited);
        assert!(!text.contains("secret"), "the words are still there: {text}");
        assert!(text.contains("(public) Tj"), "the surviving text was rewritten: {text}");
        assert!(text.contains("1 0 0 1 72 720 Tm"), "the state around it changed: {text}");
        assert!(text.contains("/F1 12 Tf"), "the font selection was lost: {text}");

        // And what is left is still a content stream.
        let again = ops(&edited);
        assert!(again.iter().any(|o| o.operator == b"ET"), "it no longer parses");
    }

    #[test]
    fn removing_nothing_returns_the_stream_unchanged() {
        let stream = b"BT (a) Tj ET";
        assert_eq!(remove(stream, &[]), stream.to_vec());
    }

    /// Two cuts must not run their neighbours together.
    #[test]
    fn cutting_two_operations_keeps_what_is_between_them_readable() {
        let stream = b"BT (one) Tj (two) Tj (three) Tj ET";
        let found = ops(stream);
        let first = &found[1];
        let third = &found[3];
        let edited = remove(stream, &[first, third]);
        let text = String::from_utf8_lossy(&edited);
        assert!(!text.contains("one") && !text.contains("three"), "{text}");
        assert!(text.contains("(two) Tj"), "{text}");
        assert!(ops(&edited).iter().any(|o| o.operator == b"Tj"), "it no longer parses");
    }

    /// **Inline image data is not scanned as operators.** Its bytes are as
    /// likely to spell `Tj` as anything else.
    #[test]
    fn an_inline_image_is_stepped_over_rather_than_read() {
        let mut stream = b"q BI /W 4 /H 4 ID ".to_vec();
        stream.extend_from_slice(b"(Tj noise ET [ )");
        stream.extend_from_slice(b" EI Q (after) Tj");
        let found = ops(&stream);

        let operators: Vec<&[u8]> = found.iter().map(|o| o.operator.as_slice()).collect();
        assert_eq!(operators, vec![&b"q"[..], b"Q", b"Tj"], "the image data was read as operators");
        assert!(found.last().expect("Tj").shows_text());
    }

    #[test]
    fn a_stream_that_stops_making_sense_is_refused() {
        assert!(parse(b"BT (unclosed").is_err());
        assert!(parse(b"] Tj").is_err());
    }

    // -- where the text is -------------------------------------------------

    #[test]
    fn a_text_matrix_places_the_string_it_precedes() {
        let found = ops(b"BT 1 0 0 1 72 720 Tm (here) Tj ET");
        let placed = origins(&found);
        assert_eq!(placed.len(), 1);
        assert_eq!((placed[0].x, placed[0].y), (72.0, 720.0));
    }

    /// `Td` moves relative to where the last line began, not to where the last
    /// string ended — the distinction that puts every wrapped paragraph in the
    /// wrong place if it is got wrong.
    #[test]
    fn each_line_moves_from_the_line_before_it() {
        let found = ops(b"BT 1 0 0 1 72 720 Tm (one) Tj 0 -14 Td (two) Tj 0 -14 Td (three) Tj ET");
        let placed = origins(&found);
        assert_eq!(placed.len(), 3);
        assert_eq!((placed[0].x, placed[0].y), (72.0, 720.0));
        assert_eq!((placed[1].x, placed[1].y), (72.0, 706.0));
        assert_eq!((placed[2].x, placed[2].y), (72.0, 692.0));
    }

    /// `T*` uses the leading, and `TD` sets it on the way past.
    #[test]
    fn the_leading_carries_the_next_line_down() {
        let found = ops(b"BT 1 0 0 1 0 100 Tm 20 TL (a) Tj T* (b) Tj ET");
        let placed = origins(&found);
        assert_eq!(placed[1].y, 80.0);

        let found = ops(b"BT 1 0 0 1 0 100 Tm 0 -30 TD (a) Tj T* (b) Tj ET");
        let placed = origins(&found);
        assert_eq!(placed[0].y, 70.0, "TD did not move the first line");
        assert_eq!(placed[1].y, 40.0, "TD did not set the leading");
    }

    /// The graphics state moves the text with it, and `Q` puts it back.
    #[test]
    fn the_current_transform_moves_the_text_and_unwinds() {
        let found = ops(b"q 1 0 0 1 100 200 cm BT 1 0 0 1 10 20 Tm (in) Tj ET Q BT 1 0 0 1 10 20 Tm (out) Tj ET");
        let placed = origins(&found);
        assert_eq!((placed[0].x, placed[0].y), (110.0, 220.0), "the transform was not applied");
        assert_eq!((placed[1].x, placed[1].y), (10.0, 20.0), "Q did not unwind it");
    }

    /// A scaling transform has to scale the offset too, not just shift it.
    #[test]
    fn a_scaling_transform_scales_where_the_text_lands() {
        let found = ops(b"q 2 0 0 2 0 0 cm BT 1 0 0 1 50 60 Tm (x) Tj ET Q");
        let placed = origins(&found);
        assert_eq!((placed[0].x, placed[0].y), (100.0, 120.0));
    }

    /// **Reported from use**: Edit Object refused to touch ordinary-looking
    /// text with "those words are drawn in a way this cannot follow" — text
    /// set with `Ts` (rise), common in a datasheet's footnote marks and unit
    /// superscripts. `Ts` offsets where the glyph is actually painted without
    /// moving the pen (see `rise`'s own doc on `State`); `origins`/`placed`
    /// tracked it but never folded it into the reported position, so it
    /// disagreed with PDFium's own origin for the same run by roughly the
    /// rise itself — comfortably past `run_operators`'s 4pt matching
    /// tolerance.
    #[test]
    fn text_rise_shifts_the_reported_origin() {
        let found = ops(b"BT 1 0 0 1 72 720 Tm 3 Ts (here) Tj ET");
        let placed = origins(&found);
        assert_eq!((placed[0].x, placed[0].y), (72.0, 723.0));
    }

    /// Rise is in the same unscaled text space `Tm`'s own translation is —
    /// it has to go through the surrounding transform just like the rest of
    /// where the text lands, not get tacked on afterwards unscaled.
    #[test]
    fn text_rise_is_scaled_by_the_same_transform_as_the_rest_of_the_text() {
        let found = ops(b"q 2 0 0 2 0 0 cm BT 1 0 0 1 50 60 Tm 5 Ts (x) Tj ET Q");
        let placed = origins(&found);
        assert_eq!((placed[0].x, placed[0].y), (100.0, 130.0));
    }

    /// `'` moves down a line before drawing — miss that and every such string
    /// is reported one line high.
    #[test]
    fn the_quote_operators_move_down_before_they_draw() {
        let found = ops(b"BT 1 0 0 1 0 100 Tm 12 TL (first) Tj (second) ' ET");
        let placed = origins(&found);
        assert_eq!(placed[0].y, 100.0);
        assert_eq!(placed[1].y, 88.0, "the quote operator drew on the same line");
    }

    // -- cutting codes out of one operator ---------------------------------

    #[test]
    fn a_literal_strings_escapes_are_resolved_into_real_bytes() {
        let found = ops(br"(a\(b\)c) Tj");
        assert_eq!(pieces(&found[0]), vec![Piece::Codes(b"a(b)c".to_vec())]);

        // Octal, and a backslash-newline that continues the line.
        let found = ops(b"(A\\101\\n) Tj");
        assert_eq!(pieces(&found[0]), vec![Piece::Codes(b"AA\n".to_vec())]);
    }

    #[test]
    fn a_hex_string_becomes_the_bytes_it_spells() {
        let found = ops(b"<48656C6C6F> Tj");
        assert_eq!(pieces(&found[0]), vec![Piece::Codes(b"Hello".to_vec())]);
        // An odd digit is padded with zero, as the specification says.
        let found = ops(b"<4A5> Tj");
        assert_eq!(pieces(&found[0]), vec![Piece::Codes(vec![0x4A, 0x50])]);
    }

    #[test]
    fn a_tj_array_keeps_its_spacing_numbers_between_the_strings() {
        let found = ops(b"[(A) -250 (B)] TJ");
        assert_eq!(
            pieces(&found[0]),
            vec![
                Piece::Codes(b"A".to_vec()),
                Piece::Kern(-250.0),
                Piece::Codes(b"B".to_vec())
            ]
        );
    }

    /// **The point of the whole thing.** Some codes go, the rest stay, and a
    /// spacing number holds them where they were.
    #[test]
    fn cutting_codes_keeps_the_rest_and_closes_the_gap() {
        let found = ops(b"(ABCDEF) Tj");
        // Drop C and D — codes 2 and 3 — which were 12pt wide on the page.
        let rebuilt = without_codes(&found[0], &[(2, 6.0), (3, 6.0)], b"F1", 24.0, 1.0, 1);
        let text = String::from_utf8_lossy(&rebuilt);

        assert!(text.contains("<4142>"), "the text before the gap went: {text}");
        assert!(text.contains("<4546>"), "the text after the gap went: {text}");
        assert!(!text.contains("4344"), "the cut codes are still there: {text}");
        // 12pt at size 24 is half an em, so -500 thousandths.
        assert!(text.contains("-500"), "the gap was not closed: {text}");
        assert!(text.starts_with("/F1 24 Tf"), "the font was not selected: {text}");
    }

    /// Cutting everything leaves nothing to draw, and nothing to draw it with.
    #[test]
    fn cutting_every_code_leaves_no_operator_at_all() {
        let found = ops(b"(AB) Tj");
        assert!(without_codes(&found[0], &[(0, 10.0), (1, 10.0)], b"F1", 10.0, 1.0, 1).is_empty());
    }

    /// A two-byte font counts glyphs, not bytes — cutting code 1 of a CID
    /// string must take the second *pair*, not the second byte.
    #[test]
    fn a_two_byte_font_is_cut_at_glyph_boundaries() {
        let found = ops(b"<00410042004300 44> Tj");
        let rebuilt = without_codes(&found[0], &[(1, 0.0)], b"F1", 10.0, 1.0, 2);
        let text = String::from_utf8_lossy(&rebuilt);
        assert!(text.contains("0041"), "the first glyph went: {text}");
        assert!(!text.contains("0042"), "the cut glyph is still there: {text}");
        assert!(text.contains("0043"), "the third glyph went: {text}");
    }

    /// The numbers already in a `TJ` are the file's own kerning and must
    /// survive, or every cut line re-spaces itself.
    #[test]
    fn the_files_own_kerning_is_kept() {
        let found = ops(b"[(AB) -35 (CD)] TJ");
        let rebuilt = without_codes(&found[0], &[(3, 0.0)], b"F1", 10.0, 1.0, 1);
        let text = String::from_utf8_lossy(&rebuilt);
        assert!(text.contains("-35"), "the original kerning was dropped: {text}");
        assert!(text.contains("<4142>") && text.contains("<43>"), "{text}");
        assert!(!text.contains("<4344>"), "D was not cut: {text}");
    }

    /// **The gap depends on the matrix as well as the font size.**
    ///
    /// Reported from use as the surviving text being shoved sideways: a
    /// producer that writes `1 Tf` and puts the real size in the text matrix
    /// made every gap an order of magnitude too wide.
    #[test]
    fn the_gap_accounts_for_the_text_matrix_not_only_the_font_size() {
        let found = ops(b"(ABCD) Tj");

        // 6pt of glyphs removed at size 24, matrix scale 1 — half an em.
        let plain = without_codes(&found[0], &[(1, 12.0)], b"F1", 24.0, 1.0, 1);
        assert!(String::from_utf8_lossy(&plain).contains("-500"), "{:?}", String::from_utf8_lossy(&plain));

        // The same text at `1 Tf` with the size in the matrix must give the
        // same displacement, not twenty-four times it.
        let scaled = without_codes(&found[0], &[(1, 12.0)], b"F1", 1.0, 24.0, 1);
        assert!(
            String::from_utf8_lossy(&scaled).contains("-500"),
            "the matrix scale was ignored: {:?}",
            String::from_utf8_lossy(&scaled)
        );
    }

    /// **Kerning inside the removed run goes with it.**
    ///
    /// The advance handed in is measured from one glyph's origin to the next,
    /// so it already crosses whatever spacing lay between them. Keeping those
    /// numbers as well applies the displacement twice, and the surviving text
    /// drifts — measured on real pages at one to four points.
    #[test]
    fn spacing_numbers_inside_the_gap_are_dropped_with_it() {
        // Remove B and C, which have a kern between them.
        let found = ops(b"[(AB) -40 (CD)] TJ");
        let out = without_codes(&found[0], &[(1, 5.0), (2, 5.0)], b"F1", 10.0, 1.0, 1);
        let text = String::from_utf8_lossy(&out);

        assert!(!text.contains("-40"), "the kerning inside the gap was kept: {text}");
        assert!(text.contains("<41>") && text.contains("<44>"), "{text}");
    }

    /// And kerning outside it stays, or the line re-spaces itself.
    #[test]
    fn spacing_numbers_outside_the_gap_are_kept() {
        let found = ops(b"[(AB) -40 (CD)] TJ");
        let out = without_codes(&found[0], &[(3, 5.0)], b"F1", 10.0, 1.0, 1);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("-40"), "the file's own kerning was dropped: {text}");
    }

    /// **What makes a line one line.** Two strings drawn without a move down
    /// between them continue one another — which is how a line's hyphen,
    /// written as a `Tj` of its own, is known to belong to the line before it.
    #[test]
    fn strings_with_no_move_between_them_are_one_line() {
        let found = ops(b"BT 1 0 0 1 0 100 Tm (word) Tj (-) Tj 0 -12 Td (next) Tj ET");
        let placed = placed(&found);
        assert_eq!(placed.len(), 3);
        assert_eq!(placed[0].line, placed[1].line, "the hyphen was put on its own line");
        assert_ne!(placed[1].line, placed[2].line, "the next line was not separated");
    }

    /// A `Tm` that only slides along the line does not start a new one; one
    /// that changes the vertical does.
    #[test]
    fn a_horizontal_reposition_stays_on_the_same_line() {
        let found = ops(b"BT 1 0 0 1 0 100 Tm (a) Tj 1 0 0 1 50 100 Tm (b) Tj 1 0 0 1 0 88 Tm (c) Tj ET");
        let placed = placed(&found);
        assert_eq!(placed[0].line, placed[1].line, "a sideways move split the line");
        assert_ne!(placed[1].line, placed[2].line, "a move down did not split it");
    }

    /// Each `T*` and each text object starts a line of its own.
    #[test]
    fn the_line_operators_each_begin_a_new_line() {
        let found = ops(b"BT 12 TL (a) Tj T* (b) Tj ET BT (c) Tj ET");
        let placed = placed(&found);
        assert_ne!(placed[0].line, placed[1].line, "T* did not begin a line");
        assert_ne!(placed[1].line, placed[2].line, "BT did not begin a line");
    }

    /// **Editing words changes only those words.**
    #[test]
    fn replacing_codes_keeps_what_is_either_side() {
        let found = ops(b"(ABCDEF) Tj");
        // Swap C and D for a single new code.
        let out = replacing_codes(&found[0], 2..4, &[0x5A], b"F1", 12.0, 1);
        let text = String::from_utf8_lossy(&out);

        assert!(text.contains("<4142>"), "the text before it went: {text}");
        assert!(text.contains("<5A>"), "the new text is not there: {text}");
        assert!(text.contains("<4546>"), "the text after it went: {text}");
        assert!(!text.contains("4344"), "the old text is still there: {text}");
    }

    /// The file's own kerning outside the edit survives it.
    #[test]
    fn replacing_codes_keeps_kerning_outside_the_edit() {
        let found = ops(b"[(AB) -35 (CD)] TJ");
        let out = replacing_codes(&found[0], 0..1, &[0x5A], b"F1", 12.0, 1);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("-35"), "the kerning was dropped: {text}");
        assert!(text.contains("<42>") && text.contains("<4344>"), "{text}");
    }

    /// **Tracking is a number after the glyphs, or after the spaces; kerning is a
    /// few pairs.** A justified line carries `-124` after each code, a line with
    /// its word gaps opened carries its number after each space, a kerned one a few
    /// scattered numbers, and only the first two are carried onto retyped words.
    #[test]
    fn tracking_is_told_from_kerning() {
        let none = [false; 32];
        let mut space_at_3 = [false; 6];
        space_at_3[3] = true;
        let uniform = ops(b"[<0021>-109<0084>-124<0020>-124<0003>-124<0030>-124.9<01CF>] TJ");
        assert_eq!(
            tracking(&uniform[0], 0..6, 2, &space_at_3),
            Some(Tracking { glyph: -124.0, space: -124.0 })
        );

        // Tracking with pair-kerns on top: the few that disagree do not decide.
        let pairs = ops(b"[(D)-67(r)-58(i)-67(v)-52(e)-67(r)-67( )-67(E)-67(f)-76(f)] TJ");
        let mut space_at_6 = [false; 9];
        space_at_6[6] = true;
        assert_eq!(
            tracking(&pairs[0], 0..9, 1, &space_at_6),
            Some(Tracking { glyph: -67.0, space: -67.0 })
        );

        // Word gaps opened, the letters left alone.
        let gaps = ops(b"[(V )-113(C)24.1(onstant )-113(V)55(ol)7(ta)-1(ge)] TJ");
        let mut spaces = [false; 18];
        spaces[1] = true;
        spaces[10] = true;
        assert_eq!(
            tracking(&gaps[0], 0..18, 1, &spaces),
            Some(Tracking { glyph: 0.0, space: -113.0 })
        );

        let kerned = ops(b"[(AV) 80 (ATE) -30 (R) 12 (OLD)] TJ");
        assert_eq!(tracking(&kerned[0], 0..9, 1, &none), None, "pair kerns are not tracking");

        let short = ops(b"[(A) -124 (B) -124 (C)] TJ");
        assert_eq!(tracking(&short[0], 0..3, 1, &none), None, "two numbers prove nothing");

        let trivial = ops(b"[(A) -0.2 (B) -0.2 (C) -0.2 (D) -0.2 (E)] TJ");
        assert_eq!(tracking(&trivial[0], 0..5, 1, &none), None, "a number that moves nothing is not carried");
    }

    /// Retyping a tracked stretch writes the tracking after each new glyph,
    /// including a typed space, and not after the last (the original's own number
    /// there survives the rebuild).
    #[test]
    fn retyped_codes_carry_the_tracking() {
        let found = ops(b"[(A) -124 (B) -124 (C) -124 (D) -124 (E)] TJ");
        let tracking = tracking(&found[0], 0..5, 1, &[false; 5]);
        assert_eq!(tracking, Some(Tracking { glyph: -124.0, space: -124.0 }));
        let pieces = tracked(b"X Y", 1, tracking, "X Y");
        let out = replacing_pieces(&found[0], 0..5, &pieces, b"F1", 1.0, 1);
        assert_eq!(
            String::from_utf8_lossy(&out),
            "/F1 1 Tf [<58> -124 <20> -124 <59>] TJ",
            "the new glyphs lost the old spacing"
        );
        // And not at all where there was none to carry, or the text and codes disagree.
        assert_eq!(tracked(b"X Y", 1, None, "X Y"), vec![Piece::Codes(b"X Y".to_vec())]);
        assert_eq!(tracked(b"X Y", 1, tracking, "XY"), vec![Piece::Codes(b"X Y".to_vec())]);
        // **Each space keeps its own gap**, in order: a table row's word space
        // and the column gap before its ":" are not the same number, and the
        // median repeated after both spread the row (reported from use).
        assert_eq!(
            tracked_with_spaces(
                b"A B C",
                1,
                Some(Tracking { glyph: 0.0, space: -9.0 }),
                &[-1.0, -1344.0],
                "A B C"
            ),
            vec![
                Piece::Codes(b"A ".to_vec()),
                Piece::Kern(-1.0),
                Piece::Codes(b"B ".to_vec()),
                Piece::Kern(-1344.0),
                Piece::Codes(b"C".to_vec()),
            ],
            "the two spaces should carry their own gaps"
        );
        // A number after the spaces only leaves the letters run together.
        let gaps = Some(Tracking { glyph: 0.0, space: -113.0 });
        assert_eq!(
            tracked(b"AB CD", 1, gaps, "AB CD"),
            vec![Piece::Codes(b"AB ".to_vec()), Piece::Kern(-113.0), Piece::Codes(b"CD".to_vec())]
        );
    }

    /// A degenerate scale must not produce an infinite displacement.
    #[test]
    fn a_zero_scale_closes_no_gap_rather_than_dividing_by_it() {
        let found = ops(b"(ABCD) Tj");
        let out = without_codes(&found[0], &[(1, 12.0)], b"F1", 0.0, 0.0, 1);
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("inf") && !text.contains("NaN"), "{text}");
    }

    // -- filters -----------------------------------------------------------

    #[test]
    fn a_deflated_stream_round_trips() {
        let original = b"BT /F1 12 Tf (round trip) Tj ET";
        let packed = encode(original).expect("encode");
        let mut dict = super::super::Dict::default();
        dict.set(b"Filter", Object::Name(b"FlateDecode".to_vec()));
        assert_eq!(decode(&dict, &packed).expect("decode"), original.to_vec());
    }

    #[test]
    fn an_unfiltered_stream_needs_no_decoding() {
        let dict = super::super::Dict::default();
        assert_eq!(decode(&dict, b"BT ET").expect("decode"), b"BT ET".to_vec());
    }

    /// A filter this does not understand is `None`, not a guess — the caller
    /// leaves that page alone rather than writing nonsense into it.
    #[test]
    fn a_filter_this_does_not_know_is_refused() {
        let mut dict = super::super::Dict::default();
        dict.set(b"Filter", Object::Name(b"LZWDecode".to_vec()));
        assert!(decode(&dict, b"anything").is_none());

        // A chain, even one that includes Flate.
        dict.set(
            b"Filter",
            Object::Array(vec![
                Object::Name(b"ASCII85Decode".to_vec()),
                Object::Name(b"FlateDecode".to_vec()),
            ]),
        );
        assert!(decode(&dict, b"anything").is_none());
    }

    /// An empty `/DecodeParms` names no predictor, which is predictor 1: the
    /// bytes as inflated. A predictor this does not read is refused rather
    /// than ignored — ignoring one would hand back something that is not
    /// the stream.
    #[test]
    fn a_predictor_this_does_not_read_is_refused_rather_than_ignored() {
        let mut dict = super::super::Dict::default();
        dict.set(b"Filter", Object::Name(b"FlateDecode".to_vec()));
        dict.set(b"DecodeParms", Object::Dict(super::super::Dict::default()));
        assert_eq!(decode(&dict, &encode(b"x").expect("encode")).as_deref(), Some(&b"x"[..]));

        let mut parms = super::super::Dict::default();
        parms.set(b"Predictor", Object::Number(b"3".to_vec()));
        dict.set(b"DecodeParms", Object::Dict(parms));
        assert!(decode(&dict, &encode(b"x").expect("encode")).is_none());
    }
}
