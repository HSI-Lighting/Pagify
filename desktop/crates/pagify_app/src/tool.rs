//! The tool that is waiting for clicks: what it still wants, what to say
//! about it, and whether it stays armed once it has what it wanted.
//!
//! **Still in its current shape, not redesigned.** This is the state the
//! mentor's review calls tool-state sprawl — the fields `Tool` belongs with
//! (`editing_run`, `grab`, `handle`, `selected_*`, and the
//! rest) are still on `PagifyApp`/`DocTab`, not folded in here. `Tool`
//! itself was built up one slice at a time, from the big `PendingKind`
//! dispatch this file used to also define: `Draw` was the first kind that
//! ends on Enter rather than a fixed point count (see
//! `wants_points`/`ends_on_enter`); `Modify` was the first that wants
//! *objects* too (see `wants_objects`); `PickText`, the last of the
//! original 17 `PendingKind` variants, finished that migration and took
//! `PendingKind`/`Pending` down with it. `Markup`/`Link`/`MatchProperties`
//! moved in afterward from their own scattered fields (`markup_armed`,
//! `link_armed`, `match_properties_armed`/`match_properties_sample`) — the
//! first kinds resolved by a text selection rather than by collecting
//! clicks (see `wants_selection`), so `canvas.rs`'s own selection-drag
//! handling resolves them directly instead of through `take_pick`/
//! `resolve_tool`.
//!
//! `resolve_tool`'s own match over `Tool` moved into [`Tool::on_click`],
//! returning a [`ToolEffect`] for `picking.rs`'s `resolve_tool` to apply —
//! `canvas.rs`'s `draw_pending_preview` and its `drag_stopped` selection
//! block still match over `Tool` directly, the next two pieces of
//! `Pagify-Phase2-BigTasks.md` §2.3. [`ToolId`] is a
//! first, partial step on the *how*: `Tool::id()` returns it instead of a
//! bare ribbon-command string, so the ribbon-side half of "which button is
//! lit" is now the one place left that has to know the matching literal —
//! see its own doc for exactly how partial. This file used to be
//! `pending.rs`; renamed once `PendingKind`/`Pending` were gone and the
//! name no longer fit (and `tools.rs`, the mentor's own suggested name,
//! collides with `pagify_shell::tools`, already imported everywhere in
//! `main.rs`).

use crate::overlay::PageView;
use crate::{area_between, theme, Awaiting, PagifyApp};
use pagify_shell::command::Kind;
use pagify_shell::measure::{self, Calibration};
use pagify_shell::page_space::AppPoint;
use pagify_shell::tools;
use pagify_shell::verbs::{CommentTool, MeasureKind, Markup, Shape};

pub(crate) struct ArmedTool {
    pub(crate) kind: Tool,
    pub(crate) page: usize,
    pub(crate) objects: Vec<(usize, AppPoint)>,
    pub(crate) points: Vec<AppPoint>,
}

/// The measurement just finished, kept up on the page until the next measuring
/// click or Escape.
///
/// **Why it outlives the tool.** A distance finishes on its second click and
/// the tool immediately re-arms for the next one, so the preview disappears in
/// the same frame the answer arrives — the figure was only ever said into the
/// command history, which is folded away by default. From use this read as
/// "measure does nothing": no line, no number. PdfCraft leaves its last reading
/// beside the geometry for exactly this reason; Pagify keeps the drawn line and
/// its figure up the same way, and clears it when the next measurement starts.
///
/// Only for a page with no scale, whose figure means nothing real: once there is
/// one, the measurement is kept on the page itself — see `finish_measuring`.
#[derive(Debug, Clone)]
pub(crate) struct LastMeasure {
    pub(crate) page: usize,
    pub(crate) points: Vec<AppPoint>,
    /// The figure alone — `render_value`, not `render`: the warning sentence
    /// belongs in the status line beside it, not across the drawing.
    pub(crate) label: String,
    /// A distance is an open line; an area closes the ring back on itself.
    pub(crate) closed: bool,
}

/// A measurement's figure on the page: ink on a paper-coloured pill, so it
/// reads over whatever is being measured.
///
/// `at` is the pointer while a measurement is being placed, and the last corner
/// once it is finished. Offset right and below the way PdfCraft draws its own
/// reading, clear of the crosshair.
pub(crate) fn paint_measure_label(ui: &egui::Ui, at: egui::Pos2, text: &str) {
    let font = egui::FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), theme::ink());
    let origin = at + egui::vec2(14.0, 14.0);
    let pill = egui::Rect::from_min_size(origin, galley.size()).expand(4.0);
    ui.painter().rect_filled(pill, egui::CornerRadius::same(3), theme::paper());
    ui.painter().rect_stroke(
        pill,
        egui::CornerRadius::same(3),
        egui::Stroke::new(1.0, theme::violet_bright()),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(origin, galley, theme::ink());
}

#[derive(Debug, Clone)]
pub(crate) enum Tool {
    /// Where a drawn signature is to sit — on the line that is clicked.
    Signature,
    /// A decoded picture waiting for a point to be centred on.
    PlaceImage { rgba: Vec<u8>, width: u32, height: u32 },
    /// Two corners of a box brand new text is composed into — see
    /// [`crate::NewTextBox`].
    PlaceText,
    /// Two points a known real-world distance apart, used to scale every
    /// later measurement on this document. `None` asks for the distance once
    /// both points are down — see [`PendingScale`].
    Calibrate(Option<(f64, String)>),
    /// A point to put a tick, a cross or a dot at.
    Fill(pdf_core::document::FillMark),
    /// Two corners of an area whose contents are to be destroyed.
    Redact,
    /// Two corners of an area to paint over.
    ///
    /// **Covers; does not remove.** Kept apart from `Redact` for the same
    /// reason the verbs are: the difference is the whole point, and a flag
    /// on one is how somebody ends up with the other.
    Whiteout,
    /// Two corners of a box to draw while filling a form in.
    SignRectangle,
    /// The two ends of a line to rule while filling a form in.
    SignLine,
    /// Words waiting for a point to be written at.
    Write(String),
    Draw(DrawKind),
    /// Waiting for a click on a highlight, underline, strike-out or
    /// squiggle to take it off the page — what the Eraser arms when
    /// nothing drawn is selected. Stays in hand, so a run of marks can be
    /// rubbed out in a row.
    EraseMark,
    Measure(MeasureKind),
    /// One of the Comment tab's own tools — see [`crate::commenting`]. `Pencil` is
    /// never one: what it draws is a shape, [`DrawKind::Pencil`].
    Comment(CommentTool),
    Modify(tools::Pick),
    /// Two corners of an area to hide, sealed under a passcode.
    Lock,
    /// Two corners of what a crop keeps.
    CropArea,
    /// Two corners of a labelled region — see [`PendingArticleBox`] for the
    /// title, asked for once the area is drawn.
    ArticleBox,
    /// Waiting for a click on the words to change. The last `PendingKind`
    /// variant to move — `PendingKind`/`Pending` are gone now that it is
    /// empty.
    PickText,
    /// A highlighter, underline, strike-out or squiggle waiting for a text
    /// selection — resolved by a drag, not a click, so it never goes
    /// through `wants_points`/`take_pick` at all; see
    /// [`Self::wants_selection`].
    Markup(Markup),
    /// Waiting for a text selection to link. A selection already made is
    /// linked at once instead of arming this — see `begin_web_link`.
    Link,
    /// Waiting for a text selection to serve as Match Properties' own
    /// sample, once picked. While `sample` is held, completing a further
    /// selection is matched to it at once and the tool stays armed for the
    /// next one — carrying the sample here, rather than in a field beside
    /// `tool`, is what lets `tool.is_some()` alone answer "is Match
    /// Properties still in hand" across both the "waiting for a sample"
    /// and "has one, applying it" phases.
    MatchProperties { sample: Option<MatchPropertiesSample> },
}

