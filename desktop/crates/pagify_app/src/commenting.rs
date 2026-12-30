//! The Comment tab's own marks: what a click with each one places, the window
//! that asks for its words, and what a comment says when it is pointed at.
//!
//! Text Box and Callout are typed in the box Add Text uses, so their fonts,
//! wrapping and right-to-left words are the same. All of them are saved as the
//! standard comments other programs list — see `pdf_core::pdf::comment`.

use crate::{enter_applies, AppPoint, Handle, NewTextBox, PagifyApp, TextAlign, NEW_LINE};
use pagify_shell::rich_text::{CharLook, RichText};
use pagify_shell::verbs::CommentTool;
use pdf_core::command::Command;
use pdf_core::document::{Annotation, Color, CommentKind, IndexedAnnotation, Point, Rect, TextPart};

const RED: Color = Color { r: 214, g: 48, b: 49, a: 255 };
const BLUE: Color = Color { r: 43, g: 110, b: 224, a: 255 };
/// An article box's frame.
const VIOLET: Color = Color { r: 94, g: 92, b: 230, a: 255 };
const GREEN: Color = Color { r: 30, g: 132, b: 73, a: 255 };

/// The stamps offered; any other words may be typed.
const STAMPS: [&str; 10] = [
    "Approved", "Not Approved", "Draft", "Final", "For Comment", "Reviewed", "Completed", "Confidential", "Void", "As Built",
];

/// A comment waiting for its words.
#[derive(Debug, Clone)]
pub(crate) struct PendingComment {
    pub(crate) page: usize,
    pub(crate) ask: Ask,
    pub(crate) words: String,
    /// Whether the field has been given the keyboard yet.
    pub(crate) focused: bool,
    /// The comment these words are for, when it is already placed.
    pub(crate) edits: Option<Annotation>,
}

#[derive(Debug, Clone)]
pub(crate) enum Ask {
    /// A note, its icon's corner here.
    Note(AppPoint),
    /// Words to go in here.
    Insert(AppPoint),
    /// Words to go in the place of these lines.
    Replace(Vec<Rect>),
    /// What a stamp says, asked before it is placed.
    Stamp,
    /// The title of the article this box is part of.
    Article(Rect),
}

/// A placed comment picked with no tool in hand.
#[derive(Debug, Clone)]
pub(crate) struct CommentSelected {
    pub(crate) page: usize,
    /// The mark as it was read. Looked up again before anything is done to it: an
    /// undo or a removal since has moved the numbers on.
    pub(crate) mark: Annotation,
    /// The document's own count when it was read: once that moves on, what is
    /// outlined may not be there.
    pub(crate) generation: u64,
    /// The drag in hand.
    pub(crate) drag: Option<Drag>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Drag {
    from: AppPoint,
    by: (f32, f32),
    /// Of what a callout points at, not of its box.
    tip: bool,
    /// Of one of a shape's handles, which changes its size; `keep` holds its proportions.
    handle: Option<Handle>,
    keep: bool,
}

impl Drag {
    /// `mark` as this drag leaves it. `None` for a shape pulled down to nothing.
    fn on(&self, mark: &Annotation) -> Option<Annotation> {
        match self.handle {
            Some(handle) => resized(mark, handle, self.by, self.keep),
            None => Some(carried(mark, self.by, self.tip)),
        }
    }
}

/// The corners a shape comment is drawn through — a rectangle's or an oval's two — and how
/// thick its line is. `None` for any other comment.
fn drawn_through(mark: &Annotation) -> Option<(Vec<Point>, f32)> {
    let Annotation::Comment { what, rect: r, points, look, .. } = mark else { return None };
    if !what.is_shape() {
        return None;
    }
    let width: f32 = look.parse().unwrap_or(2.0);
    // The box kept leaves room for half the line all round.
    let half = width / 2.0;
    Some(match what {
        CommentKind::Rectangle | CommentKind::Oval => {
            (vec![Point { x: r.left + half, y: r.top + half }, Point { x: r.right - half, y: r.bottom - half }], width)
        }
        _ => (points.clone(), width),
    })
}

/// The box a shape's handles sit on, and which it has: a line or an arrow has its two ends.
fn handles_of(mark: &Annotation) -> Option<(Rect, Vec<Handle>)> {
    let (points, _) = drawn_through(mark)?;
    let bounds = points.iter().map(|p| Rect { left: p.x, top: p.y, right: p.x, bottom: p.y }).reduce(|a, b| Rect {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    })?;
    let line = matches!(mark, Annotation::Comment { what: CommentKind::Line | CommentKind::Arrow, .. });
    let at = |p: &Point| AppPoint::new(p.x as f64, p.y as f64);
    let handles = match points.as_slice() {
        [a, b] if line => Handle::of_ends(at(a), at(b)).to_vec(),
        _ => Handle::ALL.to_vec(),
    };
    Some((bounds, handles))
}

/// A shape comment with `handle` dragged `by`: a line's end goes where it is taken, and any other
/// shape stretches from the side across. What was said in it stays.
fn resized(mark: &Annotation, handle: Handle, by: (f32, f32), keep: bool) -> Option<Annotation> {
    let (mut points, width) = drawn_through(mark)?;
    let (bounds, handles) = handles_of(mark)?;
    if let [first, _] = handles[..] {
        let end = &mut points[usize::from(handle != first)];
        (end.x, end.y) = (end.x + by.0, end.y + by.1);
    } else {
        let (sx, sy) = handle.scale_with(&bounds, by, keep);
        let (ax, ay) = handle.anchor(&bounds);
        points.iter_mut().for_each(|p| (p.x, p.y) = (ax + (p.x - ax) * sx, ay + (p.y - ay) * sy));
    }
    let Annotation::Comment { what, color, text: said, .. } = mark else { return None };
    let mut made = Annotation::shape(*what, &points, *color, width)?;
    if let Annotation::Comment { text, .. } = &mut made {
        text.clone_from(said);
    }
    Some(made)
}

/// The box round a comment or a measurement.
fn box_of(mark: &Annotation) -> Option<Rect> {
    match mark {
        Annotation::Note { rect, .. } | Annotation::Comment { rect, .. } => Some(*rect),
        Annotation::Measure { points, .. } => points.iter().map(|p| Rect { left: p.x, top: p.y, right: p.x, bottom: p.y }).reduce(|a, b| Rect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        }),
        _ => None,
    }
}

