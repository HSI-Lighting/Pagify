//! The Comment tab's own marks: what a click with each one places, the window
//! that asks for its words, and what a comment says when it is pointed at.
//!
//! Text Box and Callout are typed in the box Add Text uses, so their fonts,
//! wrapping and right-to-left words are the same. All of them are saved as the
//! standard comments other programs list — see `pdf_core::pdf::comment`.

use crate::{AppPoint, NewTextBox, PagifyApp};
use pagify_shell::verbs::CommentTool;
use pdf_core::command::Command;
use pdf_core::document::{Annotation, Color, CommentKind, IndexedAnnotation, Point, Rect, TextPart};

const RED: Color = Color { r: 214, g: 48, b: 49, a: 255 };
const BLUE: Color = Color { r: 43, g: 110, b: 224, a: 255 };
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
    }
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
            CommentTool::Stamp(None) | CommentTool::Replace | CommentTool::Pencil => return Err("that is not placed by a click.".into()),
        };
        self.tab_mut().panels.pending_comment = Some(PendingComment { page, ask, words: String::new(), focused: false });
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
        }
    }

    fn stamp_words(&mut self, page: usize, at: AppPoint, says: &str) -> Result<String, String> {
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
        self.add_marks(page, vec![Annotation::Comment {
            what: CommentKind::Stamp,
            rect,
            points: Vec::new(),
            text: says.into(),
            color,
            words: vec![TextPart { font, font_asset, size: SIZE, color, glyphs, scale_x: 1.0 }],
            rules: Vec::new(),
        }])?;
        Ok(format!("stamped \"{says}\" — click again for another, or Escape."))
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
            Some(PendingComment { page, ask: Ask::Replace(rects), words: String::new(), focused: false });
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
        match &pending.ask {
            Ask::Stamp => {
                let page = self.tab().view_state.page;
                self.arm_tool(crate::Tool::Comment(CommentTool::Stamp(Some(words.into()))), page);
                return Ok(format!("click where \"{words}\" goes."));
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
    fn add_marks(&mut self, page: usize, marks: Vec<Annotation>) -> Result<(), String> {
        let doc = self.tab_mut().doc.as_mut().ok_or("nothing open.")?;
        let commands = marks.into_iter().map(|annotation| Command::AddAnnotation { page_index: page, annotation }).collect();
        doc.session.execute(Command::Batch { commands }).map_err(|e| e.to_string())?;
        doc.rendered_is_stale();
        Ok(())
    }

    /// The window that asks for a comment's words.
    pub(crate) fn draw_comment_prompt(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.tab_mut().panels.pending_comment.take() else { return };
        let (title, hint) = match pending.ask {
            Ask::Note(_) => ("Note", "What the note says"),
            Ask::Insert(_) => ("Insert Text", "The words to insert"),
            Ask::Replace(_) => ("Replace Text", "The words to put there instead"),
            Ask::Stamp => ("Stamp", "Or type your own"),
        };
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
                let field = if stamp {
                    egui::TextEdit::singleline(&mut pending.words)
                } else {
                    egui::TextEdit::multiline(&mut pending.words).desired_rows(3)
                };
                let field = ui.add(field.desired_width(f32::INFINITY).hint_text(hint));
                // Once: the command box holds the keyboard until now.
                if !std::mem::replace(&mut pending.focused, true) {
                    field.request_focus();
                }
                // Enter is a new line in the longer ones.
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && (stamp || i.modifiers.command));
                add |= enter && (field.lost_focus() || field.has_focus());
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    add |= ui.button(if stamp { "Place" } else { "Add" }).clicked();
                    cancel |= ui.button("Cancel").clicked();
                });
            });
        cancel |= !open || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if cancel {
            return self.say_info("nothing was added.");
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