impl Tool {
    /// How many points it still wants. `usize::MAX` means "until Enter".
    pub(crate) fn wants_points(&self) -> usize {
        match self {
            Tool::Signature
            | Tool::PlaceImage { .. }
            | Tool::Fill(_)
            | Tool::Write(_)
            | Tool::EraseMark
            | Tool::PickText => 1,
            Tool::PlaceText
            | Tool::Calibrate(_)
            | Tool::Redact
            | Tool::Whiteout
            | Tool::SignRectangle
            | Tool::SignLine
            | Tool::Lock
            | Tool::CropArea
            | Tool::ArticleBox => 2,
            Tool::Draw(DrawKind::Line | DrawKind::Circle | DrawKind::Rectangle | DrawKind::Arrow | DrawKind::Pencil) => 2,
            Tool::Comment(CommentTool::Note | CommentTool::Insert | CommentTool::Stamp(_) | CommentTool::Attach) => 1,
            Tool::Comment(CommentTool::Replace) => 0,
            Tool::Comment(CommentTool::Shape(Some(Shape::Polygon | Shape::Cloud | Shape::PolyLine))) => usize::MAX,
            Tool::Comment(_) => 2,
            Tool::Draw(DrawKind::Polyline | DrawKind::Spline | DrawKind::Cloud) => usize::MAX,
            Tool::Measure(MeasureKind::Distance) => 2,
            Tool::Measure(MeasureKind::Perimeter | MeasureKind::Area) => usize::MAX,
            Tool::Modify(pick) => pick.points,
            Tool::Markup(_) | Tool::Link | Tool::MatchProperties { .. } => 0,
        }
    }

    /// Whether typing is what this tool is for: letters then belong to its
    /// text, not to the command box.
    pub(crate) fn enters_text(&self) -> bool {
        matches!(
            self,
            Tool::PlaceText
                | Tool::PickText
                | Tool::Comment(CommentTool::Note | CommentTool::Textbox | CommentTool::Callout | CommentTool::Insert | CommentTool::Replace)
        )
    }

    /// How many objects it still wants, clicked before any points. Zero
    /// for every kind except `Modify`: fillet wants two objects clicked
    /// on, move wants two points, offset wants an object and then a point
    /// saying which side — objects and points are collected separately
    /// because they are not the same thing, and treating both as "clicks"
    /// is what made fillet perform a move.
    pub(crate) fn wants_objects(&self) -> usize {
        match self {
            Tool::Modify(pick) => pick.objects,
            _ => 0,
        }
    }

    /// Whether this kind answers with a measured figure rather than a change to
    /// the page.
    ///
    /// The bar keeps a measuring tool's last answer on screen beside its fresh
    /// prompt (`main.rs`), and `resolve_tool` re-arms it quietly so that answer
    /// is the last thing in the history instead of the prompt — see
    /// [`LastMeasure`].
    pub(crate) fn is_measuring(&self) -> bool {
        matches!(self, Tool::Measure(_))
    }

    /// Whether its points belong on the corners of the page's own drawing.
    pub(crate) fn measures_the_page(&self) -> bool {
        matches!(self, Tool::Measure(_) | Tool::Calibrate(_))
    }

    /// Whether Enter can end it early — true exactly when there is no
    /// fixed number of points to wait for.
    pub(crate) fn ends_on_enter(&self) -> bool {
        self.wants_points() == usize::MAX
    }