/// Where a comment is picked up: its box, or a measurement's lines and figure.
/// Not a room's whole floor, which would take every click inside it.
pub(crate) fn grips(mark: &Annotation) -> Vec<Rect> {
    match mark {
        Annotation::Measure { what, points, label, turns, .. } => crate::measuring::hit_rects(*what, points, label, *turns),
        Annotation::Comment { what, rect, points, .. } if what.is_shape() => {
            crate::measuring::along(&crate::drawing::outline(*what, rect, points))
        }
        // Its frame, or it would take every click on the words inside it.
        Annotation::Comment { what: CommentKind::Article, rect: r, .. } => vec![
            Rect { bottom: r.top, ..*r },
            Rect { top: r.bottom, ..*r },
            Rect { right: r.left, ..*r },
            Rect { left: r.right, ..*r },
        ],
        _ => box_of(mark).into_iter().collect(),
    }
}

/// What a callout points at.
pub(crate) fn tip_of(mark: &Annotation) -> Option<Point> {
    match mark {
        Annotation::Comment { what: CommentKind::Callout, points, .. } => points.first().copied(),
        _ => None,
    }
}

/// How near the end of a callout's line picks that up, in points.
pub(crate) const TIP_REACH: f32 = 6.0;

fn within(r: &Rect, at: AppPoint, by: f32) -> bool {
    let (x, y) = (at.x as f32, at.y as f32);
    x >= r.left - by && x <= r.right + by && y >= r.top - by && y <= r.bottom + by
}

/// `mark` with its box, or what it points at, `by` further on.
fn carried(mark: &Annotation, by: (f32, f32), tip: bool) -> Annotation {
    let mut mark = mark.clone();
    let slide = |p: &mut Point| (p.x, p.y) = (p.x + by.0, p.y + by.1);
    let slide_box = |r: &mut Rect| {
        *r = Rect { left: r.left + by.0, top: r.top + by.1, right: r.right + by.0, bottom: r.bottom + by.1 }
    };
    match &mut mark {
        Annotation::Note { rect, .. } => slide_box(rect),
        Annotation::Measure { points, .. } => points.iter_mut().for_each(slide),
        Annotation::Comment { what, rect, points, words, rules, .. } => {
            let callout = *what == CommentKind::Callout;
            if !tip {
                slide_box(rect);
                words.iter_mut().flat_map(|w| &mut w.glyphs).for_each(|g| (g.x, g.y) = (g.x + by.0, g.y + by.1));
                rules.iter_mut().flat_map(|r| [&mut r.from, &mut r.to]).for_each(slide);
            }
            if !callout {
                points.iter_mut().for_each(slide);
            } else if let Some(mut at) = points.first().copied() {
                // What it points at stays where it is when the box moves.
                if tip {
                    slide(&mut at);
                }
                *points = leader(at, rect);
            }
        }
        _ => {}
    }
    mark
}

/// What a comment says, for a pointer resting on it.
pub(crate) fn says(mark: &Annotation) -> Option<&str> {
    match mark {
        Annotation::Note { contents: words, .. } | Annotation::Comment { text: words, .. } if !words.trim().is_empty() => {
            Some(words)
        }
        _ => None,
    }
}

/// The marks that go when the one at `n` does, last first: the struck-out words
/// and the caret of a Replace Text are one comment.
pub(crate) fn with_partner(marks: &[IndexedAnnotation], n: usize) -> Vec<usize> {
    let caret = |at: usize| {
        matches!(marks.get(at).map(|m| &m.annotation), Some(Annotation::Comment { what: CommentKind::Replace, .. }))
    };
    let struck = |at: usize| matches!(marks.get(at).map(|m| &m.annotation), Some(Annotation::StrikeOut { .. }));
    let both = if struck(n) && caret(n + 1) {
        vec![n + 1, n]
    } else if caret(n) && n > 0 && struck(n - 1) {
        vec![n, n - 1]
    } else {
        vec![n]
    };
    both.into_iter().filter_map(|at| marks.get(at)).map(|m| m.index).collect()
}

/// From what a callout points at to its box: into the middle of the side that
/// faces it, with a short straight run before the box.
pub(crate) fn leader(tip: Point, r: &Rect) -> Vec<Point> {
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let run = |gap: f32| (gap / 2.0).min(14.0);
    let (knee, end) = if tip.x < r.left {
        (Point { x: r.left - run(r.left - tip.x), y: cy }, Point { x: r.left, y: cy })
    } else if tip.x > r.right {
        (Point { x: r.right + run(tip.x - r.right), y: cy }, Point { x: r.right, y: cy })
    } else if tip.y < cy {
        (Point { x: cx, y: r.top - run((r.top - tip.y).max(0.0)) }, Point { x: cx, y: r.top })
    } else {
        (Point { x: cx, y: r.bottom + run((tip.y - r.bottom).max(0.0)) }, Point { x: cx, y: r.bottom })
    };
    vec![tip, knee, end]
}

/// `mark` in place of the one at `index`, with who made it and what was said to it.
fn replaced(page: usize, index: usize, mark: Annotation) -> Command {
    Command::RedrawComment { page_index: page, index, annotation: mark }
}

/// A caret with its tip at `tip`.
fn caret(what: CommentKind, tip: Point, says: &str) -> Annotation {
    let rect = Rect { left: tip.x - 4.0, top: tip.y, right: tip.x + 4.0, bottom: tip.y + 7.0 };
    Annotation::Comment {
        what,
        rect,
        points: vec![Point { x: rect.left, y: rect.bottom }, tip, Point { x: rect.right, y: rect.bottom }],
        text: says.into(),
        color: BLUE,
        words: Vec::new(),
        rules: Vec::new(),
        look: String::new(),
    }
}

/// How the words of a box are set, kept with the comment so that it opens again as
/// it was left: where each run ends and its look, and which side the lines keep to.
fn look_of_box(open: &NewTextBox) -> String {
    let align = match open.align {
        TextAlign::Left => 0u8,
        TextAlign::Center => 1,
        TextAlign::Right => 2,
    };
    serde_json::to_string(&(align, open.rich.runs())).unwrap_or_default()
}

/// The inverse, for `text`; without one, all of it as its first letters were drawn.
fn box_look(look: &str, text: &str, words: &[TextPart]) -> (TextAlign, RichText) {
    let kept: Option<(u8, Vec<(usize, CharLook)>)> = serde_json::from_str(look).ok();
    let count = text.chars().count();
    if let Some((align, runs)) = kept.filter(|(_, runs)| runs.last().is_some_and(|(end, _)| *end == count)) {
        let align = [TextAlign::Left, TextAlign::Center, TextAlign::Right].get(align as usize).copied().unwrap_or(TextAlign::Left);
        let looks: Vec<CharLook> =
            (0..count).filter_map(|i| runs.iter().find(|(end, _)| i < *end).map(|(_, look)| look.clone())).collect();
        return (align, RichText::from_looks(text, &looks));
    }
    let look = words.first().map_or_else(
        || CharLook::plain("Helvetica", 12.0, [20, 20, 20, 255]),
        |p| {
            let c = p.color;
            CharLook::plain(p.font_asset.clone().unwrap_or_else(|| p.font.clone()), p.size, [c.r, c.g, c.b, c.a])
        },
    );
    (TextAlign::Left, RichText::from_looks(text, &[look]))
}

fn point(at: AppPoint) -> Point {
    Point { x: at.x as f32, y: at.y as f32 }
}

impl PagifyApp {
    /// What the clicks of a comment tool do.
    pub(crate) fn place_comment(&mut self, tool: CommentTool, page: usize, points: &[AppPoint]) -> Result<String, String> {
        let first = *points.first().ok_or("nowhere was clicked.")?;
        let ask = match tool {
            CommentTool::Note => Ask::Note(first),
            CommentTool::Insert => Ask::Insert(first),
            CommentTool::Stamp(Some(words)) => return self.stamp_words(page, first, &words),
            CommentTool::AreaHighlight | CommentTool::Textbox | CommentTool::Callout => {
                let second = *points.get(1).ok_or("two points are needed.")?;
                return match tool {
                    CommentTool::AreaHighlight => self.highlight_area(page, first, second),
                    CommentTool::Textbox => {
                        self.begin_text_box(page, first, second)?;
                        self.make_comment(Vec::new())
                    }
                    _ => self.begin_callout(page, first, second),
                };
            }
            CommentTool::Shape(Some(shape)) => return self.draw_shape(shape, page, points),
            CommentTool::Attach => return self.attach_at(page, first),
            CommentTool::Stamp(None) | CommentTool::Replace | CommentTool::Pencil | CommentTool::Shape(None) | CommentTool::Manage(_) => return Err("that is not placed by a click.".into()),
        };
        self.tab_mut().panels.pending_comment = Some(PendingComment { page, ask, words: String::new(), focused: false, edits: None });
        Ok("type what it says, then Add.".into())
    }

    fn highlight_area(&mut self, page: usize, a: AppPoint, b: AppPoint) -> Result<String, String> {
        let rect = crate::area_between(a, b).ok_or("area highlight: that area has no size.")?;
        // As see-through as the text highlighter: what is under it stays readable.
        let color = Color { r: 255, g: 224, b: 102, a: 128 };
        self.add_marks(page, vec![Annotation::Highlight { rects: vec![rect], color }])?;
        Ok("area highlighted — `undo` takes it off.".into())
    }

    /// Turn the text box just opened into a comment; `leader` is a callout's.
    fn make_comment(&mut self, tip: Vec<Point>) -> Result<String, String> {
        let open = self.tab_mut().edit.new_text_box.as_mut().ok_or("nothing open.")?;
        open.comment = Some(tip.first().copied());
        Ok("type into the box, then Add to Page.".into())
    }

    fn begin_callout(&mut self, page: usize, tip: AppPoint, at: AppPoint) -> Result<String, String> {
        const SIZE: (f64, f64) = (150.0, 40.0);
        let (w, h) = self
            .tab()
            .doc
            .as_ref()
            .and_then(|d| d.strip.size_of(page))
            .map_or((612.0, 792.0), |(w, h)| (w as f64, h as f64));
        // The click is where the leader meets the box.
        let left = if at.x >= tip.x { at.x } else { at.x - SIZE.0 };
        let left = left.min(w - SIZE.0).max(0.0);
        let top = (at.y - SIZE.1 / 2.0).min(h - SIZE.1).max(0.0);
        self.begin_text_box(page, AppPoint::new(left, top), AppPoint::new(left + SIZE.0, top + SIZE.1))?;
        self.make_comment(vec![point(tip)])
    }