    /// What to say about what it is still waiting for. `objects_done`
    /// only ever varies `Modify`'s own answer — every other kind ignores
    /// it.
    pub(crate) fn prompt(&self, objects_done: usize, points_done: usize) -> String {
        match self {
            // Says where the click lands, because a signature that appears
            // above or below the line is the thing to get right first time.
            Tool::Signature => "signature: click the line to sign on".into(),
            Tool::PlaceImage { .. } => "click where the picture goes".into(),
            Tool::PlaceText => match points_done {
                0 => "text: first corner of the box".into(),
                _ => "text: opposite corner".into(),
            },
            Tool::Calibrate(_) => {
                if points_done == 0 {
                    "calibrate: click one end of something whose real length you know".into()
                } else {
                    "calibrate: click the other end".into()
                }
            }
            Tool::Fill(mark) => format!("fill: click where the {} goes", mark.describe()),
            Tool::Redact => match points_done {
                0 => "redact: first corner of the area to destroy".into(),
                _ => "redact: opposite corner".into(),
            },
            Tool::Whiteout => match points_done {
                0 => "whiteout: first corner — this covers, it does not remove".into(),
                _ => "whiteout: opposite corner".into(),
            },
            // Says which of the two rectangles/lines this is, because the
            // other one is a drawing that can be picked up again and this
            // one is not.
            Tool::SignRectangle => match points_done {
                0 => "rectangle: first corner — a mark on the form, not a drawing".into(),
                _ => "rectangle: opposite corner".into(),
            },
            Tool::SignLine => match points_done {
                0 => "line: from — a mark on the form, not a drawing".into(),
                _ => "line: to".into(),
            },
            Tool::Write(text) => {
                let short: String = text.chars().take(24).collect();
                format!(
                    "click where \"{short}{}\" goes",
                    if text.chars().count() > 24 { "…" } else { "" }
                )
            }
            Tool::Comment(tool) => match (tool, points_done) {
                (CommentTool::Note, _) => "note: click where it goes".into(),
                (CommentTool::Insert, _) => "insert text: click between the letters where the words go in".into(),
                (CommentTool::Stamp(_), _) => "stamp: click where it goes. Escape puts it down.".into(),
                (CommentTool::Callout, 0) => "callout: click what it points at".into(),
                (CommentTool::Callout, _) => "callout: click where its box goes".into(),
                (CommentTool::Textbox, 0) => "text box: first corner".into(),
                (CommentTool::Textbox, _) => "text box: opposite corner".into(),
                (CommentTool::AreaHighlight, 0) => "area highlight: first corner".into(),
                (CommentTool::AreaHighlight, _) => "area highlight: opposite corner".into(),
                (CommentTool::Replace, _) => "replace text — drag across the words to replace. Escape puts it down.".into(),
                (CommentTool::Attach, _) => "file: click where its paper clip goes".into(),
                (CommentTool::Shape(Some(shape)), n) => {
                    let name = crate::drawing::name_of(*shape).to_lowercase();
                    match (shape, n) {
                        (Shape::Rectangle | Shape::Oval, 0) => format!("{name}: first corner. Shift keeps it even."),
                        (Shape::Rectangle | Shape::Oval, _) => format!("{name}: opposite corner"),
                        (Shape::Polygon | Shape::Cloud | Shape::PolyLine, n) => {
                            format!("{name}: point {}{}", n + 1, if n > 1 { " — double-click or Enter ends it" } else { "" })
                        }
                        (_, 0) => format!("{name}: from. Shift keeps its angle straight."),
                        _ => format!("{name}: to"),
                    }
                }
                (CommentTool::Pencil | CommentTool::Shape(None) | CommentTool::Manage(_), _) => String::new(),
            },
            Tool::Draw(kind) => match (kind, points_done) {
                (DrawKind::Line, 0) => "line: from".into(),
                (DrawKind::Line, _) => "line: to".into(),
                (DrawKind::Circle, 0) => "circle: centre".into(),
                (DrawKind::Circle, _) => "circle: a point on it".into(),
                (DrawKind::Rectangle, 0) => "rectangle: first corner".into(),
                (DrawKind::Rectangle, _) => "rectangle: opposite corner".into(),
                (DrawKind::Pencil, _) => "pencil: press and draw. Escape puts it down.".into(),
                (DrawKind::Arrow, 0) => "arrow: from".into(),
                (DrawKind::Arrow, _) => "arrow: to — the point the head lands on".into(),
                (DrawKind::Polyline, n) => {
                    format!("polyline: point {} — Enter to finish", n + 1)
                }
                (DrawKind::Spline, n) => {
                    format!("spline: point {} — Enter to finish", n + 1)
                }
                // Foxit's Cloud is an irregular shape too: a ring of clicks,
                // closed back on the first. Enter is this app's "done" for
                // every open-ended pick, so it is the cloud's too.
                (DrawKind::Cloud, n) => {
                    format!("cloud: point {} — Enter to close", n + 1)
                }
            },
            Tool::EraseMark => {
                "click a highlight, underline, strike-out or measurement to erase it — Escape puts the eraser down".into()
            }
            Tool::Measure(MeasureKind::Distance) => {
                if points_done == 0 { "measure: from".into() } else { "measure: to".into() }
            }
            Tool::Measure(MeasureKind::Perimeter) => {
                format!("measure perimeter: point {} — Enter to finish", points_done + 1)
            }
            Tool::Measure(MeasureKind::Area) => {
                format!("measure area: corner {} — Enter to close", points_done + 1)
            }
            Tool::Modify(pick) => pick.prompt(objects_done, points_done),
            Tool::Lock => match points_done {
                0 => "lock: first corner of the area to hide".into(),
                _ => "lock: opposite corner".into(),
            },
            Tool::CropArea => match points_done {
                0 => "crop: first corner of what to keep".into(),
                _ => "crop: opposite corner".into(),
            },
            Tool::ArticleBox => match points_done {
                0 => "article box: first corner".into(),
                _ => "article box: opposite corner".into(),
            },
            Tool::PickText => "click the words to change".into(),
            Tool::Markup(kind) => format!(
                "{} — drag across the text to mark it. Escape puts it down.",
                match kind {
                    Markup::Highlight => "highlighter",
                    Markup::Underline => "underline",
                    Markup::StrikeOut => "strikeout",
                    Markup::Squiggly => "squiggly",
                }
            ),
            Tool::Link => "web link — drag across the text to link it (typed text works too, \
                            once it is on the page). Escape puts it down."
                .into(),
            Tool::MatchProperties { sample: None } => {
                "match properties — drag across the sample text to copy from. Escape puts it down.".into()
            }
            Tool::MatchProperties { sample: Some(_) } => {
                "match properties — drag across text to change it. Escape puts it down.".into()
            }
        }
    }

    /// Whether finishing it should arm it again — nearly all kinds do. A
    /// tool is something you pick up and keep using until you put it down;
    /// one that let go after a single line would mean a trip to the ribbon
    /// between every line, and a box would become four trips.
    /// `Fill`/`Redact`/`Whiteout`/`SignRectangle`/`SignLine`/`Lock`/
    /// all follow this: a run of stamps, redactions or form
    /// marks should not mean a trip to the ribbon between each one.
    ///
    /// The exceptions — `Signature`, `PlaceImage`, `PlaceText`, `Calibrate`
    /// — answer a question or place one thing to immediately adjust, not
    /// stamp a mark, so they stay `false`.
    ///
    /// **`PickText` is a deliberate reversal, not an exception.** It used
    /// to be one-shot, on the reasoning that picking a run opens an editor
    /// where the attention now belongs — but the attention belongs there
    /// only until the *next* word someone means to change, and every one
    /// after the first needed `edittext` retyped by hand to reach.
    /// Reported from use: editing a column of a datasheet field by field
    /// took a fresh `edittext` before every single one. Repeating here only
    /// matters together with `canvas.rs`'s own click-elsewhere handler,
    /// which re-arms and resolves a fresh pick at that same click — this
    /// is what lets that re-arm survive a click that lands on bare paper
    /// instead of another run, rather than putting the tool down right
    /// back where `edittext` would have to undo it.
    pub(crate) fn repeats(&self) -> bool {
        !matches!(
            self,
            Tool::Signature
                | Tool::PlaceImage { .. }
                | Tool::PlaceText
                | Tool::Calibrate(_)
                // These hand over to a box or a window to type in. Arming a tool
                // shuts that window, so `kept_tool` brings back the ones that stay.
                | Tool::ArticleBox
                | Tool::Comment(CommentTool::Textbox | CommentTool::Callout | CommentTool::Note | CommentTool::Insert | CommentTool::Attach)
        )
    }

    /// The identity that arms this, so its ribbon button can show itself
    /// lit while it is waiting for its clicks. `None` where no button arms
    /// it — a pick started from a typed command with no ribbon equivalent
    /// has nothing to light up. `PlaceImage` has never lit a button: it
    /// names a file, not a repeatable command.
    ///
    /// Returns a [`ToolId`], not a bare string — see its own doc for why
    /// (DESIGN_REVIEW.md §2.8.4: comparing bare strings between here and
    /// the ribbon table let either side drift with a typo nothing caught).
    pub(crate) fn id(&self) -> Option<ToolId> {
        match self {
            Tool::Signature => Some(ToolId::Signature),
            Tool::PlaceImage { .. } => None,
            Tool::PlaceText => Some(ToolId::AddText),
            Tool::Calibrate(_) => Some(ToolId::Calibrate),
            // No ribbon button lights up per mark; the tool is one word
            // with an argument.
            Tool::Fill(_) => None,
            Tool::Redact => Some(ToolId::Redact),
            Tool::Whiteout => Some(ToolId::Whiteout),
            Tool::SignRectangle => Some(ToolId::SignRectangle),
            Tool::SignLine => Some(ToolId::SignLine),
            Tool::Write(_) => Some(ToolId::AddText),
            Tool::Draw(DrawKind::Line) => Some(ToolId::Line),
            Tool::Draw(DrawKind::Circle) => Some(ToolId::Circle),
            Tool::Draw(DrawKind::Polyline) => Some(ToolId::Polyline),
            Tool::Draw(DrawKind::Rectangle) => None,
            Tool::Draw(DrawKind::Arrow) => Some(ToolId::Arrow),
            Tool::Draw(DrawKind::Spline) => Some(ToolId::Spline),
            Tool::Draw(DrawKind::Cloud) => Some(ToolId::Cloud),
            Tool::Draw(DrawKind::Pencil) => Some(ToolId::Pencil),
            Tool::Comment(tool) => Some(match tool {
                CommentTool::Note => ToolId::Note,
                CommentTool::AreaHighlight => ToolId::AreaHighlight,
                CommentTool::Textbox => ToolId::Textbox,
                CommentTool::Callout => ToolId::Callout,
                CommentTool::Stamp(_) => ToolId::Stamp,
                CommentTool::Insert => ToolId::InsertText,
                CommentTool::Replace => ToolId::ReplaceText,
                CommentTool::Pencil => ToolId::Pencil,
                CommentTool::Shape(_) => ToolId::Shape,
                CommentTool::Attach => ToolId::AttachFile,
                CommentTool::Manage(_) => return None,
            }),
            Tool::EraseMark => Some(ToolId::EraseMark),
            Tool::Measure(MeasureKind::Distance) => Some(ToolId::MeasureDistance),
            Tool::Measure(MeasureKind::Perimeter) => Some(ToolId::MeasurePerimeter),
            Tool::Measure(MeasureKind::Area) => Some(ToolId::MeasureArea),
            Tool::Modify(_) => None,
            Tool::Lock => Some(ToolId::Lock),
            // Its button opens the window this hands back to.
            Tool::CropArea => None,
            Tool::ArticleBox => Some(ToolId::ArticleBox),
            Tool::PickText => Some(ToolId::EditText),
            Tool::Markup(kind) => Some(match kind {
                Markup::Highlight => ToolId::Highlight,
                Markup::Underline => ToolId::Underline,
                Markup::StrikeOut => ToolId::StrikeOut,
                Markup::Squiggly => ToolId::Squiggly,
            }),
            Tool::Link => Some(ToolId::Link),
            Tool::MatchProperties { .. } => Some(ToolId::MatchProperties),
        }
    }