    /// The comment an open box is, from the page text it would have been.
    pub(crate) fn box_as_comment(open: &NewTextBox, written: Annotation) -> Annotation {
        let (Some(tip), Annotation::Text { text, font, font_asset, size, color, glyphs, scale_x, more, rules, .. }) =
            (open.comment, &written)
        else {
            return written;
        };
        let mut words = vec![TextPart {
            font: font.clone(),
            font_asset: font_asset.clone(),
            size: *size,
            color: *color,
            glyphs: glyphs.clone(),
            scale_x: *scale_x,
        }];
        words.extend(more.iter().cloned());
        // Words that ran past the bottom of the box take it down with them.
        let foot = words.iter().flat_map(|p| p.glyphs.iter().map(|g| g.y + p.size * 0.35)).fold(open.rect.bottom, f32::max);
        let rect = Rect { bottom: foot, ..open.rect };
        Annotation::Comment {
            what: if tip.is_some() { CommentKind::Callout } else { CommentKind::Textbox },
            rect,
            points: tip.map(|tip| leader(tip, &rect)).unwrap_or_default(),
            text: text.clone(),
            color: RED,
            words,
            rules: rules.clone(),
            look: look_of_box(open),
        }
    }

    fn stamp_words(&mut self, page: usize, at: AppPoint, says: &str) -> Result<String, String> {
        let stamp = self.stamp(page, at, says)?;
        self.add_marks(page, vec![stamp])?;
        Ok(format!("stamped \"{says}\" — click again for another, or Escape."))
    }

    fn stamp(&mut self, page: usize, at: AppPoint, says: &str) -> Result<Annotation, String> {
        const SIZE: f32 = 18.0;
        const PAD: f32 = 8.0;
        let color = match says.to_lowercase().as_str() {
            "approved" | "final" | "completed" | "reviewed" => GREEN,
            "not approved" | "void" | "confidential" => RED,
            _ => BLUE,
        };
        let face = self.default_box_face();
        // Laid out from nought to learn how wide it is, then put round the click.
        let (command, _) = self.styled_line_command(page, (0.0, 0.0), says, SIZE, color, Some(&face), 1.0)?;
        let Command::AddAnnotation { annotation: Annotation::Text { font, font_asset, mut glyphs, .. }, .. } = command else {
            return Err("the stamp could not be made.".into());
        };
        let wide = match &font_asset {
            Some(face) => pdf_core::text::shape(face, says).map_err(|e| e.to_string())?.width() * SIZE,
            None => says.chars().count() as f32 * SIZE * 0.6,
        };
        let (cx, cy) = (at.x as f32, at.y as f32);
        let rect = Rect { left: cx - wide / 2.0 - PAD, right: cx + wide / 2.0 + PAD, top: cy - SIZE * 0.8, bottom: cy + SIZE * 0.8 };
        for g in &mut glyphs {
            (g.x, g.y) = (g.x + rect.left + PAD, g.y + cy + SIZE * 0.35);
        }
        Ok(Annotation::Comment {
            what: CommentKind::Stamp,
            rect,
            points: Vec::new(),
            text: says.into(),
            color,
            words: vec![TextPart { font, font_asset, size: SIZE, color, glyphs, scale_x: 1.0 }],
            rules: Vec::new(),
            look: String::new(),
        })
    }

    /// Replace Text on the words selected, or in hand until some are.
    pub(crate) fn begin_replace_text(&mut self) {
        let page = self.tab().organize.selection_page;
        let Some(range) = self.tab_mut().selection.text_selection.take() else {
            let page = self.tab().view_state.page;
            return self.arm_tool(crate::Tool::Comment(CommentTool::Replace), page);
        };
        let rects: Vec<Rect> = self
            .characters(page)
            .map(|c| c.line_rects(range))
            .unwrap_or_default()
            .into_iter()
            .map(|r| Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom })
            .collect();
        if rects.is_empty() {
            return self.say_error("that selection has nothing to replace.");
        }
        self.tab_mut().panels.pending_comment =
            Some(PendingComment { page, ask: Ask::Replace(rects), words: String::new(), focused: false, edits: None });
        self.say_info("type the words to put there instead, then Add.");
    }

    /// The nearest gap between letters, at the foot of its line — or `at` itself
    /// where no words are near.
    fn insertion_point(&mut self, page: usize, at: AppPoint) -> Point {
        const REACH: f32 = 12.0;
        let (x, y) = (at.x as f32, at.y as f32);
        self.characters(page)
            .and_then(|c| c.nearest(x, y).and_then(|n| c.line_rects(n..n + 1).into_iter().next()))
            .filter(|r| x > r.left - REACH && x < r.right + REACH && y > r.top - REACH && y < r.bottom + REACH)
            .map_or(point(at), |r| Point { x: if x - r.left < r.right - x { r.left } else { r.right }, y: r.bottom })
    }

    /// The words are in: place what was waiting for them.
    pub(crate) fn finish_comment(&mut self, pending: &PendingComment) -> Result<String, String> {
        let words = pending.words.trim();
        if words.is_empty() {
            return Err("type some words first.".into());
        }
        let page = pending.page;
        if let Some(mark) = &pending.edits {
            return self.reword(page, mark, words);
        }
        match &pending.ask {
            Ask::Stamp => {
                let page = self.tab().view_state.page;
                self.arm_tool(crate::Tool::Comment(CommentTool::Stamp(Some(words.into()))), page);
                return Ok(format!("click where \"{words}\" goes."));
            }
            Ask::Article(rect) => {
                self.tab_mut().panels.article_title = words.into();
                self.add_marks(page, vec![Annotation::Comment {
                    what: CommentKind::Article,
                    rect: *rect,
                    points: Vec::new(),
                    text: words.into(),
                    color: VIOLET,
                    words: Vec::new(),
                    rules: Vec::new(),
                    look: String::new(),
                }])?;
                return Ok(format!("article box added to \"{words}\" — `undo` takes it off."));
            }
            Ask::Note(at) => {
                let (x, y) = (at.x as f32, at.y as f32);
                let rect = Rect { left: x, top: y, right: x + 20.0, bottom: y + 20.0 };
                self.add_marks(page, vec![Annotation::Note { rect, contents: words.into(), color: crate::MARKUP_INK }])?;
            }
            Ask::Insert(at) => {
                let tip = self.insertion_point(page, *at);
                self.add_marks(page, vec![caret(CommentKind::Insert, tip, words)])?;
            }
            Ask::Replace(rects) => {
                let last = rects.last().ok_or("nothing was selected.")?;
                let tip = Point { x: last.right, y: last.bottom };
                // In this order: the file ties a caret to the strike-out before it.
                self.add_marks(page, vec![
                    Annotation::StrikeOut { rects: rects.clone(), color: RED },
                    caret(CommentKind::Replace, tip, words),
                ])?;
            }
        }
        Ok("comment added — `undo` takes it off.".into())
    }

    /// `marks` on `page`, as one step to undo.
    pub(crate) fn add_marks(&mut self, page: usize, marks: Vec<Annotation>) -> Result<(), String> {
        let doc = self.tab_mut().doc.as_mut().ok_or("nothing open.")?;
        let commands = marks.into_iter().map(|annotation| Command::AddAnnotation { page_index: page, annotation }).collect();
        doc.session.execute(Command::Batch { commands }).map_err(|e| e.to_string())?;
        doc.rendered_is_stale();
        Ok(())
    }

    /// The topmost comment under `at`, and whether it is the end of a callout's
    /// line that is.
    fn comment_at(&self, page: usize, at: AppPoint) -> Option<(Annotation, bool)> {
        let marks = self.tab().doc.as_ref()?.session.annotations(page).ok()?;
        marks.into_iter().rev().find_map(|m| {
            let near = |t: Point| (t.x - at.x as f32).hypot(t.y - at.y as f32) <= TIP_REACH;
            let tip = tip_of(&m.annotation).is_some_and(near);
            (tip || grips(&m.annotation).iter().any(|r| within(r, at, 2.0))).then_some((m.annotation, tip))
        })
    }

    /// The place in the page's list of the topmost comment under `at`, marked words and
    /// pencil lines too.
    pub(crate) fn comment_under(&self, page: usize, at: AppPoint) -> Option<usize> {
        let marks = self.tab().doc.as_ref()?.session.annotations(page).ok()?;
        let n = marks.iter().rposition(|m| {
            let reach = match &m.annotation {
                Annotation::Highlight { rects, .. } | Annotation::Underline { rects, .. } | Annotation::StrikeOut { rects, .. } | Annotation::Squiggly { rects, .. } => rects.clone(),
                Annotation::Ink { strokes, .. } => strokes.iter().flat_map(|s| crate::measuring::along(s)).collect(),
                other => grips(other),
            };
            reach.iter().any(|r| within(r, at, 2.0))
        })?;
        with_partner(&marks, n).first().copied()
    }

    pub(crate) fn undo_generation(&self) -> u64 {
        self.tab().doc.as_ref().map_or(0, |d| d.session.undo_generation())
    }

    /// Where the comment picked is in the page's list now.
    pub(crate) fn selected_comment(&self) -> Option<(usize, Vec<IndexedAnnotation>, usize)> {
        let held = self.tab().selection.comment_selected.as_ref()?;
        let marks = self.tab().doc.as_ref()?.session.annotations(held.page).ok()?;
        let n = marks.iter().position(|m| m.annotation == held.mark)?;
        Some((held.page, marks, n))
    }

    /// Where `mark` is in the engine's own list of the page now.
    pub(crate) fn index_of(&self, page: usize, mark: &Annotation) -> Result<usize, String> {
        let marks = self.tab().doc.as_ref().ok_or("nothing open.")?.session.annotations(page).map_err(|e| e.to_string())?;
        let found = marks.into_iter().find(|m| m.annotation == *mark).map(|m| m.index);
        found.ok_or_else(|| "that comment has changed since — open it again.".into())
    }

    /// Open the words of a placed comment again, where they were typed.
    fn open_comment(&mut self, page: usize, mark: Annotation) -> Result<String, String> {
        let ask = match &mark {
            Annotation::Measure { .. } => return Err("a measurement's figure comes from the page's scale, so it is not typed.".into()),
            Annotation::Comment { what: CommentKind::Textbox | CommentKind::Callout, rect, text, words, look, .. } => {
                let corner = |x: f32, y: f32| AppPoint::new(x as f64, y as f64);
                self.begin_text_box(page, corner(rect.left, rect.top), corner(rect.right, rect.bottom))?;
                let (align, rich) = box_look(look, text, words);
                let open = self.tab_mut().edit.new_text_box.as_mut().ok_or("nothing open.")?;
                open.buffer = text.clone();
                (open.align, open.rich) = (align, rich);
                open.comment = Some(tip_of(&mark));
                open.edits = Some(mark);
                return Ok("change the words, then Add to Page. Escape leaves the comment as it was.".into());
            }
            Annotation::Comment { what: CommentKind::File, .. } => return self.ask_attached(page, mark),
            Annotation::Comment { what, .. } if what.is_shape() => Ask::Note(AppPoint::new(0.0, 0.0)),
            Annotation::Comment { what: CommentKind::Stamp, .. } => Ask::Stamp,
            Annotation::Comment { what: CommentKind::Article, rect, .. } => Ask::Article(*rect),
            Annotation::Comment { what: CommentKind::Replace, .. } => Ask::Replace(Vec::new()),
            Annotation::Comment { .. } => Ask::Insert(AppPoint::new(0.0, 0.0)),
            _ => Ask::Note(AppPoint::new(0.0, 0.0)),
        };
        let words = says(&mark).unwrap_or_default().to_owned();
        self.tab_mut().panels.pending_comment = Some(PendingComment { page, ask, words, focused: false, edits: Some(mark) });
        Ok("change what it says, then Change.".into())
    }

    fn reword(&mut self, page: usize, mark: &Annotation, words: &str) -> Result<String, String> {
        let index = self.index_of(page, mark)?;
        let command = match mark {
            Annotation::Comment { what: CommentKind::Stamp, rect, .. } => {
                let middle = AppPoint::new(((rect.left + rect.right) / 2.0) as f64, ((rect.top + rect.bottom) / 2.0) as f64);
                let stamp = self.stamp(page, middle, words)?;
                replaced(page, index, stamp)
            }
            _ => Command::RewordComment { page_index: page, index, text: words.into() },
        };
        let doc = self.tab_mut().doc.as_mut().ok_or("nothing open.")?;
        doc.session.execute(command).map_err(|e| e.to_string())?;
        doc.rendered_is_stale();
        Ok("comment changed — `undo` puts the old words back.".into())
    }

    /// The command that writes an open box: over the comment it was opened from,
    /// where it was.
    pub(crate) fn box_written(&self, open: &NewTextBox, written: Annotation) -> Result<Command, String> {
        let written = Self::box_as_comment(open, written);
        Ok(match &open.edits {
            Some(mark) => replaced(open.page, self.index_of(open.page, mark)?, written),
            None => Command::AddAnnotation { page_index: open.page, annotation: written },
        })
    }

    /// Pick a comment with a click; move it with a drag. `true` when the pointer
    /// was for one.
    pub(crate) fn interact_comments(
        &mut self,
        ui: &mut egui::Ui,
        response: &egui::Response,
        page: usize,
        at: AppPoint,
        pressed: AppPoint,
        view: crate::overlay::PageView,
        picked: Option<CommentSelected>,
    ) -> bool {
        // A handle of the shape already picked, before anything under it.
        // `picked` is what was before this press, which let go of it.
        let generation = self.undo_generation();
        let grabbed = picked.filter(|c| c.page == page && c.generation == generation && c.drag.is_none()).and_then(|c| {
            let (bounds, handles) = handles_of(&c.mark)?;
            Some((Self::nearest_handle(&handles, &bounds, pressed, view)?, c))
        });
        if let Some((handle, _)) = &grabbed {
            ui.output_mut(|o| o.cursor_icon = handle.cursor());
        }
        if let (Some((handle, held)), true) = (grabbed, response.drag_started()) {
            let drag = Some(Drag { from: pressed, by: (0.0, 0.0), tip: false, handle: Some(handle), keep: false });
            self.tab_mut().selection.comment_selected = Some(CommentSelected { drag, ..held });
        } else if response.clicked() || response.drag_started() {
            let spot = if response.clicked() { at } else { pressed };
            // Asked of what the worker has read, where it has: the engine takes
            // seconds over a heavy page.
            if self.page_facts(ui.ctx(), page).is_some_and(|facts| !facts.comment_at(spot)) {
                return false;
            }
            let Some((mark, tip)) = self.comment_at(page, spot) else { return false };
            // egui calls it a triple when any click, wherever it was, came just before.
            if response.double_clicked() || response.triple_clicked() {
                match self.open_comment(page, mark) {
                    Ok(said) => self.say_info(said),
                    Err(e) => self.say_error(e),
                }
                return true;
            }
            let drag = response.drag_started().then_some(Drag { from: pressed, by: (0.0, 0.0), tip, handle: None, keep: false });
            if drag.is_none() {
                let words = if let Annotation::Measure { label, .. } = &mark { Some(label.as_str()) } else { says(&mark) };
                let how = match &mark {
                    Annotation::Measure { .. } => "drag to move it, Delete takes it off.",
                    Annotation::Comment { what: CommentKind::File, .. } => "double-click to open it, drag to move it, Delete takes it off.",
                    Annotation::Comment { what: CommentKind::Replace, .. } => "double-click to change its words, Delete takes it off.",
                    Annotation::Comment { what, .. } if what.is_shape() => {
                        "drag its line to move it or a square to resize it, double-click to change its words, Delete takes it off."
                    }
                    _ => "drag to move it, double-click to change its words, Delete takes it off.",
                };
                self.say_info(match words {
                    Some(words) => format!("\"{words}\" — {how}"),
                    None => format!("comment selected — {how}"),
                });
            }
            let generation = self.undo_generation();
            let selection = &mut self.tab_mut().selection;
            selection.selected = None;
            selection.group.clear();
            selection.signature_selected = None;
            selection.placed_image_selected = None;
            selection.text_selection = None;
            selection.comment_selected = Some(CommentSelected { page, mark, generation, drag });
            if let Some(layer) = self.tab_mut().markup.existing_mut(page) {
                layer.clear_selection();
            }
            self.show_picked_in_list();
            if response.clicked() {
                return true;
            }
        }
        let shift = ui.input(|i| i.modifiers.shift);
        let Some(held) = self.tab_mut().selection.comment_selected.as_mut().filter(|c| c.page == page) else { return false };
        let Some(drag) = held.drag.as_mut() else { return false };
        if response.dragged() || response.drag_stopped() {
            let by = ((at.x - drag.from.x) as f32, (at.y - drag.from.y) as f32);
            drag.by = if shift && drag.handle.is_none() { Self::one_axis(by) } else { by };
            drag.keep = shift;
            let cursor = drag.handle.map_or(egui::CursorIcon::Grabbing, |h| h.cursor());
            ui.output_mut(|o| o.cursor_icon = cursor);
        }
        if response.drag_stopped() {
            let drag = *drag;
            held.drag = None;
            match self.move_comment(drag) {
                Ok(()) => {}
                Err(e) => self.say_error(e),
            }
        }
        true
    }

    /// Move the comment picked, or what it points at, or resize it, as one step to undo.
    fn move_comment(&mut self, mut drag: Drag) -> Result<(), String> {
        let (by, tip) = (drag.by, drag.tip);
        if by.0.abs() < 0.5 && by.1.abs() < 0.5 {
            return Ok(());
        }
        self.refresh_scales();
        let Some((page, marks, n)) = self.selected_comment() else {
            self.tab_mut().selection.comment_selected = None;
            return Err("that comment has changed — click it again.".into());
        };
        let mark = &marks[n].annotation;
        if matches!(mark, Annotation::Comment { what: CommentKind::Replace, .. }) {
            return Err("that belongs to the struck-out words beside it, so it stays with them.".into());
        }
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        // Never off the page, where nobody could pick it up again.
        let (w, h) = doc.strip.size_of(page).unwrap_or((612.0, 792.0));
        let spot = |x: f32, y: f32| Rect { left: x, top: y, right: x, bottom: y };
        let pulled = drag.handle.and_then(|h| handles_of(mark).map(|(bounds, _)| h.at(&bounds)));
        let r = match (pulled, tip_of(mark).filter(|_| tip)) {
            (Some((x, y)), _) => spot(x, y),
            (None, Some(t)) => spot(t.x, t.y),
            (None, None) => box_of(mark).ok_or("that is not a comment.")?,
        };
        let keep = |by: f32, from: f32, to: f32, size: f32| by.min(size - to).max(-from);
        let by = (keep(by.0, r.left, r.right, w), keep(by.1, r.top, r.bottom, h));
        drag.by = by;
        let index = marks[n].index;
        // A callout's line is a new shape, and a measurement's points and a shape's
        // are its own, so those are drawn again: a shape where it is in the list, and
        // the others at its end.
        let shape = matches!(mark, Annotation::Comment { what, .. } if what.is_shape());
        let redrawn = shape || tip_of(mark).is_some() || matches!(mark, Annotation::Measure { .. });
        let command = if redrawn {
            let mut moved = drag.on(mark).ok_or("that would leave nothing of it.")?;
            self.reread(page, mark, &mut moved);
            replaced(page, index, moved)
        } else {
            Command::MoveComment { page_index: page, index, by: Point { x: by.0, y: by.1 } }
        };
        doc.session.execute(command).map_err(|e| e.to_string())?;
        let now = doc.session.annotations(page).map_err(|e| e.to_string())?;
        let moved = if redrawn && !shape { now.last() } else { now.get(n) }.map(|m| m.annotation.clone());
        let generation = self.undo_generation();
        self.tab_mut().selection.comment_selected = moved.map(|mark| CommentSelected { page, mark, generation, drag: None });
        if let Some(doc) = &mut self.tab_mut().doc {
            doc.rendered_is_stale();
        }
        Ok(())
    }

    /// A measurement carried from one drawing on the page to another at a different
    /// scale: the old figure would be a wrong size there.
    fn reread(&self, page: usize, was: &Annotation, moved: &mut Annotation) {
        let start = |m: &Annotation| match m {
            Annotation::Measure { points, .. } => points.first().map(|p| AppPoint::new(p.x as f64, p.y as f64)),
            _ => None,
        };
        let (Some(from), Some(to)) = (start(was), start(moved)) else { return };
        let (here, there) = (self.scale_at(page, Some(from)), self.scale_at(page, Some(to)));
        if !there.is_calibrated() || (here.units_per_point() == there.units_per_point() && here.unit == there.unit) {
            return;
        }
        if let Annotation::Measure { what, points, label, units_per_point, unit, .. } = moved {
            let over: Vec<AppPoint> = points.iter().map(|p| AppPoint::new(p.x as f64, p.y as f64)).collect();
            *label = crate::measuring::reading(crate::measuring::as_shown(*what), &there, &over).render_value();
            (*units_per_point, *unit) = (there.units_per_point(), there.unit.clone());
        }
    }

    /// The Delete key on the comment picked; `false` when none is.
    pub(crate) fn delete_comment(&mut self) -> bool {
        let found = self.selected_comment();
        self.tab_mut().selection.comment_selected = None;
        let Some((page, marks, n)) = found else { return false };
        match self.remove_annotations_at(page, &with_partner(&marks, n)) {
            Ok(()) => {
                if let Some(doc) = &mut self.tab_mut().doc {
                    doc.rendered_is_stale();
                }
                self.say_info("comment removed — `undo` puts it back.");
            }
            Err(e) => self.say_error(e),
        }
        true
    }

    /// A box round the comment picked, and where a drag would put it.
    pub(crate) fn draw_comment_selection(&self, ui: &egui::Ui, page: usize, view: crate::overlay::PageView) {
        let on_screen = |p: Point| view.to_screen(AppPoint::new(p.x as f64, p.y as f64));
        let Some(held) = self.tab().selection.comment_selected.as_ref().filter(|c| c.page == page && c.generation == self.undo_generation()) else {
            if let Some([l, t, r, b]) = self.listed_box(page) {
                let r = egui::Rect::from_two_pos(on_screen(Point { x: l, y: t }), on_screen(Point { x: r, y: b }));
                ui.painter().rect_stroke(r.expand(2.0), 0.0, egui::Stroke::new(1.5, crate::theme::violet()), egui::StrokeKind::Outside);
            }
            return;
        };
        let outline = |mark: &Annotation, color: egui::Color32| {
            if let Annotation::Measure { what, points, .. } = mark {
                let mut line: Vec<egui::Pos2> = points.iter().map(|p| on_screen(*p)).collect();
                if *what == pdf_core::document::MeasureKind::Area {
                    line.extend(line.first().copied());
                }
                for p in &line {
                    ui.painter().circle_filled(*p, 4.0, color);
                }
                ui.painter().add(egui::Shape::line(line, egui::Stroke::new(2.5, color)));
            } else if let Some(r) = box_of(mark) {
                let r = egui::Rect::from_min_max(on_screen(Point { x: r.left, y: r.top }), on_screen(Point { x: r.right, y: r.bottom }));
                ui.painter().rect_stroke(r.expand(2.0), 0.0, egui::Stroke::new(1.5, color), egui::StrokeKind::Outside);
            }
            if let Some(tip) = tip_of(mark) {
                ui.painter().circle_filled(on_screen(tip), 4.0, color);
            }
        };
        match held.drag {
            Some(drag) => {
                let Some(going) = drag.on(&held.mark) else { return };
                outline(&going, crate::theme::violet_bright());
                if let Annotation::Comment { what: CommentKind::Callout, points, .. } = &going {
                    let line = points.iter().map(|p| on_screen(*p)).collect();
                    ui.painter().add(egui::Shape::line(line, egui::Stroke::new(1.5, crate::theme::violet_bright())));
                }
                // A shape's own line, as it will be.
                if let Annotation::Comment { what, rect, points, .. } = &going {
                    if what.is_shape() {
                        let line = crate::drawing::outline(*what, rect, points).into_iter().map(on_screen).collect();
                        ui.painter().add(egui::Shape::line(line, egui::Stroke::new(1.5, crate::theme::violet_bright())));
                    }
                }
            }
            None => {
                outline(&held.mark, crate::theme::violet());
                for (bounds, handle) in handles_of(&held.mark).into_iter().flat_map(|(b, all)| all.into_iter().map(move |h| (b, h))) {
                    let (x, y) = handle.at(&bounds);
                    Self::draw_resize_handle(ui.painter(), on_screen(Point { x, y }));
                }
            }
        }
    }

    /// The window that asks for a comment's words.
    pub(crate) fn draw_comment_prompt(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.tab_mut().panels.pending_comment.take() else { return };
        let (title, hint) = match pending.ask {
            Ask::Note(_) => ("Note", "What the note says"),
            Ask::Insert(_) => ("Insert Text", "The words to insert"),
            Ask::Replace(_) => ("Replace Text", "The words to put there instead"),
            Ask::Stamp => ("Stamp", "Or type your own"),
            Ask::Article(_) => ("Article Box", "The article's title"),
        };
        let editing = pending.edits.is_some();
        let mut open = true;
        let (mut add, mut cancel) = (false, false);
        egui::Window::new(title)
            .id(self.panel_id("comment-window"))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_pos(egui::pos2(80.0, 80.0))
            .show(ctx, |ui| {
                ui.set_width(300.0);
                let stamp = matches!(pending.ask, Ask::Stamp);
                if stamp {
                    ui.horizontal_wrapped(|ui| {
                        for name in STAMPS {
                            if ui.button(name).clicked() {
                                pending.words = name.into();
                                add = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                }
                let article = matches!(pending.ask, Ask::Article(_));
                if article {
                    ui.weak("Boxes with the same title are read as one article, in page order.");
                    ui.add_space(6.0);
                }
                let field = if stamp || article {
                    egui::TextEdit::singleline(&mut pending.words)
                } else {
                    egui::TextEdit::multiline(&mut pending.words).desired_rows(3).return_key(NEW_LINE)
                };
                let field = ui.add(field.desired_width(f32::INFINITY).hint_text(hint));
                // Once: the command box holds the keyboard until now.
                if !std::mem::replace(&mut pending.focused, true) {
                    field.request_focus();
                }
                add |= enter_applies(ui, &field);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    add |= ui.button(if editing { "Change" } else if stamp { "Place" } else { "Add" }).clicked();
                    cancel |= ui.button("Cancel").clicked();
                });
            });
        cancel |= !open || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if cancel {
            self.tab_mut().panels.kept_tool = None;
            return self.say_info(if editing { "the comment was left as it was." } else { "nothing was added." });
        }
        if add {
            match self.finish_comment(&pending) {
                Ok(said) => return self.say_info(said),
                Err(e) => self.say_error(e),
            }
        }
        self.tab_mut().panels.pending_comment = Some(pending);
    }
}