    /// Resolved by a text selection (a drag), not by collecting clicks —
    /// `Markup`/`Link`/`MatchProperties`, the three kinds `canvas.rs`'s own
    /// selection-drag handling resolves directly rather than through
    /// `take_pick`/`resolve_tool`. Used to keep those three out of the
    /// click/drag-to-points gesture handling built for every other kind,
    /// and to exempt them from the page-binding a part-way point/object
    /// pick needs (they never collect either, so there is nothing to bind).
    pub(crate) fn wants_selection(&self) -> bool {
        matches!(self, Tool::Markup(_) | Tool::Link | Tool::MatchProperties { .. } | Tool::Comment(CommentTool::Replace))
    }

    /// Whether the pointer should be pulled to nearby geometry.
    ///
    /// **Only while a tool is placing points.** Snapping, ortho and the
    /// grid exist to put a line exactly on the end of another line;
    /// applied to ordinary clicking they drag the pointer away from
    /// whatever the user was aiming at — a word, a run to edit, somebody
    /// else's highlight — and the page feels like it is fighting them. A
    /// calibration, draw or measure point is placing a point on known
    /// geometry, unlike a signature, picture or text box's corner, which
    /// is just "about here" — and picking a run of text is not placing a
    /// point at all: it means "the words there", and the nearest drawn
    /// line has nothing to do with it.
    pub(crate) fn wants_snapping(&self) -> bool {
        !matches!(self, Tool::Draw(DrawKind::Pencil))
            && matches!(self, Tool::Calibrate(_) | Tool::Draw(_) | Tool::Measure(_) | Tool::Modify(_))
    }

    /// Whether cancelling this kind mid-collection should drop the markup
    /// undo step it opened (see `Layer::forget_last_step`) — true for every
    /// kind that writes into the markup layer as it collects points/objects,
    /// false for the kinds that only ever produce a single committed write
    /// at the end (nothing opened yet to forget).
    pub(crate) fn cancel_drops_checkpoint(&self) -> bool {
        !matches!(
            self,
            Tool::Signature
                | Tool::PlaceImage { .. }
                | Tool::PlaceText
                | Tool::Calibrate(_)
                | Tool::Fill(_)
                | Tool::Redact
                | Tool::Whiteout
                | Tool::Comment(_)
        )
    }
}

/// What resolving a tool's pick, or cancelling it, should cause — the
/// `on_click`/`on_cancel` this file does not have yet (DESIGN_REVIEW.md
/// §3.2) are meant to return this instead of each `resolve_tool` arm
/// calling `self.say_info`/`self.say_error`/`arm_tool` directly. The
/// caller that applies a `ToolEffect` — today still `resolve_tool`
/// itself, mid-migration — is meant to be the *only* place left that
/// does any of those four things, so a misapplied effect is one bug to
/// find instead of twenty arms to re-audit.
///
/// The re-arm decision (`repeats()`, quietly after a failure) is generic
/// across every kind alike, so it is not one of these — it stays in
/// `resolve_tool`'s own tail, which keeps its own clone of the armed
/// `Tool` from before calling `on_click` for exactly that purpose. Most
/// of today's arms reduce to "said an outcome" — `Say` alone covers all
/// of those; only `Lock` and `ArticleBox` hand off to a dialog instead
/// of saying anything.
#[derive(Debug)]
pub(crate) enum ToolEffect {
    /// Nothing to say, nothing to open — added once `on_pointer`'s
    /// `Markup`/`Link` arms proved `Say` alone could not express "do the
    /// thing, which already handles its own error, and say nothing more."
    /// Forcing those through `Say(Kind::Info, String::new())` instead would
    /// have called `say_info("")`, which is not the same as not calling it
    /// — the collapsed command bar prints the last thing said, and an
    /// empty one would blank out whatever was there before.
    None,
    /// A result to say — `Kind::Info` for `Ok`, `Kind::Error` for `Err`,
    /// exactly as `resolve_tool`'s tail does today.
    Say(Kind, String),
    /// Put the tool down and say "cancelled." — `on_cancel`'s default,
    /// for every kind that does not need its own wording.
    Cancelled,
    /// Lock's hand-off: an area is drawn, and a passcode to seal it under
    /// is asked for before anything is actually locked. Carries the same
    /// `Awaiting::Lock` value `ask_or_reuse_passcode` already takes today
    /// — reused rather than re-split into its own fields, since nothing
    /// else needs those fields apart from that call.
    OpenPasscodePrompt(Awaiting),
    /// ArticleBox's hand-off: an area is drawn, and the title that names
    /// it is asked for next, in `pending_comment`.
    OpenArticleBoxPrompt(PendingArticleBox),
    /// Calibrate's hand-off: two points are down, and the real length between
    /// them is asked for next.
    OpenScalePrompt(PendingScale),
    /// Enter on a kind that ends on it, once it has the points it needs:
    /// the caller runs the same `resolve_tool` a click would. Returned only
    /// by [`Tool::on_key`]; `on_click` never produces it.
    Finish,
}

/// A key a tool answers to beyond the frame's global shortcuts — the last
/// piece of DESIGN_REVIEW.md §3.2's `on_key`/`on_cancel` pair. `Cancel`
/// maps onto [`Tool::on_cancel`]; `Finish` is the `closeable` check
/// `main.rs` used to make inline against `ends_on_enter()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolKey {
    /// Enter — finish a shape whose point count is open-ended.
    Finish,
    /// Escape — put the tool down.
    #[allow(dead_code)]
    Cancel,
}

impl Tool {
    /// Carries out whatever `take_pick` has finished collecting objects and
    /// points for — `resolve_tool`'s own match (`picking.rs`), moved here
    /// per `Pagify-Phase2-BigTasks.md` §2.3 steps 2–3. Takes `self` by
    /// value, not `&self`: every arm that used to clone out of `&armed.kind`
    /// (`PlaceImage`'s `rgba`, `Write`'s `String`) now just
    /// binds it directly.
    ///
    /// **Does not decide whether to re-arm.** `repeats()`/"quietly after a
    /// failure" is the same generic check for every kind alike — not this
    /// arm's own business — so it stays in `resolve_tool`'s own tail, which
    /// keeps its own clone of the armed `Tool` from before calling this,
    /// taken for exactly that purpose. Only `Say`'s `Kind::Error` vs
    /// everything else tells that tail whether the click failed.
    ///
    /// `Lock`/`ArticleBox` return early with their dialog hand-off instead
    /// of falling through to the final `Say` — they have nothing to say
    /// themselves (today's arms produce `Ok(String::new())` for exactly
    /// this reason), and the resolve_tool tail's rearm step still runs
    /// after either effect, unconditioned on which one came back.
    pub(crate) fn on_click(
        self,
        app: &mut PagifyApp,
        page: usize,
        objects: Vec<(usize, AppPoint)>,
        points: Vec<AppPoint>,
    ) -> ToolEffect {
        let height = app
            .tab_mut()
            .doc
            .as_ref()
            .and_then(|d| d.strip.size_of(page))
            .map(|(_, h)| h as f64)
            .unwrap_or(792.0);
        let outcome: Result<String, String> = match self {
            Tool::Signature => match points.first().copied() {
                Some(at) => app.place_signature(page, at),
                None => Err("signature: nowhere was clicked.".into()),
            },
            Tool::PlaceImage { rgba, width, height: img_height } => match points.first().copied() {
                Some(at) => app.place_image_at(page, at, rgba, width, img_height),
                None => Err("nowhere to place the picture.".into()),
            },
            Tool::PlaceText => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => app.begin_text_box(page, *a, *b),
                _ => Err("text: two corners are needed.".into()),
            },
            Tool::Calibrate(known) => match (points.first(), points.get(1), known) {
                (Some(a), Some(b), None) if measure::distance(*a, *b) >= 1e-6 => {
                    let last = app.scale_at(page, Some(*a));
                    let unit = if last.is_calibrated() { last.unit.clone() } else { "m".into() };
                    return ToolEffect::OpenScalePrompt(PendingScale {
                        page,
                        from: *a,
                        to: *b,
                        length: String::new(),
                        unit,
                        focused: false,
                        this_page_only: false,
                    });
                }
                (Some(_), Some(_), None) => Err("calibrate: those two points are the same place".into()),
                (Some(a), Some(b), Some((distance, unit))) => match Calibration::from_two_points(*a, *b, distance, &unit) {
                    Ok(calibration) => app.keep_scale(&calibration, None),
                    Err(e) => Err(e),
                },
                _ => Err("calibrate: two points are needed.".into()),
            },
            Tool::Fill(mark) => match points.first().copied() {
                Some(at) => app.stamp_mark(page, mark, at),
                None => Err("fill: nowhere was clicked.".into()),
            },
            Tool::Redact => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => app.redact(page, *a, *b),
                _ => Err("redact: two corners are needed.".into()),
            },
            Tool::Whiteout => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => app.whiteout(page, *a, *b),
                _ => Err("whiteout: two corners are needed.".into()),
            },
            Tool::SignRectangle => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => app.stamp_box(page, *a, *b),
                _ => Err("rectangle: two corners are needed.".into()),
            },
            Tool::SignLine => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => app.stamp_line(page, *a, *b),
                _ => Err("line: two ends are needed.".into()),
            },
            Tool::Write(text) => match points.first().copied() {
                Some(at) => app.write_text_at(page, at, &text),
                None => Err("nowhere to write.".into()),
            },
            Tool::Draw(kind) => Self::draw_clicked(app, page, kind, &points, height),
            Tool::EraseMark => match points.first().copied() {
                Some(at) => app.erase_mark_at(page, at),
                None => Err("nothing was clicked.".into()),
            },
            Tool::Measure(kind) => app.finish_measuring(kind, page, points),
            Tool::Comment(tool) => app.place_comment(tool, page, &points),
            Tool::Modify(pick) => Self::modify_clicked(app, page, pick, &objects, &points, height),
            Tool::Lock => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => match area_between(*a, *b) {
                    // The passcode is asked for *after* the area is drawn,
                    // so it is typed once and used immediately rather than
                    // being held while the user aims.
                    Some(area) => {
                        return ToolEffect::OpenPasscodePrompt(Awaiting::Lock {
                            page,
                            shapes: vec![area],
                            require_complete: true,
                        });
                    }
                    None => Err("lock: that area has no size.".into()),
                },
                _ => Err("lock: two corners are needed.".into()),
            },
            Tool::CropArea => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => app.crop_area_drawn(page, *a, *b),
                _ => Err("crop: two corners are needed.".into()),
            },
            Tool::ArticleBox => match (points.first(), points.get(1)) {
                (Some(a), Some(b)) => match area_between(*a, *b) {
                    Some(rect) => {
                        return ToolEffect::OpenArticleBoxPrompt(PendingArticleBox {
                            page,
                            rect,
                            title: String::new(),
                        });
                    }
                    None => Err("article box: that area has no size.".into()),
                },
                _ => Err("article box: two corners are needed.".into()),
            },
            Tool::PickText => match points.first().copied() {
                Some(at) => {
                    let said = app.pick_text_run(page, at);
                    let axis = app.editing_axis(page);
                    let level = app.on_level(page, axis, |app| {
                        let p = pdf_core::document::Point { x: at.x as f32, y: at.y as f32 };
                        app.tab().doc.as_ref().map(|d| d.session.level_point(page, p))
                    });
                    if let Some(edit) = app.tab_mut().edit.editing_run.as_mut().filter(|e| e.page == page && !e.focused) {
                        edit.caret_at = level.map(|p| AppPoint::new(p.x as f64, p.y as f64));
                    }
                    said
                }
                None => Err("nothing was clicked.".into()),
            },
            // Resolved by a text-selection drag, not by `take_pick`'s
            // click/object collection — see `wants_selection`'s own doc.
            // `on_click` should never see one of these three.
            Tool::Markup(_) | Tool::Link | Tool::MatchProperties { .. } => {
                unreachable!("Markup/Link/MatchProperties resolve by selection, never by on_click")
            }
        };
        match outcome {
            Ok(said) => ToolEffect::Say(Kind::Info, said),
            Err(problem) => ToolEffect::Say(Kind::Error, problem),
        }
    }

    /// The drawing tools' click outcome, moved out of `on_click` whole: the
    /// draw-kind match plus the layer checkpoint and forget-on-failure.
    fn draw_clicked(
        app: &mut PagifyApp,
        page: usize,
        kind: DrawKind,
        points: &[AppPoint],
        height: f64,
    ) -> Result<String, String> {
                let draw_fill = app.prefs_state.draw_fill;
                let layer = app.tab_mut().markup.page(page, height);
                layer.begin("draw");
                let space = layer.space();
                let p: Vec<cad_kernel::Vec2> = points.iter().map(|q| space.to_kernel(*q)).collect();
                let draw_outcome: Result<String, String> = match kind {
                    DrawKind::Line => {
                        layer.add(cad_kernel::Geom::Line(cad_kernel::Line { a: p[0], b: p[1] }));
                        Ok("line added.".into())
                    }
                    DrawKind::Circle => {
                        let radius = (p[1] - p[0]).len();
                        if radius < 1e-6 {
                            Err("circle: that radius is zero.".into())
                        } else {
                            let index = layer.add(cad_kernel::Geom::Circle(cad_kernel::Circle {
                                center: p[0],
                                radius,
                            }));
                            if draw_fill {
                                layer.set_filled(index, true);
                            }
                            Ok(if draw_fill { "filled circle added." } else { "circle added." }.into())
                        }
                    }
                    DrawKind::Rectangle => {
                        let (a, b) = (p[0], p[1]);
                        let corners = [
                            a,
                            cad_kernel::Vec2::new(b.x, a.y),
                            b,
                            cad_kernel::Vec2::new(a.x, b.y),
                        ];
                        let index = layer.add(cad_kernel::Geom::Polyline(cad_kernel::Polyline {
                            vertices: corners
                                .iter()
                                .map(|v| cad_kernel::PolyVertex { pos: *v, bulge: 0.0 })
                                .collect(),
                            closed: true,
                            widths: Vec::new(),
                        }));
                        if draw_fill {
                            layer.set_filled(index, true);
                        }
                        Ok(if draw_fill { "filled rectangle added." } else { "rectangle added." }.into())
                    }
                    DrawKind::Polyline | DrawKind::Pencil => {
                        if p.len() < 2 {
                            Err("polyline: needs at least two points.".into())
                        } else {
                            layer.add(cad_kernel::Geom::Polyline(cad_kernel::Polyline {
                                vertices: p
                                    .iter()
                                    .map(|v| cad_kernel::PolyVertex { pos: *v, bulge: 0.0 })
                                    .collect(),
                                closed: false,
                                widths: Vec::new(),
                            }));
                            Ok(match kind {
                                DrawKind::Pencil => "pencil line added.".into(),
                                _ => format!("polyline of {} points added.", p.len()),
                            })
                        }
                    }
                    DrawKind::Arrow => {
                        let index = layer
                            .add(cad_kernel::Geom::Line(cad_kernel::Line { a: p[0], b: p[1] }));
                        layer.set_arrow_ends(index, false, true);
                        Ok("arrow added.".into())
                    }
                    DrawKind::Spline => {
                        // A degree-3 B-spline needs more control points than
                        // its degree, so four is the least that makes a real
                        // curve.
                        if p.len() < 4 {
                            Err("spline: needs at least four points.".into())
                        } else {
                            let count = p.len();
                            layer.add(cad_kernel::Geom::Spline(cad_kernel::Spline::new_bspline(
                                3, p,
                            )));
                            Ok(format!("spline of {count} points added."))
                        }
                    }
                    // Foxit's Cloud markup: the clicked ring, with every edge
                    // drawn as outward scallops. `pagify_shell::cloud` turns
                    // the ring into ordinary points, so what is stored is a
                    // plain closed polyline — selectable, movable, saved and
                    // reopened like any other drawn shape.
                    DrawKind::Cloud => {
                        if p.len() < 3 {
                            Err("cloud: needs at least three points.".into())
                        } else {
                            let ring = pagify_shell::cloud::outline(&p);
                            if ring.len() < 3 {
                                Err("cloud: those points enclose no area.".into())
                            } else {
                                let count = ring.len();
                                layer.add(cad_kernel::Geom::Polyline(cad_kernel::Polyline {
                                    vertices: ring
                                        .into_iter()
                                        .map(|pos| cad_kernel::PolyVertex { pos, bulge: 0.0 })
                                        .collect(),
                                    closed: true,
                                    widths: Vec::new(),
                                }));
                                Ok(format!("cloud of {count} points added."))
                            }
                        }
                    }
                };
                // Close the checkpoint a draw opened, and drop it if the
                // draw refused, so a failed draw leaves no half-made step
                // in the undo history.
                if let Some(layer) = app.tab_mut().markup.existing_mut(page) {
                    layer.end();
                    if draw_outcome.is_err() {
                        layer.forget_last_step();
                    }
                }
                draw_outcome
    }

    /// The object-picking tools' click outcome, moved out of `on_click`
    /// whole: the picked objects and points mapped into kernel space and run.
    fn modify_clicked(
        app: &mut PagifyApp,
        page: usize,
        pick: tools::Pick,
        objects: &[(usize, AppPoint)],
        points: &[AppPoint],
        height: f64,
    ) -> Result<String, String> {
                let layer = app.tab_mut().markup.page(page, height);
                let space = layer.space();
                let objects: Vec<(usize, cad_kernel::Vec2)> =
                    objects.iter().map(|(i, at)| (*i, space.to_kernel(*at))).collect();
                let points: Vec<cad_kernel::Vec2> =
                    points.iter().map(|q| space.to_kernel(*q)).collect();
                tools::run(layer, pick.op, &objects, &points)
    }


    /// The shape a half-finished tool would make, following the pointer —
    /// `canvas.rs`'s own `draw_pending_preview` match, moved here per
    /// `Pagify-Phase2-BigTasks.md` §2.3 step 4. Reads `self` rather than
    /// consuming it, unlike `on_click`: nothing here needs to move data out
    /// of a kind, only look at it. `app` is only for the one arm
    /// (`Signature`) that calls back into an existing `&mut self` method
    /// rather than drawing directly.
    pub(crate) fn preview(
        &self,
        app: &mut PagifyApp,
        ui: &mut egui::Ui,
        page: usize,
        view: PageView,
        points: &[AppPoint],
        at: AppPoint,
    ) {
        match self {
            Tool::Signature => app.draw_signature_preview(ui, view, at),
            // A tick, cross or dot, an image, or written words, is placed
            // on a single click — nothing to draw before it lands. Eraser
            // and PickText are both click-to-pick against existing
            // geometry, not a shape drawn fresh, so neither previews.
            // Modify picks existing geometry too.
            Tool::PlaceImage { .. }
            | Tool::Fill(_)
            | Tool::Write(_)
            | Tool::EraseMark
            | Tool::Modify(_)
            | Tool::PickText
            | Tool::Comment(CommentTool::Note | CommentTool::Insert | CommentTool::Stamp(_) | CommentTool::Replace | CommentTool::Pencil | CommentTool::Attach | CommentTool::Manage(_) | CommentTool::Shape(None)) => {}
            Tool::Comment(CommentTool::Shape(Some(shape))) => app.preview_shape(ui, *shape, view, points, at),
            // A box, violet.
            Tool::PlaceText
            | Tool::Whiteout
            | Tool::SignRectangle
            | Tool::Draw(DrawKind::Rectangle)
            | Tool::Lock
            | Tool::Comment(CommentTool::Textbox | CommentTool::AreaHighlight)
            | Tool::CropArea
            | Tool::ArticleBox => {
                if let Some(first) = points.first().copied() {
                    ui.painter().rect_stroke(
                        egui::Rect::from_two_pos(view.to_screen(first), view.to_screen(at)),
                        egui::CornerRadius::ZERO,
                        egui::Stroke::new(1.0, theme::violet_bright()),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            // The one that destroys, in its own colour.
            Tool::Redact => {
                if let Some(first) = points.first().copied() {
                    ui.painter().rect_stroke(
                        egui::Rect::from_two_pos(view.to_screen(first), view.to_screen(at)),
                        egui::CornerRadius::ZERO,
                        egui::Stroke::new(1.0, theme::danger()),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            // A line, violet. A distance measurement also puts its live figure
            // beside the pointer, so the answer is readable while aiming, not
            // only after the second click — PdfCraft reads the same way.
            Tool::Calibrate(_)
            | Tool::SignLine
            | Tool::Comment(CommentTool::Callout)
            | Tool::Draw(DrawKind::Line)
            | Tool::Measure(MeasureKind::Distance) => {
                if let Some(first) = points.first().copied() {
                    ui.painter().line_segment(
                        [view.to_screen(first), view.to_screen(at)],
                        egui::Stroke::new(1.0, theme::violet_bright()),
                    );
                    if matches!(self, Tool::Measure(MeasureKind::Distance)) {
                        let label = measure::measure_distance(
                            &app.scale_at(page, Some(first)),
                            first,
                            at,
                        )
                        .render_value();
                        paint_measure_label(ui, view.to_screen(at), &label);
                    }
                }
            }
            Tool::Draw(DrawKind::Circle) => {
                if let Some(first) = points.first().copied() {
                    let radius = (view.to_screen(first) - view.to_screen(at)).length();
                    ui.painter().circle_stroke(
                        view.to_screen(first),
                        radius,
                        egui::Stroke::new(1.0, theme::violet_bright()),
                    );
                }
            }
            Tool::Draw(DrawKind::Arrow) => {
                if let Some(first) = points.first().copied() {
                    let (from, to) = (view.to_screen(first), view.to_screen(at));
                    let stroke = egui::Stroke::new(1.0, theme::violet_bright());
                    ui.painter().line_segment([from, to], stroke);
                    if let Some(tri) = pagify_shell::commit::arrowhead_triangle(
                        cad_kernel::Vec2::new(from.x as f64, from.y as f64),
                        cad_kernel::Vec2::new(to.x as f64, to.y as f64),
                    ) {
                        let poly: Vec<egui::Pos2> =
                            tri.iter().map(|v| egui::Pos2::new(v.x as f32, v.y as f32)).collect();
                        ui.painter().add(egui::Shape::convex_polygon(
                            poly,
                            theme::violet_bright(),
                            egui::Stroke::NONE,
                        ));
                    }
                }
            }
            // The cloud being drawn, scalloped exactly as the finished one
            // will be: the points already clicked plus the pointer. Fewer
            // than three points is not a ring yet, so it trails like a
            // polyline until there is something to close.
            Tool::Draw(DrawKind::Cloud) => {
                let mut ring_points: Vec<AppPoint> = points.to_vec();
                ring_points.push(at);
                let scallops = if ring_points.len() >= 3 {
                    let ring: Vec<cad_kernel::Vec2> = ring_points
                        .iter()
                        .map(|p| cad_kernel::Vec2::new(p.x, p.y))
                        .collect();
                    pagify_shell::cloud::outline(&ring)
                } else {
                    Vec::new()
                };
                let path: Vec<egui::Pos2> = if scallops.len() >= 3 {
                    let mut path: Vec<egui::Pos2> = scallops
                        .iter()
                        .map(|v| view.to_screen(AppPoint::new(v.x, v.y)))
                        .collect();
                    if let Some(first) = path.first().copied() {
                        path.push(first);
                    }
                    path
                } else {
                    ring_points.iter().map(|p| view.to_screen(*p)).collect()
                };
                ui.painter().add(egui::Shape::line(path, egui::Stroke::new(1.0, theme::violet_bright())));
            }
            // A polyline keeps what is already placed and trails the last
            // leg. A spline's control polygon, not the curve itself — the
            // curve isn't known until enough points exist to tessellate
            // it. An area measurement is the same shape: the boundary so
            // far, trailing to the pointer.
            Tool::Draw(DrawKind::Polyline | DrawKind::Spline | DrawKind::Pencil)
            | Tool::Measure(MeasureKind::Perimeter | MeasureKind::Area) => {
                let mut path: Vec<egui::Pos2> = points.iter().map(|p| view.to_screen(*p)).collect();
                if points.is_empty() {
                    return;
                }
                path.push(view.to_screen(at));
                ui.painter().add(egui::Shape::line(path, egui::Stroke::new(1.0, theme::violet_bright())));
                // The area of the ring so far, including the pointer: the same
                // reading that will be said and kept when Enter closes it.
                if let Tool::Measure(kind) = self {
                    let mut ring = points.to_vec();
                    ring.push(at);
                    if ring.len() >= if *kind == MeasureKind::Area { 3 } else { 2 } {
                        let scale = app.scale_at(page, ring.first().copied());
                        let label = crate::measuring::reading(*kind, &scale, &ring).render_value();
                        paint_measure_label(ui, view.to_screen(at), &label);
                    }
                }
            }
            // Resolved by a text-selection drag, which egui already draws
            // its own selection highlight for — nothing to add on top of
            // it, the same way Eraser/PickText/Modify never preview a
            // point not yet placed.
            Tool::Markup(_) | Tool::Link | Tool::MatchProperties { .. } => {}
        }
        // Where the placed points are, so a long drag still shows what it
        // is anchored to — independent of which shape above, since every
        // multi-point kind benefits and nothing above draws it.
        for point in points {
            ui.painter().circle_filled(view.to_screen(*point), 2.5, theme::violet_bright());
        }
    }

    /// Resolved by a text-selection drag's release, not a click —
    /// `canvas.rs`'s `drag_stopped` selection block, moved here per
    /// `Pagify-Phase2-BigTasks.md` §2.3 step 5. Named `on_pointer` rather
    /// than a new fifth method: the mentor's own sketch
    /// (DESIGN_REVIEW.md §3.2) names exactly four —
    /// `on_click`/`on_key`/`on_pointer`/`on_cancel` — and a drag's release
    /// is a pointer event, not a click.
    ///
    /// Every kind outside `wants_selection()` returns `ToolEffect::None`:
    /// the caller only calls this once a selection has actually completed,
    /// but doesn't first check *which* kind is armed — this match is that
    /// check, same as `on_click`'s is. `Markup`/`Link` call back into an
    /// existing method that already handles its own error and its own
    /// state cleanup (and, for `Markup` with nothing selected, its own
    /// re-arm) — nothing here duplicates that, only `MatchProperties`'s
    /// two phases produce something this method itself needs to say.
    pub(crate) fn on_pointer(&self, app: &mut PagifyApp) -> ToolEffect {
        match self {
            Tool::Markup(kind) => {
                app.mark_selection(*kind);
                app.tab_mut().selection.text_selection = None;
                ToolEffect::None
            }
            Tool::Comment(CommentTool::Replace) => {
                app.begin_replace_text();
                ToolEffect::None
            }
            Tool::Link => {
                app.open_link_prompt_from_selection();
                ToolEffect::None
            }
            Tool::MatchProperties { sample: None } => {
                match app.match_properties_sample_from_current_selection() {
                    Ok(said) => ToolEffect::Say(Kind::Info, said),
                    Err(e) => ToolEffect::Say(Kind::Error, e),
                }
            }
            Tool::MatchProperties { sample: Some(_) } => {
                match app.apply_match_properties_to_current_selection() {
                    Ok(said) => ToolEffect::Say(Kind::Info, said),
                    Err(e) => ToolEffect::Say(Kind::Error, e),
                }
            }
            _ => ToolEffect::None,
        }
    }

    /// Escape, or switching to a different tool — what to say about
    /// putting this one down. Always `Cancelled` today: every kind says
    /// the same "cancelled.", the same way every arm of `on_click` used
    /// to call `self.say_info`/`self.say_error` directly before `Say`
    /// existed to carry that out of the match instead. Kept as its own
    /// method (`escape()`, `main.rs`, applies the effect) rather than
    /// inlined there so the property test below has something to call for
    /// every variant, and so a kind that one day needs its own wording —
    /// DESIGN_REVIEW.md §3.2's own sketch names `Lock`/`ArticleBox` as
    /// candidates — has a home to add it in without `escape()` itself
    /// needing to know which kind it was.
    pub(crate) fn on_cancel(self) -> ToolEffect {
        ToolEffect::Cancelled
    }

    /// What the frame's key handling asks the armed tool about a key it saw.
    /// Enter finishes a kind that ends on it once it has two points — the
    /// exact check `main.rs` used to make inline — and Escape answers with
    /// [`Self::on_cancel`]. Every other combination says `None`, which here
    /// means "not this key", not "nothing to say".
    pub(crate) fn on_key(&self, key: ToolKey, points: usize) -> ToolEffect {
        match key {
            ToolKey::Finish if self.ends_on_enter() && points >= 2 => ToolEffect::Finish,
            ToolKey::Finish => ToolEffect::None,
            ToolKey::Cancel => self.clone().on_cancel(),
        }
    }
}

/// A ribbon-visible tool identity — the typed replacement for comparing
/// bare strings between [`Tool::id`] and the ribbon table's own command
/// string, which is what the ribbon's "which button is lit" query used to
/// do directly (DESIGN_REVIEW.md §2.8.4 names this: `PendingKind::command()
/// -> &'static str`, now `Tool::id() -> Option<ToolId>`, compared against
/// the ribbon table's own `ToolId` by equality (`ribbon.rs`'s `Command::lit_by`)).
///
/// **Only a partial fix, by design — not the full §2.8.4 ask.** The ribbon
/// tables themselves (`ribbon.rs`'s many `const` button arrays) still store
/// their third field as a bare `&'static str`, not a `ToolId` — rewriting
/// every one of those literals (most of which are one-shot commands with
/// no `Tool` behind them at all, like `"save"` or `"import"`, and were
/// never the actual problem) was judged a materially bigger, separate
/// piece of work than this slice's scope. What this *does* fix: the
/// `Tool`-side half of the comparison is now exhaustively enumerated and
/// checked by the compiler — a newly added `Tool` variant that should
/// light a ribbon button cannot compile without a matching `ToolId`
/// arm in [`Tool::id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolId {
    Signature,
    AddText,
    Calibrate,
    Redact,
    Whiteout,
    SignRectangle,
    SignLine,
    Line,
    Circle,
    Polyline,
    Arrow,
    Spline,
    Cloud,
    Pencil,
    Note,
    AreaHighlight,
    Textbox,
    Callout,
    Stamp,
    InsertText,
    ReplaceText,
    Shape,
    AttachFile,
    EraseMark,
    MeasureDistance,
    MeasurePerimeter,
    MeasureArea,
    Lock,
    ArticleBox,
    EditText,
    Highlight,
    Underline,
    StrikeOut,
    Squiggly,
    Link,
    MatchProperties,
}

/// A drawn Article Box rectangle, waiting for the title that names it.
#[derive(Debug, Clone)]
pub(crate) struct PendingArticleBox {
    pub(crate) page: usize,
    pub(crate) rect: pdf_core::document::Rect,
    pub(crate) title: String,
}

/// Calibrate's two points, waiting for the real length between them.
#[derive(Debug, Clone)]
pub(crate) struct PendingScale {
    pub(crate) page: usize,
    pub(crate) from: AppPoint,
    pub(crate) to: AppPoint,
    /// As typed — checked by `apply_scale`, not while typing.
    pub(crate) length: String,
    pub(crate) unit: String,
    /// Whether the length field has been given the keyboard yet.
    pub(crate) focused: bool,
    /// One page of a set drawn at its own scale; otherwise every page's.
    pub(crate) this_page_only: bool,
}

/// A text selection waiting for the address to link it to.
#[derive(Debug, Clone, Default)]
pub(crate) struct PendingLink {
    pub(crate) page: usize,
    /// One rect per line — see [`pdf_core::document::Annotation::Link`]'s own
    /// doc for why applying this writes one link per entry rather than one
    /// link covering all of them.
    pub(crate) rects: Vec<pdf_core::document::Rect>,
    pub(crate) url: String,
}

/// The sample "Match Properties" copies from — see
/// [`Tool::MatchProperties`].
///
/// Built once, when the sample is picked, rather than re-read before every
/// target: `alternate_objects` is one pass over the whole page, and running
/// that again for every separate target selection would be the same
/// per-selection page walk `compute_right_click_text_actions`'s own doc
/// already found seconds long on a real few-hundred-run document.
#[derive(Debug, Clone)]
pub(crate) struct MatchPropertiesSample {
    pub(crate) page: usize,
    /// The sample run's own registered face name, if it has an embedded copy
    /// at all — `None` means only size and colour can carry over.
    pub(crate) face: Option<String>,
    pub(crate) size: f32,
    pub(crate) color: pdf_core::document::Color,
    /// The sample's own family, subset tag stripped — see
    /// `strip_subset_prefix`. A target already in this family is left alone
    /// rather than retyped.
    pub(crate) family: Option<String>,
    /// One representative object per distinct on-page font name sharing
    /// `family` — tried in turn when `face`'s own embedded copy cannot spell
    /// a target's text. See `match_font_to_first_selected`'s own doc, which
    /// this is ported from.
    pub(crate) alternate_objects: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum DrawKind {
    Line,
    Circle,
    Rectangle,
    Polyline,
    /// Freehand, one press of the mouse at a time: a polyline of where it went.
    Pencil,
    /// A line with an arrowhead pre-picked on its end — see `PagifyApp::
    /// draw_shape_properties`'s "ends" control for turning one on or off
    /// after the fact, on this or any other line.
    Arrow,
    /// A NURBS curve — `cad_kernel::Geom::Spline`. Picked the same way a
    /// Polyline is (any number of points, Enter to finish); the difference
    /// is only in what the points become.
    Spline,
    /// A revision cloud — Foxit's Cloud markup. Picked the same way a
    /// Polyline is (any number of points, Enter to close), and stored as a
    /// closed polyline whose points are the scalloped outline
    /// (`pagify_shell::cloud`).
    Cloud,
}

