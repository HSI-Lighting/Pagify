//! Every mutation of a document, as a value.
//!
//! One rule governs the write path: a document is only ever changed by running a
//! [`Command`]. No mutate-the-page call from the JNI bridge, ever. That is what
//! makes undo, batch processing and scripting fall out later instead of having to
//! be retrofitted into every operation.
//!
//! ## Intent and undo record are different things
//!
//! A [`Command`] is *intent* — an enum of parameters, serialisable, replayable
//! against any document. An [`UndoRecord`] is what one particular execution needs
//! in order to be reversed, and it is neither.
//!
//! They have to be separate because a command cannot always invert itself.
//! `DeletePage { index }` knows which page it removed and nothing about what was
//! on it; once PDFium has deleted it the content is gone, and no serialisable
//! value could have carried it. So `execute` hands back the record, and the
//! history keeps the pair.
//!
//! This also keeps an Action Wizard script honest: a saved script is a
//! `Vec<Command>` alone. Carrying one document's undo payloads into a replay
//! against a *different* document would be a correctness bug, not merely bloat.
//!
//! ## Why an enum rather than a trait object
//!
//! `Serialize` cannot be derived on a trait, and the usual workaround —
//! `typetag` — registers implementations through link sections. This crate ships
//! as a `cdylib` built with `lto = true`, `codegen-units = 1` and
//! `strip = "symbols"`, which is exactly where that registration is stripped or
//! never runs: a green build and an empty deserialisation at runtime. An enum
//! with `match` dispatch has no link-time magic and works on every target.
//!
//! The cost is losing open extensibility for third-party commands. The `plugins`
//! module can carry its own escape hatch if that is ever wanted.

pub mod history;
pub mod turned;

pub use history::CommandHistory;

use serde::{Deserialize, Serialize};

use crate::document::{Annotation, Color, DocumentMut, PageSize, RemovedPage};
use crate::error::{PdfError, Result};

/// What the user asked for. Parameters only, and serialisable.
///
/// `rename_all` renames the *variants*; `rename_all_fields` renames the fields
/// inside them, and both are needed. Without the second, `SetPageRotation`
/// serialises its tag as `setPageRotation` but its field as `quarter_turns` — so a
/// caller that reasonably sends camelCase throughout gets
/// `missing field 'quarter_turns'` at runtime, and nothing at all at compile time.
///
/// That cost a run on a device to find, because the mistake is invisible in half
/// the enum: `DeletePage { index }` and `ReorderPages { order }` have single-word
/// fields and worked perfectly. Only the two variants with multi-word fields were
/// broken. `decoding_the_json_the_app_sends` below pins all four against literal
/// strings, which is the only thing that can hold a wire format shared with code
/// in another language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Command {
    /// `order[i]` is the index the page currently at `i` moves to.
    ReorderPages {
        order: Vec<usize>,
    },
    DeletePage {
        index: usize,
    },
    InsertBlankPage {
        at: usize,
        width_pt: f32,
        height_pt: f32,
        /// What the sheet is made of.
        ///
        /// A PDF page has no background colour of its own — white is simply what
        /// you see through an empty page. So a coloured sheet is a filled
        /// rectangle covering it, written as page content, and it prints.
        /// Defaulted so an older caller still gets the plain white page it asked
        /// for.
        #[serde(default)]
        fill: Option<Color>,
        /// What is printed on the sheet before anything is written on it: 0 for
        /// plain, then lined, squared, dotted. Defaulted for the same reason
        /// `fill` is — an older caller asked for plain paper.
        #[serde(default)]
        ruling: i32,
    },
    SetPageRotation {
        index: usize,
        quarter_turns: u8,
    },
    /// Turn pages from the way each one is now, so a landscape sheet among
    /// portrait ones keeps its difference. One rewrite, and one undo.
    TurnPages {
        pages: Vec<usize>,
        quarters: i32,
    },
    /// Trim what a page shows, without discarding what is outside it.
    ///
    /// The crop box is a window onto the sheet, not a knife: the content beyond
    /// it is still in the file and a wider crop brings it back. That is why this
    /// undoes by restoring the previous rectangle rather than by putting
    /// anything back.
    SetPageCrop {
        index: usize,
        crop: crate::document::Rect,
    },
    /// Change the sheet size, scaling the content to match.
    ///
    /// Content **and** sheet. Setting the boundary alone would only reveal or
    /// hide margin, which is not what anybody means by resizing a page.
    ///
    /// The content is scaled to fit — the same factor on both axes — and
    /// centred. A different factor per axis would fit the sheet exactly and
    /// distort every letter on it.
    SetPageSize {
        index: usize,
        width_pt: f32,
        height_pt: f32,
    },
    /// [`Command::SetPageSize`] for several pages at once: one rewrite of the
    /// file, and one undo.
    ResizePages {
        pages: Vec<usize>,
        width_pt: f32,
        height_pt: f32,
    },
    /// Replace the words in one run of text.
    SetTextRun {
        page_index: usize,
        object: usize,
        text: String,
        /// What else to change. `Default` means the words only.
        style: crate::document::TextStyle,
    },
    /// The same, for several runs on one page in one transaction — a
    /// paragraph's own several lines, most often. See
    /// [`crate::document::DocumentMut::set_text_runs_styled`] for why this
    /// earns its own command rather than a caller sending one `SetTextRun`
    /// per line through [`Command::Batch`]: each of those independently
    /// pays a per-call cost `set_text_runs_styled`'s own batch pays once for
    /// the whole group.
    SetTextRuns {
        page_index: usize,
        /// `(object, text, style)` per line, same meaning as `SetTextRun`'s
        /// own fields.
        edits: Vec<(usize, String, crate::document::TextStyle)>,
    },
    /// Edit lines of text by **replacing their pieces**: the first piece of a
    /// line takes the new words and the line's other pieces come off the page —
    /// see [`crate::document::DocumentMut::replace_text_lines`].
    ///
    /// Undoes by a page snapshot, the same as [`Command::RemoveObject`], for the
    /// same reason: the removed operators are gone once cut out, and re-typing
    /// the old words could not bring back a piece's exact bytes.
    ///
    /// **Every object number of the page is stale after this, and after its
    /// undo.**
    ReplaceTextLines {
        page_index: usize,
        edits: Vec<crate::document::TextLineEdit>,
    },

    // ------------------------------------------------------------ object --
    /// Slide one page object by `by`, geometrically.
    MoveObject {
        page_index: usize,
        object: usize,
        by: crate::document::Point,
    },
    /// Move several objects of one page by the same distance: Edit Object's
    /// group move. Planned against one read of the page and written once
    /// ([`crate::document::DocumentMut::move_objects_mut`]); where that refuses,
    /// the members are moved one at a time as a `Batch`, the way a group always
    /// moved. Either way, one undo.
    ///
    /// **Why not a `Batch` of `MoveObject`.** Each of those wrote and reloaded
    /// the whole document: 96 things moved together froze the app for seconds
    /// and on a low-spec machine it was closed as not responding (0.1.78).
    MoveObjects {
        page_index: usize,
        objects: Vec<usize>,
        by: crate::document::Point,
    },
    /// Move several objects of one page, each by its own distance, in one edit and one undo: a
    /// paragraph's lines put left, centred or right (`pagify_shell::paragraph_align`). Planned
    /// against one read of the page like [`Command::MoveObjects`]; where that refuses, the
    /// members are moved one at a time as a `Batch`.
    MoveObjectsEach {
        page_index: usize,
        moves: Vec<(usize, crate::document::Point)>,
    },
    /// Resize several objects of one page about the same point: Edit
    /// Object's group resize. Planned against one read of the page and written
    /// once ([`crate::document::DocumentMut::scale_objects_mut`]); where that
    /// refuses, the members are resized one at a time as a `Batch`. One undo.
    ScaleObjects {
        page_index: usize,
        objects: Vec<usize>,
        anchor: crate::document::Point,
        sx: f32,
        sy: f32,
    },
    /// Move or resize a placed picture or a picture signature (an
    /// annotation, not page content) to `rect`; `was` is where it was, which
    /// undo puts back. **Reported from use (0.1.79): "undo stopped working"**
    /// — these went straight to the document, so undo after one did nothing,
    /// or took away whatever came before it.
    SetPlacedImageRect {
        page_index: usize,
        index: usize,
        rect: crate::document::Rect,
        was: crate::document::Rect,
    },
    /// Slide a note or a text comment by `by`, in place: another program's author,
    /// date and replies hang on the annotation, and go if it is taken off and added.
    MoveComment {
        page_index: usize,
        index: usize,
        by: crate::document::Point,
    },
    /// Change what a note or a caret comment says, in place for the same reason.
    RewordComment {
        page_index: usize,
        index: usize,
        text: String,
    },
    /// Say something to a comment: words, a status or a check mark.
    AnswerComment {
        page_index: usize,
        index: usize,
        answer: crate::pdf::review::Answer,
    },
    /// Draw a comment anew as `annotation`, keeping who made it, when, and every
    /// answer to it.
    RedrawComment {
        page_index: usize,
        index: usize,
        annotation: Annotation,
    },
    /// Take a comment off with every answer to it.
    DropComment {
        page_index: usize,
        index: usize,
    },
    /// Keep a file in the document, behind an icon at `at`.
    AttachFile {
        page_index: usize,
        at: crate::document::Point,
        name: String,
        data: Vec<u8>,
    },
    /// Turn a placed picture or a picture signature to `degrees`; `was` is the
    /// angle it had. See [`Command::SetPlacedImageRect`].
    TurnPlacedImage {
        page_index: usize,
        index: usize,
        degrees: f32,
        was: f32,
    },
    /// Resize one page object about `anchor` — see
    /// [`crate::document::Document::scale_object`].
    ScaleObject {
        page_index: usize,
        object: usize,
        anchor: crate::document::Point,
        sx: f32,
        sy: f32,
    },
    /// Turn one page object about `pivot`, clockwise as seen on the page — see
    /// [`crate::document::Document::rotate_object`].
    RotateObject {
        page_index: usize,
        object: usize,
        pivot: crate::document::Point,
        degrees: f32,
    },
    /// Take one picture, shape or run of text off a page entirely.
    ///
    /// Undoes by a page snapshot, the same as [`Command::Redact`], for the
    /// same reason: the operators are gone once removed, and nothing
    /// serialisable could carry a run's exact bytes back.
    RemoveObject {
        page_index: usize,
        object: usize,
    },
    /// Take several objects off one page in a single pass — see
    /// [`crate::document::Document::remove_objects_mut`].
    ///
    /// **Not** `object` repeated through [`Command::Batch`]: each one of
    /// those still fully re-serialises and re-parses the whole document, one
    /// `RemoveObject` at a time, which is what this exists to avoid. A
    /// marquee selection over a few hundred things on a busy page — this is
    /// precisely the delete a "select all" produces — measured at roughly
    /// 400ms *per object* the single-object path, since every one of them
    /// pays for a full save and re-parse of a document only one of them
    /// actually touches. Reported from use as the whole app freezing for
    /// minutes, then being force-closed as if it had crashed, on a page with
    /// under a thousand objects. This command pays that full-document cost
    /// once for the whole selection, however large, not once per thing in
    /// it. Undoes by one page snapshot, the same as [`Command::RemoveObject`]
    /// — one undo brings every member back, not one press per object.
    RemoveObjects {
        page_index: usize,
        objects: Vec<usize>,
    },
    /// Put drawings copied as lines down on a page — see
    /// [`crate::document::DocumentMut::paste_lifted_mut`]. `lifted` is the
    /// clip [`crate::document::Document::lift_objects`] made. Undoes by one
    /// page snapshot, as [`Command::RemoveObjects`].
    PasteLifted {
        page_index: usize,
        lifted: Vec<u8>,
        at: crate::document::Point,
    },
    /// Turn one run of words into one object per character — see
    /// [`crate::document::Document::split_run_into_characters`].
    ///
    /// Undoes by a page snapshot for the same reason [`Command::RemoveObject`]
    /// does: reassembling one operator from many written ones is a second,
    /// harder feature that a page kept from just before this ran does not need.
    SplitRunIntoCharacters {
        page_index: usize,
        object: usize,
    },
    /// Bring an object to the front or send it to the back of the page's
    /// drawing order, or step it once — see
    /// [`crate::document::Document::restack`]. Undoes by one page snapshot.
    ///
    /// **Reported from use (0.1.80): "it goes behind an invisible layer", and
    /// undo froze.** A restack went straight to the document: undo could not
    /// take it back, and since it renumbers the page's objects, the undo of an
    /// earlier move then moved the wrong ones.
    Restack {
        page_index: usize,
        object: usize,
        where_to: crate::document::Stacking,
    },
    /// Make one object more or less see-through — see
    /// [`crate::document::Document::set_opacity`]. Undoes by one page
    /// snapshot; it too went straight to the document before.
    SetOpacity {
        page_index: usize,
        object: usize,
        opacity: f32,
    },

    /// Put pages from somewhere else into this document at `at`.
    ///
    /// Carries the pages **as their own small PDF** rather than as a reference to
    /// the document they came from, and that is the whole design of it. Redo
    /// re-executes a command against the document as it now stands; a command
    /// holding a handle to the source file could not be redone once that file was
    /// closed, which is a minute after the import in every real use. Self
    /// contained, it redoes like anything else.
    ///
    /// The cost is that the bytes sit in the undo stack until they age out of it.
    /// That is bounded by the undo depth and by what somebody chose to import,
    /// and it buys an import that behaves like every other edit.
    ImportPages {
        at: usize,
        /// A PDF holding exactly the pages to insert, in order.
        pdf: Vec<u8>,
    },

    // ------------------------------------------------------------ annotation --
    /// Put a mark on a page.
    ///
    /// Annotations reach the document through the same path as everything else,
    /// which is the payoff of routing every mutation through a command: undo,
    /// redo, cache invalidation and the JNI surface already existed, so these two
    /// variants needed none of them written again.
    AddAnnotation {
        page_index: usize,
        annotation: Annotation,
    },
    /// Take a mark off a page. `index` is **PDFium's** index for it, not a
    /// position in any list this engine produced — see [`IndexedAnnotation`].
    RemoveAnnotation {
        page_index: usize,
        index: usize,
    },
    /// Take words off a page.
    ///
    /// By the app's own id rather than by position, because text is page content
    /// and page content has no annotation index. The id is on every object the
    /// write put there, so this finds all of them however the page has been
    /// edited since.
    RemoveText {
        page_index: usize,
        id: i32,
    },
    /// Write recognised words onto a page as invisible, selectable text.
    ///
    /// Arriving as a command rather than as a special path is the whole reason
    /// "make searchable" costs so little: undo, redo, cache invalidation and
    /// both bridges need nothing written for it.
    AddTextLayer {
        page_index: usize,
        words: Vec<crate::document::RecognisedWord>,
    },

    // --------------------------------------------------------------- redact --
    /// Destroy everything inside a rectangle.
    ///
    /// The one command that removes content rather than describing a change to
    /// it, which is why it undoes by restoring a copy of the whole page. See
    /// [`crate::document::DocumentMut::snapshot_page`].
    ///
    /// **After this the document can only be saved as a full copy.** An
    /// incremental save keeps the original bytes and appends a delta, so the
    /// removed words would still be in the file. The engine refuses it.
    Redact {
        page_index: usize,
        /// Page points, top-left origin.
        area: crate::document::Rect,
        /// The mark painted over the cleared area. Absent means a black one —
        /// what a reader expects a redaction to look like. Explicit `null`
        /// leaves the space blank.
        #[serde(default = "black_mark")]
        fill: Option<Color>,
        /// Go ahead even where the rectangle cannot be fully cleared.
        ///
        /// **Phrased as the permission rather than the requirement, so that the
        /// default is the safe one.** `#[serde(default)]` on a `require_complete`
        /// flag would give `false` — and a caller on another platform that had
        /// simply never heard of the field would silently get incomplete
        /// redactions. Absent means no.
        #[serde(default)]
        allow_incomplete: bool,
        /// Faces to match type-converted-to-curves against, if the caller has
        /// any. Every candidate's glyphs are merged into one catalogue before
        /// matching — a body face and its bold both count, since the shape
        /// distance decides which candidate a given letter matches, not which
        /// one the caller happened to try first.
        ///
        /// **Empty is not a lesser request — it is the correct one** for the
        /// overwhelming majority of redactions, which run against ordinary
        /// text and need no font at all. Carried here, rather than looked up
        /// again on redo, for the same reason `ImportPages` carries whole PDF
        /// bytes: redo re-executes this exact command against the document as
        /// it now stands, and it must match with the *same* faces each time or
        /// an outlined letter that redacted once could silently stop
        /// redacting the second time.
        #[serde(default, with = "font_bytes_list")]
        outlined_fonts: Vec<Vec<u8>>,
    },

    /// Put a page back from a copy of it.
    ///
    /// **How unlocking reaches the document.** Decryption happens outside the
    /// command stack, deliberately: a command carrying a passcode would leave it
    /// sitting in the undo history, and the one thing a passcode must not do is
    /// outlive the moment it was typed. What lands here is the page itself,
    /// already verified, so the re-insertion undoes and redoes like every other
    /// edit.
    ReplacePage {
        index: usize,
        /// The page as a one-page PDF.
        #[serde(with = "page_bytes")]
        pdf: Vec<u8>,
    },

    // ------------------------------------------------------------- outline --
    /// Add a bookmark for a page to the end of the document's outline.
    ///
    /// Catalogue-level, not an [`Annotation`] — an outline entry can name any
    /// page in the document and lives outside any one page's own `/Annots`,
    /// so it needs a command of its own rather than riding on
    /// `AddAnnotation`. See [`crate::document::DocumentMut::add_bookmark`]'s
    /// own doc for how it is written.
    AddBookmark {
        title: String,
        page_index: usize,
    },

    // ------------------------------------------------------------- flatten --
    /// Make every visible mark part of its page — see
    /// [`crate::document::DocumentMut::flatten_marks`]. Undone by putting the
    /// whole document back as it was.
    FlattenMarks,

    /// Take the headers, watermarks, backgrounds or Bates numbers off every page if
    /// `clear`, then put `job`'s on — see [`crate::pdf::page_marks`]. `pages` are
    /// the ones it may change.
    SetPageMark {
        kind: crate::pdf::page_marks::MarkKind,
        clear: bool,
        job: Option<Box<crate::pdf::page_marks::Job>>,
        pages: Vec<usize>,
    },

    /// What each page is called, by the page each way of counting starts at — see
    /// [`crate::pdf::labels`].
    SetPageLabels {
        labels: std::collections::BTreeMap<usize, crate::pdf::labels::Label>,
    },

    // ------------------------------------------------------------- measure --
    /// Say what scale these pages are drawn at — see
    /// [`crate::document::DocumentMut::set_page_scale`].
    SetPageScale {
        pages: Vec<usize>,
        units_per_point: f64,
        unit: String,
    },

    // ---------------------------------------------------------------- form --
    /// Put answers in the fields of a form — see [`crate::pdf::form::fill`].
    FillForm {
        values: Vec<(String, Vec<String>)>,
        /// Registered fonts to look in for letters the form's own does not have,
        /// in what goes in and in what was there.
        faces: Vec<String>,
    },
    /// Build the form: put a field on, change one, move it or take it off — see
    /// [`crate::pdf::form::edit`].
    EditForm {
        edit: Box<crate::pdf::form::FormEdit>,
        /// As in `FillForm`.
        faces: Vec<String>,
    },

    // -------------------------------------------------------------- batch --
    /// Several commands, undone together by one `undo`.
    ///
    /// Editing a whole page of text at once — as many paragraphs as were
    /// touched, each its own `SetTextRun` (or more, for a paragraph that
    /// grew a line) — used to mean one `CommandHistory` entry per paragraph,
    /// so undoing "Apply" back out of a page took as many presses as there
    /// were paragraphs changed. A struct variant, not a bare `Vec<Command>`
    /// newtype: this enum is internally tagged (`#[serde(tag = "op")]`),
    /// which only works when a variant's payload serialises as a JSON
    /// object — a named field gives it one; a bare array-valued newtype
    /// would not serialise under this tagging at all.
    Batch {
        commands: Vec<Command>,
    },
}

/// An optional font's bytes, the same way [`page_bytes`] carries a page's —
/// present as an ordinary byte array when given, entirely absent otherwise
/// rather than `null`, so an old caller's recorded command still decodes.
mod font_bytes_list {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(fonts: &[Vec<u8>], s: S) -> Result<S::Ok, S::Error> {
        fonts.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<u8>>, D::Error> {
        Vec::<Vec<u8>>::deserialize(d)
    }
}

/// A page's bytes as base64 in the wire format.
mod page_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        bytes.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        Vec::<u8>::deserialize(d)
    }
}

/// What a redaction mark is when the caller does not say.
fn black_mark() -> Option<Color> {
    Some(Color { r: 0, g: 0, b: 0, a: 255 })
}

/// What one execution needs in order to be undone.
///
/// Deliberately **not** `Serialize`: it can own a removed page, it is meaningful
/// only against the document it came from, and writing one into a script file
/// would invite replaying it against another.
#[derive(Debug)]
pub enum UndoRecord {
    /// Restores a deleted page. Owns the content, which is why this type cannot
    /// be cloned or serialised.
    RestorePage {
        at: usize,
        page: RemovedPage,
    },
    /// Puts back a page a redaction destroyed part of.
    ///
    /// Distinct from [`UndoRecord::RestorePage`] because the page was never
    /// removed: this one replaces, and inserting would leave two.
    RestoreRedactedPage {
        index: usize,
        page: RemovedPage,
    },
    /// The permutation that puts the pages back where they were.
    ReorderPages {
        order: Vec<usize>,
    },
    /// Removes a page that an insert added.
    RemovePage {
        index: usize,
    },
    /// Removes a run of pages that an import added.
    ///
    /// A count rather than a list of indices: the pages went in contiguously at
    /// `at`, so that is what has to come back out, and a list would let a caller
    /// ask for something that never happened.
    RemovePages {
        at: usize,
        count: usize,
    },
    SetPageRotation {
        index: usize,
        quarter_turns: u8,
    },
    TurnPages {
        pages: Vec<usize>,
        quarters: i32,
    },
    SetPageCrop {
        index: usize,
        crop: crate::document::Rect,
    },
    SetTextRun {
        page_index: usize,
        object: usize,
        text: String,
        style: crate::document::TextStyle,
    },
    /// Reverses a [`Command::SetTextRuns`].
    SetTextRuns {
        page_index: usize,
        edits: Vec<(usize, String, crate::document::TextStyle)>,
    },
    /// The exact opposite slide.
    MoveObject {
        page_index: usize,
        object: usize,
        by: crate::document::Point,
    },
    /// See [`Command::MoveObjects`]: moved back in one edit, or one at a time.
    MoveObjects {
        page_index: usize,
        objects: Vec<usize>,
        by: crate::document::Point,
    },
    /// See [`Command::MoveObjectsEach`]: each moved back by its own distance.
    MoveObjectsEach {
        page_index: usize,
        moves: Vec<(usize, crate::document::Point)>,
    },
    /// See [`Command::ScaleObjects`]: resized back in one edit, or one at a time.
    ScaleObjects {
        page_index: usize,
        objects: Vec<usize>,
        anchor: crate::document::Point,
        sx: f32,
        sy: f32,
    },
    /// See [`Command::SetPlacedImageRect`]: back where it was.
    SetPlacedImageRect {
        page_index: usize,
        index: usize,
        rect: crate::document::Rect,
    },
    /// See [`Command::MoveComment`]: back by as much.
    MoveComment {
        page_index: usize,
        index: usize,
        by: crate::document::Point,
    },
    /// See [`Command::RewordComment`]: what it said.
    RewordComment {
        page_index: usize,
        index: usize,
        text: String,
    },
    /// See [`Command::RedrawComment`]: as it was.
    RedrawComment {
        page_index: usize,
        index: usize,
        annotation: Annotation,
    },
    /// See [`Command::TurnPlacedImage`]: back to the angle it had.
    TurnPlacedImage {
        page_index: usize,
        index: usize,
        degrees: f32,
    },
    /// The reciprocal scale, about the same anchor.
    ScaleObject {
        page_index: usize,
        object: usize,
        anchor: crate::document::Point,
        sx: f32,
        sy: f32,
    },
    /// The same turn the other way, about the same point.
    RotateObject {
        page_index: usize,
        object: usize,
        pivot: crate::document::Point,
        degrees: f32,
    },
    /// Removes a mark that an add put there.
    RemoveAnnotation {
        page_index: usize,
        index: usize,
    },
    /// Puts back a mark that a remove took away.
    ///
    /// Re-adding appends, so a restored annotation lands at the end of the page's
    /// array rather than back at the index it held. That is a z-order change and
    /// nothing more, visible only where two marks overlap. Restoring the exact
    /// position would mean removing and rewriting every annotation after it —
    /// which would destroy any form widget or link this engine cannot model, a
    /// far worse trade than a highlight changing which of two overlapping marks
    /// draws on top.
    /// Take a text mark, and everything written under its id, back off a page.
    RemoveText {
        page_index: usize,
        id: i32,
    },
    RestoreAnnotation {
        page_index: usize,
        annotation: Annotation,
        /// Who made it and when: see [`DocumentMut::mark_signature`].
        said: Vec<(String, String)>,
    },
    /// Takes back an `AddBookmark`, from exactly what adding it returned.
    RemoveBookmark {
        added: crate::document::BookmarkAdded,
    },
    /// Takes back a `FlattenMarks` or a resize: the whole document as it was before.
    RestoreDocument {
        bytes: Vec<u8>,
    },
    /// Takes back a `SetPageScale`: each page's scales as they were.
    RestorePageScales {
        before: Vec<(usize, crate::pdf::measure::StoredViewports)>,
    },
    /// Takes back a `FillForm`: what each field it changed held before.
    // ponytail: its words are drawn again by us, not put back as another program drew them;
    // keep the old drawings here if somebody minds.
    RefillForm {
        before: Vec<(String, Vec<String>)>,
        faces: Vec<String>,
    },
    /// Reverses a [`Command::Batch`] — every inner record, in the reverse of
    /// the order the commands that produced them ran in.
    Batch(Vec<UndoRecord>),
}

impl UndoRecord {
    /// How many bytes of whole documents this holds.
    fn weight(&self) -> usize {
        match self {
            UndoRecord::RestoreDocument { bytes } => bytes.len(),
            UndoRecord::Batch(all) => all.iter().map(UndoRecord::weight).sum(),
            _ => 0,
        }
    }
}

impl Command {
    /// Apply, returning what is needed to reverse it.
    pub fn execute(&self, doc: &mut dyn DocumentMut) -> Result<UndoRecord> {
        match self {
            Command::ReorderPages { order } => {
                doc.reorder_pages(order)?;
                Ok(UndoRecord::ReorderPages {
                    order: invert_permutation(order),
                })
            }
            Command::DeletePage { index } => {
                let page = doc.delete_page(*index)?;
                Ok(UndoRecord::RestorePage { at: *index, page })
            }
            Command::InsertBlankPage {
                at,
                width_pt,
                height_pt,
                fill,
                ruling,
            } => {
                doc.insert_blank_page(
                    *at,
                    PageSize {
                        width_pt: *width_pt,
                        height_pt: *height_pt,
                    },
                    *fill,
                    crate::document::Ruling::from_code(*ruling),
                )?;
                Ok(UndoRecord::RemovePage { index: *at })
            }
            Command::ImportPages { at, pdf } => {
                let source =
                    crate::document::pdfium_doc::PdfiumDocument::open_bytes(pdf.clone(), None)?;
                // An empty index list is PDFium own spelling of "every page",
                // which is exactly what this command carries. The source is
                // handed over rather than borrowed: PDFium leaves an
                // annotation's `/Parent` reference bound to it, so it must stay
                // open for as long as the destination does — see
                // `DocumentMut::import_pages_keeping_source`.
                let count = doc.import_pages_keeping_source(Box::new(source), &[], *at)?;
                Ok(UndoRecord::RemovePages { at: *at, count })
            }
            Command::SetPageRotation {
                index,
                quarter_turns,
            } => {
                // Read *before* the change, or undo restores whatever the command
                // just set rather than what was there.
                let previous = doc.page_rotation(*index)?;
                doc.set_page_rotation(*index, *quarter_turns)?;
                Ok(UndoRecord::SetPageRotation {
                    index: *index,
                    quarter_turns: previous,
                })
            }
            Command::TurnPages { pages, quarters } => {
                doc.turn_pages(pages, *quarters)?;
                Ok(UndoRecord::TurnPages { pages: pages.clone(), quarters: -quarters })
            }
            Command::SetPageCrop { index, crop } => {
                // Read before the change, or undo restores what the command
                // just set rather than what was there.
                let previous = doc.page_crop(*index)?;
                doc.set_page_crop(*index, *crop)?;
                // Told from the page as it is *now*, which starts at the new corner.
                let (x, y) = (crop.left.min(crop.right), crop.top.min(crop.bottom));
                let previous = crate::document::Rect {
                    left: previous.left - x,
                    top: previous.top - y,
                    right: previous.right - x,
                    bottom: previous.bottom - y,
                };
                Ok(UndoRecord::SetPageCrop { index: *index, crop: previous })
            }
            Command::SetPageSize { index, width_pt, height_pt } => {
                Ok(UndoRecord::RestoreDocument { bytes: doc.resize_pages(&[*index], *width_pt, *height_pt)? })
            }
            Command::ResizePages { pages, width_pt, height_pt } => {
                Ok(UndoRecord::RestoreDocument { bytes: doc.resize_pages(pages, *width_pt, *height_pt)? })
            }
            Command::SetTextRun { page_index, object, text, style } => {
                // The write reports both the words and the appearance it
                // replaced, so undo restores the whole thing — and neither can
                // have come from a different state than the change.
                let (previous, appearance) =
                    doc.set_text_run_styled(*page_index, *object, text, style)?;
                Ok(UndoRecord::SetTextRun {
                    page_index: *page_index,
                    object: *object,
                    text: previous,
                    style: appearance,
                })
            }
            Command::SetTextRuns { page_index, edits } => {
                let previous = doc.set_text_runs_styled(*page_index, edits)?;
                Ok(UndoRecord::SetTextRuns {
                    page_index: *page_index,
                    edits: edits
                        .iter()
                        .zip(previous)
                        .map(|((object, _, _), (text, style))| (*object, text, style))
                        .collect(),
                })
            }
            Command::ReplaceTextLines { page_index, edits } => {
                // Copied before anything is removed, same as `RemoveObject`.
                // The call is atomic, so a refusal leaves the page as it was and
                // the copy is simply dropped.
                let page = doc.snapshot_page(*page_index)?;
                doc.replace_text_lines(*page_index, edits)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::MoveObject { page_index, object, by } => {
                doc.move_object_mut(*page_index, *object, *by)?;
                Ok(UndoRecord::MoveObject {
                    page_index: *page_index,
                    object: *object,
                    by: crate::document::Point { x: -by.x, y: -by.y },
                })
            }
            Command::SetPlacedImageRect { page_index, index, rect, was } => {
                doc.set_image_signature_rect(*page_index, *index, *rect)?;
                Ok(UndoRecord::SetPlacedImageRect { page_index: *page_index, index: *index, rect: *was })
            }
            Command::MoveComment { page_index, index, by } => {
                doc.move_comment(*page_index, *index, *by)?;
                Ok(UndoRecord::MoveComment {
                    page_index: *page_index,
                    index: *index,
                    by: crate::document::Point { x: -by.x, y: -by.y },
                })
            }
            Command::RewordComment { page_index, index, text } => {
                let text = doc.reword_comment(*page_index, *index, text)?;
                Ok(UndoRecord::RewordComment { page_index: *page_index, index: *index, text })
            }
            Command::AnswerComment { page_index, index, answer } => {
                let index = doc.answer_comment(*page_index, *index, answer)?;
                Ok(UndoRecord::RemoveAnnotation { page_index: *page_index, index })
            }
            Command::RedrawComment { page_index, index, annotation } => {
                let (index, annotation) = doc.redraw_comment(*page_index, *index, annotation)?;
                Ok(UndoRecord::RedrawComment { page_index: *page_index, index, annotation })
            }
            // ponytail: the undo holds the whole file, as Flatten's does. Keep only the
            // objects taken off if anybody clears hundreds of answered comments.
            Command::DropComment { page_index, index } => Ok(UndoRecord::RestoreDocument {
                bytes: doc.edit_file(&[*page_index], &|file| crate::pdf::review::without(file, *page_index, *index, true))?,
            }),
            Command::AttachFile { page_index, at, name, data } => {
                let index = doc.attach_file(*page_index, *at, name, data)?;
                Ok(UndoRecord::RemoveAnnotation { page_index: *page_index, index })
            }
            Command::TurnPlacedImage { page_index, index, degrees, was } => {
                doc.rotate_image_signature(*page_index, *index, *degrees)?;
                Ok(UndoRecord::TurnPlacedImage { page_index: *page_index, index: *index, degrees: *was })
            }
            Command::MoveObjects { page_index, objects, by } => match doc.move_objects_mut(*page_index, objects, *by) {
                Ok(()) => Ok(UndoRecord::MoveObjects {
                    page_index: *page_index,
                    objects: objects.clone(),
                    by: crate::document::Point { x: -by.x, y: -by.y },
                }),
                Err(PdfError::Unsupported(_)) => Command::Batch {
                    commands: objects
                        .iter()
                        .map(|&object| Command::MoveObject { page_index: *page_index, object, by: *by })
                        .collect(),
                }
                .execute(doc),
                Err(other) => Err(other),
            },
            Command::MoveObjectsEach { page_index, moves } => match doc.move_objects_each_mut(*page_index, moves) {
                Ok(()) => Ok(UndoRecord::MoveObjectsEach {
                    page_index: *page_index,
                    moves: moves.iter().map(|(object, by)| (*object, crate::document::Point { x: -by.x, y: -by.y })).collect(),
                }),
                Err(PdfError::Unsupported(_)) => Command::Batch {
                    commands: moves
                        .iter()
                        .map(|&(object, by)| Command::MoveObject { page_index: *page_index, object, by })
                        .collect(),
                }
                .execute(doc),
                Err(other) => Err(other),
            },
            Command::ScaleObject { page_index, object, anchor, sx, sy } => {
                doc.scale_object_mut(*page_index, *object, *anchor, *sx, *sy)?;
                Ok(UndoRecord::ScaleObject {
                    page_index: *page_index,
                    object: *object,
                    anchor: *anchor,
                    sx: 1.0 / *sx,
                    sy: 1.0 / *sy,
                })
            }
            Command::ScaleObjects { page_index, objects, anchor, sx, sy } => {
                match doc.scale_objects_mut(*page_index, objects, *anchor, *sx, *sy) {
                    Ok(()) => Ok(UndoRecord::ScaleObjects {
                        page_index: *page_index,
                        objects: objects.clone(),
                        anchor: *anchor,
                        sx: 1.0 / *sx,
                        sy: 1.0 / *sy,
                    }),
                    Err(PdfError::Unsupported(_)) => Command::Batch {
                        commands: objects
                            .iter()
                            .map(|&object| Command::ScaleObject { page_index: *page_index, object, anchor: *anchor, sx: *sx, sy: *sy })
                            .collect(),
                    }
                    .execute(doc),
                    Err(other) => Err(other),
                }
            }
            Command::RotateObject { page_index, object, pivot, degrees } => {
                doc.rotate_object_mut(*page_index, *object, *pivot, *degrees)?;
                Ok(UndoRecord::RotateObject {
                    page_index: *page_index,
                    object: *object,
                    pivot: *pivot,
                    degrees: -*degrees,
                })
            }
            Command::RemoveObject { page_index, object } => {
                // Copied before the removal, same as `Redact` — there is
                // nothing left to copy once the operators are gone.
                let page = doc.snapshot_page(*page_index)?;
                doc.remove_object_mut(*page_index, *object)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::RemoveObjects { page_index, objects } => {
                let page = doc.snapshot_page(*page_index)?;
                doc.remove_objects_mut(*page_index, objects)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::PasteLifted { page_index, lifted, at } => {
                let page = doc.snapshot_page(*page_index)?;
                doc.paste_lifted_mut(*page_index, lifted, *at)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::SplitRunIntoCharacters { page_index, object } => {
                let page = doc.snapshot_page(*page_index)?;
                doc.split_run_into_characters_mut(*page_index, *object)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::Restack { page_index, object, where_to } => {
                let page = doc.snapshot_page(*page_index)?;
                doc.restack_mut(*page_index, *object, *where_to)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::SetOpacity { page_index, object, opacity } => {
                let page = doc.snapshot_page(*page_index)?;
                doc.set_opacity_mut(*page_index, *object, *opacity)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::AddAnnotation {
                page_index,
                annotation,
            } => {
                // Text is not an annotation. It is written as page content —
                // real text objects, which is the whole reason for writing it
                // rather than drawing it — and it is found again by the id
                // tagged onto every object, not by a position in the page's
                // annotation list.
                //
                // Recording `RemoveAnnotation` for it removed whatever
                // annotation happened to sit at that index, or nothing at all,
                // and left the words on the page. Added text simply did not
                // undo.
                if let Annotation::Text { id, .. } = annotation {
                    doc.add_annotation(*page_index, annotation)?;
                    return Ok(UndoRecord::RemoveText { page_index: *page_index, id: *id });
                }

                // The index PDFium actually gave it, so undo removes this mark and
                // not whichever one happens to be last by then.
                let index = doc.add_annotation(*page_index, annotation)?;
                Ok(UndoRecord::RemoveAnnotation {
                    page_index: *page_index,
                    index,
                })
            }
            Command::RemoveAnnotation { page_index, index } => {
                // What was said to it goes with it and comes back with it, and a file's
                // bytes are only in the document.
                if doc.is_answered(*page_index, *index) {
                    let drop = |file: &crate::pdf::File<'_>| crate::pdf::review::without(file, *page_index, *index, false);
                    return Ok(UndoRecord::RestoreDocument { bytes: doc.edit_file(&[*page_index], &drop)? });
                }
                let said = doc.mark_signature(*page_index, *index);
                let annotation = doc.take_annotation(*page_index, *index)?;
                Ok(UndoRecord::RestoreAnnotation {
                    page_index: *page_index,
                    annotation,
                    said,
                })
            }
            Command::AddTextLayer { page_index, words } => {
                doc.add_text_layer(*page_index, words)?;
                // The whole layer shares one id, so undoing it is one call.
                Ok(UndoRecord::RemoveText {
                    page_index: *page_index,
                    id: crate::document::TEXT_LAYER_ID,
                })
            }
            Command::Redact { page_index, area, fill, allow_incomplete, outlined_fonts } => {
                // Copied **before** the removal, because afterwards there is
                // nothing left to copy — the same reason `delete_page` takes its
                // copy first.
                let page = doc.snapshot_page(*page_index)?;
                // Every candidate's glyphs merged into one catalogue: the
                // shape distance decides which face a given letter matches,
                // not the order candidates were given in.
                let catalogue = (!outlined_fonts.is_empty()).then(|| {
                    let mut catalogue = crate::document::glyphs::Catalogue::default();
                    for font in outlined_fonts {
                        catalogue.extend_from_font_common(font);
                    }
                    catalogue
                });
                doc.redact(
                    &crate::document::Redaction {
                        page_index: *page_index,
                        area: *area,
                        fill: *fill,
                        require_complete: !*allow_incomplete,
                        // A recorded redaction is a rectangle by construction.
                        parts: Vec::new(),
                    },
                    catalogue.as_ref(),
                )?;
                Ok(UndoRecord::RestoreRedactedPage { index: *page_index, page })
            }
            Command::ReplacePage { index, pdf } => {
                // Copied first, so undo has the page this is about to displace.
                let page = doc.snapshot_page(*index)?;
                doc.replace_page(*index, pdf)?;
                Ok(UndoRecord::RestoreRedactedPage { index: *index, page })
            }
            Command::RemoveText { page_index, id } => {
                // Read what is there before taking it out, so undo can put the
                // words back. The blob is the app's own description of the mark,
                // stored alongside it when it was written.
                let restore = doc.text_mark_restore(*page_index, *id)?;
                let annotation: Annotation = serde_json::from_str(&restore).map_err(|error| {
                    PdfError::InvalidArgument(format!("unreadable text mark {id}: {error}"))
                })?;
                doc.remove_text(*page_index, *id)?;
                Ok(UndoRecord::RestoreAnnotation {
                    page_index: *page_index,
                    annotation,
                    said: Vec::new(),
                })
            }
            Command::AddBookmark { title, page_index } => {
                let added = doc.add_bookmark(title, *page_index)?;
                Ok(UndoRecord::RemoveBookmark { added })
            }
            Command::FlattenMarks => Ok(UndoRecord::RestoreDocument { bytes: doc.flatten_marks()? }),
            Command::SetPageMark { kind, clear, job, pages } => Ok(UndoRecord::RestoreDocument {
                bytes: doc.edit_file(pages, &|file| crate::pdf::page_marks::apply(file, *kind, *clear, job.as_deref()))?,
            }),
            Command::SetPageLabels { labels } => Ok(UndoRecord::RestoreDocument {
                bytes: doc.edit_file(&[], &|file| crate::pdf::labels::write(file, labels))?,
            }),
            Command::SetPageScale { pages, units_per_point, unit } => {
                let before = doc.set_page_scale(pages, *units_per_point, unit)?;
                Ok(UndoRecord::RestorePageScales { before })
            }
            Command::FillForm { values, faces } => {
                Ok(UndoRecord::RefillForm { before: doc.fill_form(values, faces, true)?, faces: faces.clone() })
            }
            Command::EditForm { edit, faces } => Ok(UndoRecord::RestoreDocument {
                bytes: doc.edit_file(&edit.pages(), &|file| crate::pdf::form::edit(file, edit, faces))?,
            }),
            Command::Batch { commands } => {
                let mut records: Vec<UndoRecord> = Vec::with_capacity(commands.len());
                for command in commands {
                    match command.execute(doc) {
                        Ok(record) => records.push(record),
                        // **All or nothing.** `CommandHistory::execute` only
                        // records a command that returns `Ok` — a batch that
                        // fails partway through would otherwise leave
                        // whatever it already did sitting in the document
                        // with no undo record pointing back to it, since the
                        // overall call still returns `Err`. Reported from
                        // use: a page dense enough to have even one run
                        // `SetTextRun`'s fast path refuses (an unusual font
                        // encoding it cannot align text against) turned
                        // "Apply everything, one Undo" into "silently keep
                        // every other paragraph's edit, with no way to undo
                        // any of it, and still show an error" the moment
                        // that one run was anywhere in the batch. Reverting
                        // what already ran, in the same reverse order
                        // `UndoRecord::Batch` itself would use, makes a
                        // failed batch leave the document exactly as it
                        // found it — the same guarantee every other command
                        // here already gives on its own.
                        Err(e) => {
                            for record in records.into_iter().rev() {
                                let _ = record.revert(doc);
                            }
                            return Err(e);
                        }
                    }
                }
                Ok(UndoRecord::Batch(records))
            }
        }
    }

    /// Shown in the UI ("Undo delete page 5"), so it reads as a user action.
    pub fn description(&self) -> String {
        match self {
            Command::ReorderPages { .. } => "Reorder pages".into(),
            Command::DeletePage { index } => format!("Delete page {}", index + 1),
            Command::InsertBlankPage { at, .. } => format!("Insert page {}", at + 1),
            Command::ImportPages { at, .. } => format!("Import pages at {}", at + 1),
            Command::SetPageRotation { index, .. } => format!("Rotate page {}", index + 1),
            Command::SetPageCrop { index, .. } => format!("Crop page {}", index + 1),
            Command::SetTextRun { page_index, .. } => {
                format!("Edit text on page {}", page_index + 1)
            }
            Command::SetTextRuns { page_index, .. } => {
                format!("Edit text on page {}", page_index + 1)
            }
            Command::ReplaceTextLines { page_index, .. } => {
                format!("Edit text on page {}", page_index + 1)
            }
            Command::SetPageSize { index, .. } => format!("Resize page {}", index + 1),
            Command::TurnPages { pages, .. } => format!("Rotate {} pages", pages.len()),
            Command::ResizePages { pages, .. } => format!("Resize {} pages", pages.len()),
            Command::MoveObject { page_index, .. } => format!("Move on page {}", page_index + 1),
            Command::MoveObjects { page_index, objects, .. } => {
                format!("Move {} things on page {}", objects.len(), page_index + 1)
            }
            Command::MoveObjectsEach { page_index, moves } => {
                format!("Move {} things on page {}", moves.len(), page_index + 1)
            }
            Command::RewordComment { page_index, .. } => format!("Reword a comment on page {}", page_index + 1),
            Command::MoveComment { page_index, .. } => format!("Move a comment on page {}", page_index + 1),
            Command::SetPlacedImageRect { page_index, rect, was, .. } => {
                let same_size = ((rect.right - rect.left) - (was.right - was.left)).abs() < 0.01
                    && ((rect.bottom - rect.top) - (was.bottom - was.top)).abs() < 0.01;
                format!("{} a picture on page {}", if same_size { "Move" } else { "Resize" }, page_index + 1)
            }
            Command::AnswerComment { page_index, answer, .. } => {
                use crate::pdf::review::Answer;
                let what = match answer {
                    Answer::Words(_) => "Reply to a comment",
                    Answer::Status(_) => "Set a comment's status",
                    Answer::Checked(true) => "Check a comment",
                    Answer::Checked(false) => "Uncheck a comment",
                };
                format!("{what} on page {}", page_index + 1)
            }
            Command::RedrawComment { page_index, .. } => format!("Change a comment on page {}", page_index + 1),
            Command::DropComment { page_index, .. } => format!("Delete a comment on page {}", page_index + 1),
            Command::AttachFile { page_index, name, .. } => format!("Attach \"{name}\" to page {}", page_index + 1),
            Command::TurnPlacedImage { page_index, .. } => format!("Turn a picture on page {}", page_index + 1),
            Command::ScaleObject { page_index, .. } => format!("Resize on page {}", page_index + 1),
            Command::ScaleObjects { page_index, objects, .. } => {
                format!("Resize {} things on page {}", objects.len(), page_index + 1)
            }
            Command::RotateObject { page_index, .. } => format!("Rotate on page {}", page_index + 1),
            Command::RemoveObject { page_index, .. } => format!("Delete on page {}", page_index + 1),
            Command::RemoveObjects { page_index, objects } => {
                format!("Delete {} things on page {}", objects.len(), page_index + 1)
            }
            Command::SplitRunIntoCharacters { page_index, .. } => {
                format!("Split into characters on page {}", page_index + 1)
            }
            Command::Restack { page_index, where_to, .. } => {
                let how = match where_to {
                    crate::document::Stacking::Front => "Bring to front",
                    crate::document::Stacking::Back => "Send to back",
                    crate::document::Stacking::Up => "Move up",
                    crate::document::Stacking::Down => "Move down",
                };
                format!("{how} on page {}", page_index + 1)
            }
            Command::SetOpacity { page_index, .. } => format!("Opacity on page {}", page_index + 1),
            Command::PasteLifted { page_index, .. } => format!("Paste on page {}", page_index + 1),
            // Named by what the user drew, not by "annotation" — the label goes
            // straight onto an undo button, and "Undo add annotation" tells nobody
            // which of their marks is about to vanish.
            Command::AddAnnotation {
                page_index,
                annotation,
            } => format!("{} on page {}", annotation.describe(), page_index + 1),
            Command::RemoveAnnotation { page_index, .. } => {
                format!("Erase on page {}", page_index + 1)
            }
            Command::RemoveText { page_index, .. } => {
                format!("Erase text on page {}", page_index + 1)
            }
            Command::AddTextLayer { page_index, words } => {
                format!("Make page {} searchable ({} words)", page_index + 1, words.len())
            }
            Command::Redact { page_index, .. } => format!("Redact on page {}", page_index + 1),
            Command::ReplacePage { index, .. } => format!("Restore page {}", index + 1),
            Command::AddBookmark { title, .. } => format!("Bookmark \"{title}\""),
            Command::FlattenMarks => "Flatten".into(),
            Command::SetPageMark { kind, job, .. } => {
                use crate::pdf::page_marks::MarkKind;
                let what = match kind {
                    MarkKind::HeaderFooter => "header and footer",
                    MarkKind::Watermark => "watermark",
                    MarkKind::Background => "background",
                    MarkKind::Bates => "Bates numbers",
                };
                format!("{} {what}", if job.is_some() { "Put on" } else { "Take off" })
            }
            Command::SetPageLabels { .. } => "Name the pages".into(),
            Command::SetPageScale { .. } => "Set the scale".into(),
            Command::FillForm { .. } => "Fill in the form".into(),
            Command::EditForm { edit, .. } => {
                use crate::pdf::form::FormEdit as E;
                match **edit {
                    E::Add { .. } => "Add a field",
                    E::AddAll { .. } => "Add fields",
                    E::Totals { .. } => "Change the calculation order",
                    E::Set { .. } => "Change a field",
                    E::Place { .. } => "Move a field",
                    E::Remove { .. } => "Take off a field",
                    E::Hints { .. } => "Add tooltips",
                    E::InOrder { .. } => "Put the fields in order",
                    E::Picture { .. } => "Change a picture",
                }
                .into()
            }
            Command::Batch { commands } => match commands.len() {
                0 => "Nothing to do".into(),
                1 => commands[0].description(),
                n => format!("{n} edits"),
            },
        }
    }

    /// Pages whose cached rasters this invalidates.
    ///
    /// An empty vector means *everything*. Reordering, deleting or inserting
    /// shifts every index after the change, so a cache keyed by page index has no
    /// subset it could safely keep.
    pub fn affected_pages(&self) -> Vec<usize> {
        match self {
            Command::ReorderPages { .. }
            | Command::DeletePage { .. }
            | Command::InsertBlankPage { .. }
            // An import renumbers every page after it, exactly as an insert does.
            | Command::ImportPages { .. } => Vec::new(),
            Command::SetPageRotation { index, .. } => vec![*index],
            Command::SetPageCrop { index, .. } => vec![*index],
            Command::SetTextRun { page_index, .. } => vec![*page_index],
            Command::SetTextRuns { page_index, .. } => vec![*page_index],
            // Pieces come off the page: the raster from before is wrong.
            Command::ReplaceTextLines { page_index, .. } => vec![*page_index],
            Command::SetPageSize { index, .. } => vec![*index],
            Command::TurnPages { pages, .. } | Command::ResizePages { pages, .. } => pages.clone(),
            // A mark changes one page and renumbers nothing, so the rest of the
            // cache survives — which matters, because marks are made far more
            // often than pages are moved.
            Command::AddAnnotation { page_index, .. }
            | Command::RemoveAnnotation { page_index, .. }
            | Command::RemoveText { page_index, .. }
            | Command::MoveObject { page_index, .. }
            | Command::MoveObjects { page_index, .. }
            | Command::MoveObjectsEach { page_index, .. }
            | Command::ScaleObjects { page_index, .. }
            | Command::SetPlacedImageRect { page_index, .. }
            | Command::MoveComment { page_index, .. }
            | Command::RewordComment { page_index, .. }
            | Command::AnswerComment { page_index, .. }
            | Command::RedrawComment { page_index, .. }
            | Command::DropComment { page_index, .. }
            | Command::AttachFile { page_index, .. }
            | Command::TurnPlacedImage { page_index, .. }
            | Command::ScaleObject { page_index, .. }
            | Command::RotateObject { page_index, .. }
            | Command::RemoveObject { page_index, .. }
            | Command::RemoveObjects { page_index, .. }
            | Command::PasteLifted { page_index, .. }
            | Command::SplitRunIntoCharacters { page_index, .. }
            | Command::Restack { page_index, .. }
            | Command::SetOpacity { page_index, .. }
            // Invisible text changes no pixels, but the cache is not only for
            // pixels: a raster kept from before the layer existed would hand
            // back a page whose text and image disagree.
            | Command::AddTextLayer { page_index, .. }
            // Restoring the page replaces it, so the raster from before is
            // wrong either way round.
            | Command::Redact { page_index, .. } => vec![*page_index],
            Command::ReplacePage { index, .. } => vec![*index],
            // Catalogue-level — no page's own drawn content changes. Named
            // as its own page rather than truly empty, which this type
            // reads as "every page" (see this method's own doc); one page
            // costs far less to re-render than all of them for a change
            // that in truth invalidates none.
            Command::AddBookmark { page_index, .. } => vec![*page_index],
            // Every page with a mark on it changes; empty means "every page".
            Command::FlattenMarks => Vec::new(),
            Command::SetPageMark { pages, .. } => pages.clone(),
            // Nothing drawn changes; one page is named because none means all.
            Command::SetPageLabels { .. } => vec![0],
            // Nothing drawn changes, but the document is reopened: the pages
            // named are enough, and never none, which would mean every page.
            Command::SetPageScale { pages, .. } => pages.clone(),
            // A field may be on any page, and so may a total of it.
            Command::FillForm { .. } => Vec::new(),
            Command::EditForm { edit, .. } => edit.pages(),
            // Empty means "everything" (see this method's own doc) — if any
            // inner command invalidates everything, so does the batch; that
            // has to short-circuit rather than fall out of a plain
            // `flat_map`, which would just contribute nothing for an empty
            // inner `Vec` and silently lose the "everything" signal.
            Command::Batch { commands } => {
                let mut pages = Vec::new();
                for command in commands {
                    let affected = command.affected_pages();
                    if affected.is_empty() {
                        return Vec::new();
                    }
                    pages.extend(affected);
                }
                pages
            }
        }
    }
}

impl Annotation {
    /// How the user would name this mark, for an undo label.
    pub fn describe(&self) -> &'static str {
        match self {
            Annotation::Highlight { .. } => "Highlight",
            Annotation::Underline { .. } => "Underline",
            Annotation::StrikeOut { .. } => "Strikeout",
            Annotation::Squiggly { .. } => "Squiggly",
            Annotation::Ink { .. } => "Drawing",
            Annotation::Note { .. } => "Note",
            Annotation::Text { .. } => "Text",
            Annotation::Image { .. } => "Picture",
            Annotation::Fill { .. } => "Fill",
            Annotation::Measure { .. } => "Measurement",
            Annotation::Comment { what, .. } => match what {
                crate::document::CommentKind::Textbox => "Text box",
                crate::document::CommentKind::Callout => "Callout",
                crate::document::CommentKind::Stamp => "Stamp",
                crate::document::CommentKind::Insert => "Insert text",
                crate::document::CommentKind::Replace => "Replace text",
                crate::document::CommentKind::Article => "Article box",
                crate::document::CommentKind::Rectangle => "Rectangle",
                crate::document::CommentKind::Oval => "Oval",
                crate::document::CommentKind::Polygon => "Polygon",
                crate::document::CommentKind::Cloud => "Cloud",
                crate::document::CommentKind::Arrow => "Arrow",
                crate::document::CommentKind::Line => "Line",
                crate::document::CommentKind::PolyLine => "PolyLine",
                crate::document::CommentKind::File => "File",
            },
            Annotation::Link { .. } => "Link",
        }
    }
}

impl UndoRecord {
    /// Reverse the execution this came from. Consumes itself, because restoring a
    /// page hands its content back to the document.
    pub fn revert(self, doc: &mut dyn DocumentMut) -> Result<()> {
        match self {
            UndoRecord::RestorePage { at, page } => doc.insert_page(at, page),
            UndoRecord::RestoreRedactedPage { index, page } => {
                // Replace, not insert: the redacted page is still there. Delete
                // first and the copy goes back at the same index, so nothing
                // after it moves.
                doc.delete_page(index)?;
                doc.insert_page(index, page)
            }
            UndoRecord::ReorderPages { order } => doc.reorder_pages(&order),
            UndoRecord::RemovePage { index } => doc.delete_page(index).map(|_| ()),
            // Backwards: removing a page shifts every index after it, so taking
            // the run out front-first would delete the wrong pages from the
            // second one on.
            UndoRecord::RemovePages { at, count } => {
                for index in (at..at + count).rev() {
                    doc.delete_page(index)?;
                }
                Ok(())
            }
            UndoRecord::SetPageRotation {
                index,
                quarter_turns,
            } => doc.set_page_rotation(index, quarter_turns),
            UndoRecord::TurnPages { pages, quarters } => doc.turn_pages(&pages, quarters),
            UndoRecord::SetPageCrop { index, crop } => doc.set_page_crop(index, crop),
            UndoRecord::SetTextRun { page_index, object, text, style } => {
                doc.set_text_run_styled(page_index, object, &text, &style).map(|_| ())
            }
            UndoRecord::SetTextRuns { page_index, edits } => {
                doc.set_text_runs_styled(page_index, &edits).map(|_| ())
            }
            UndoRecord::MoveObject { page_index, object, by } => {
                doc.move_object_mut(page_index, object, by)
            }
            UndoRecord::SetPlacedImageRect { page_index, index, rect } => {
                doc.set_image_signature_rect(page_index, index, rect)
            }
            UndoRecord::RewordComment { page_index, index, text } => {
                doc.reword_comment(page_index, index, &text).map(|_| ())
            }
            UndoRecord::MoveComment { page_index, index, by } => doc.move_comment(page_index, index, by),
            UndoRecord::TurnPlacedImage { page_index, index, degrees } => {
                doc.rotate_image_signature(page_index, index, degrees)
            }
            UndoRecord::MoveObjects { page_index, objects, by } => match doc.move_objects_mut(page_index, &objects, by) {
                Err(PdfError::Unsupported(_)) => {
                    for object in objects {
                        doc.move_object_mut(page_index, object, by)?;
                    }
                    Ok(())
                }
                moved => moved,
            },
            UndoRecord::MoveObjectsEach { page_index, moves } => match doc.move_objects_each_mut(page_index, &moves) {
                Err(PdfError::Unsupported(_)) => {
                    for (object, by) in moves {
                        doc.move_object_mut(page_index, object, by)?;
                    }
                    Ok(())
                }
                moved => moved,
            },
            UndoRecord::ScaleObject { page_index, object, anchor, sx, sy } => {
                doc.scale_object_mut(page_index, object, anchor, sx, sy)
            }
            UndoRecord::ScaleObjects { page_index, objects, anchor, sx, sy } => {
                match doc.scale_objects_mut(page_index, &objects, anchor, sx, sy) {
                    Err(PdfError::Unsupported(_)) => {
                        for object in objects {
                            doc.scale_object_mut(page_index, object, anchor, sx, sy)?;
                        }
                        Ok(())
                    }
                    scaled => scaled,
                }
            }
            UndoRecord::RotateObject { page_index, object, pivot, degrees } => {
                doc.rotate_object_mut(page_index, object, pivot, degrees)
            }
            UndoRecord::RemoveAnnotation { page_index, index } => {
                doc.remove_annotation(page_index, index)
            }
            UndoRecord::RemoveText { page_index, id } => doc.remove_text(page_index, id),
            UndoRecord::RestoreAnnotation {
                page_index,
                annotation,
                said,
            } => {
                let index = doc.add_annotation(page_index, &annotation)?;
                if said.is_empty() { Ok(()) } else { doc.sign_mark(page_index, index, &said) }
            }
            UndoRecord::RedrawComment { page_index, index, annotation } => {
                doc.redraw_comment(page_index, index, &annotation).map(|_| ())
            }
            UndoRecord::RemoveBookmark { added } => doc.remove_bookmark(added),
            UndoRecord::RestoreDocument { bytes } => doc.restore_document(bytes),
            UndoRecord::RestorePageScales { before } => doc.restore_page_scales(&before),
            UndoRecord::RefillForm { before, faces } => doc.fill_form(&before, &faces, false).map(|_| ()),
            // Reverse order: the commands that produced these ran forwards,
            // so undoing them has to run backwards — the same reasoning
            // `RemovePages`' own revert above already documents.
            // **Every member that can be reverted is.** Stopping at the first
            // that cannot left the ones before it reverted and the ones after
            // it on the page for good — the record is spent either way, so
            // nothing could undo them afterwards. Reported from use: a pasted
            // group whose words could not be found again kept those words, and
            // said "nothing to undo". The first failure is still the answer.
            UndoRecord::Batch(records) => {
                let mut first_failure = None;
                for record in records.into_iter().rev() {
                    if let Err(e) = record.revert(doc) {
                        first_failure.get_or_insert(e);
                    }
                }
                first_failure.map_or(Ok(()), Err)
            }
        }
    }
}

/// The permutation that undoes `order`.
///
/// `order[i] = j` means "the page at i moves to j", so the inverse sends j back
/// to i. Spelled out rather than reversed in place because getting it backwards
/// produces a reorder that looks plausible and is wrong on any permutation that
/// is not its own inverse — the identity and a simple swap both survive the
/// mistake, which is why the tests below use a rotation.
fn invert_permutation(order: &[usize]) -> Vec<usize> {
    let mut inverse = vec![0usize; order.len()];
    for (from, &to) in order.iter().enumerate() {
        if to < inverse.len() {
            inverse[to] = from;
        }
    }
    inverse
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Color, Rect};

    #[test]
    fn a_permutation_and_its_inverse_cancel() {
        let order = vec![2, 0, 3, 1];
        let inverse = invert_permutation(&order);
        let round_trip: Vec<usize> = (0..order.len()).map(|i| inverse[order[i]]).collect();
        assert_eq!(vec![0, 1, 2, 3], round_trip);
    }

    #[test]
    fn inverting_a_swap_is_the_same_swap() {
        assert_eq!(vec![1, 0, 2], invert_permutation(&[1, 0, 2]));
    }

    /// The case that catches a reversed inverse: a rotation is not its own.
    #[test]
    fn a_rotation_inverts_to_the_opposite_rotation() {
        assert_eq!(vec![2, 0, 1], invert_permutation(&[1, 2, 0]));
    }

    #[test]
    fn every_command_round_trips_through_json() {
        let commands = vec![
            Command::ReorderPages {
                order: vec![2, 0, 1],
            },
            Command::DeletePage { index: 4 },
            Command::InsertBlankPage {
                at: 1,
                width_pt: 595.0,
                height_pt: 842.0,
                            fill: None,
                            ruling: 0,
            },
            Command::SetPageRotation {
                index: 7,
                quarter_turns: 3,
            },
            Command::ReplaceTextLines {
                page_index: 2,
                edits: vec![
                    crate::document::TextLineEdit::Retype {
                        first: 985,
                        text: "The COB in products".into(),
                        style: crate::document::TextStyle { size: Some(8.0), ..Default::default() },
                        remove: vec![986, 987, 988],
                        justify_to: Some(412.5),
                        spans: Vec::new(),
                    },
                    crate::document::TextLineEdit::Remove { objects: vec![1041, 1042] },
                ],
            },
        ];

        for command in commands {
            let json = serde_json::to_string(&command).expect("serialise");
            let back: Command = serde_json::from_str(&json).expect("deserialise");
            assert_eq!(command, back, "round trip changed {json}");
        }
    }

    /// The tag is what lets a saved script be read by a later build that has
    /// added variants, so it is part of the format rather than an accident of it.
    #[test]
    fn the_serialised_form_is_tagged_by_operation() {
        let json = serde_json::to_string(&Command::DeletePage { index: 2 }).unwrap();
        assert!(json.contains("\"op\":\"deletePage\""), "got {json}");
    }

    /// The wire format of the line-replacing command, pinned against a literal
    /// string like every other one: a field that is absent decodes to nothing
    /// (no style change, nothing to remove), and the two kinds of edit are told
    /// apart by their tag.
    #[test]
    fn replace_text_lines_decodes_from_the_json_an_app_would_send() {
        let decoded: Command = serde_json::from_str(
            r#"{"op":"replaceTextLines","pageIndex":3,"edits":[
                {"kind":"retype","first":985,"text":"The COB","style":{"size":8.0},"remove":[986,987]},
                {"kind":"retype","first":989,"text":"plied","justifyTo":300.5},
                {"kind":"remove","objects":[1041,1042]}]}"#,
        )
        .expect("decode");
        let Command::ReplaceTextLines { page_index, edits } = decoded else { panic!("not the command") };
        assert_eq!(page_index, 3);
        assert_eq!(edits.len(), 3);
        assert_eq!(
            edits[0],
            crate::document::TextLineEdit::Retype {
                first: 985,
                text: "The COB".into(),
                style: crate::document::TextStyle { size: Some(8.0), ..Default::default() },
                remove: vec![986, 987],
                justify_to: None,
                spans: Vec::new(),
            }
        );
        assert_eq!(
            edits[1],
            crate::document::TextLineEdit::Retype {
                first: 989,
                text: "plied".into(),
                style: crate::document::TextStyle::default(),
                remove: Vec::new(),
                justify_to: Some(300.5),
                spans: Vec::new(),
            }
        );
        assert_eq!(edits[2], crate::document::TextLineEdit::Remove { objects: vec![1041, 1042] });
    }

    #[test]
    fn replace_text_lines_names_its_page_for_the_undo_button_and_the_cache() {
        let command = Command::ReplaceTextLines { page_index: 4, edits: Vec::new() };
        assert_eq!(command.description(), "Edit text on page 5");
        assert_eq!(command.affected_pages(), vec![4]);
    }

    #[test]
    /// **The default a caller gets by not knowing about the field.**
    ///
    /// This is why the flag is `allowIncomplete` and not `requireComplete`.
    /// Serde fills an absent field with `Default`, which for a bool is `false` —
    /// so the safe answer has to be the one `false` means. Named the other way
    /// round, a platform that had never heard of the field would silently ship
    /// incomplete redactions, and nothing would say so.
    #[test]
    fn a_caller_that_says_nothing_gets_the_strict_redaction() {
        let decoded: Command = serde_json::from_str(
            r#"{"op":"redact","pageIndex":0,"area":{"left":0.0,"top":0.0,"right":1.0,"bottom":1.0}}"#,
        )
        .expect("decode");
        let Command::Redact { allow_incomplete, fill, .. } = decoded else {
            panic!("wrong variant")
        };
        assert!(!allow_incomplete, "silence was read as permission");
        assert_eq!(
            fill,
            Some(Color { r: 0, g: 0, b: 0, a: 255 }),
            "a redaction with no mark asked for should still be marked"
        );
    }

    /// And a caller that means it can still say so, both ways.
    #[test]
    fn a_caller_can_ask_for_an_unmarked_or_partial_redaction() {
        let decoded: Command = serde_json::from_str(
            r#"{"op":"redact","pageIndex":0,"area":{"left":0.0,"top":0.0,"right":1.0,"bottom":1.0},"fill":null,"allowIncomplete":true}"#,
        )
        .expect("decode");
        let Command::Redact { allow_incomplete, fill, .. } = decoded else {
            panic!("wrong variant")
        };
        assert!(allow_incomplete);
        assert_eq!(fill, None);
    }

    /// A caller with a candidate face — or several — can send them. Plain
    /// byte arrays in the wire format, the same as `ReplacePage`'s `pdf`
    /// field: `#[serde(with = "font_bytes_list")]` passes a `Vec<Vec<u8>>`
    /// straight through rather than encoding it as text.
    #[test]
    fn a_caller_can_send_more_than_one_candidate_face() {
        let decoded: Command = serde_json::from_str(
            r#"{"op":"redact","pageIndex":0,"area":{"left":0.0,"top":0.0,"right":1.0,"bottom":1.0},"outlinedFonts":[[1,2,3],[4,5]]}"#,
        )
        .expect("decode");
        let Command::Redact { outlined_fonts, .. } = decoded else { panic!("wrong variant") };
        assert_eq!(outlined_fonts, vec![vec![1, 2, 3], vec![4, 5]]);
    }

    /// And the overwhelming common case — no font at all — is what absence
    /// decodes to, not an error.
    #[test]
    fn no_outlined_fonts_field_at_all_decodes_to_an_empty_list() {
        let decoded: Command = serde_json::from_str(
            r#"{"op":"redact","pageIndex":0,"area":{"left":0.0,"top":0.0,"right":1.0,"bottom":1.0}}"#,
        )
        .expect("decode");
        let Command::Redact { outlined_fonts, .. } = decoded else { panic!("wrong variant") };
        assert!(outlined_fonts.is_empty());
    }

    #[test]
    fn a_redaction_names_its_page_for_the_undo_button() {
        let command = Command::Redact {
            page_index: 4,
            area: Rect { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 },
            fill: None,
            allow_incomplete: false,
            outlined_fonts: Vec::new(),
        };
        assert_eq!("Redact on page 5", command.description());
        assert_eq!(vec![4], command.affected_pages());
    }

    fn descriptions_count_pages_from_one_because_readers_do() {
        assert_eq!(
            "Delete page 5",
            Command::DeletePage { index: 4 }.description()
        );
    }

    #[test]
    fn a_reorder_invalidates_every_cached_page() {
        assert!(Command::ReorderPages { order: vec![1, 0] }
            .affected_pages()
            .is_empty());
    }

    #[test]
    fn a_rotation_invalidates_only_the_page_it_turned() {
        assert_eq!(
            vec![3],
            Command::SetPageRotation {
                index: 3,
                quarter_turns: 1
            }
            .affected_pages()
        );
    }

    /// The exact strings `PdfCommand.toJson()` produces in Kotlin.
    ///
    /// Written as literals on purpose. A round-trip test — serialise a `Command`,
    /// deserialise it, compare — passes happily whatever the field names are, so it
    /// cannot see a mismatch with the other side of the boundary. These strings are
    /// copied from `app/src/main/java/com/hsilighting/pagify/core/PdfEdit.kt`, and
    /// they are the contract.
    ///
    /// This test exists because two of the four commands were undecodable in a
    /// build whose Rust and Kotlin suites were both green: `rename_all` renamed the
    /// variants and left `quarter_turns`, `width_pt` and `height_pt` in snake_case.
    /// It took running the app on a tablet to find, which is far too late.
    #[test]
    fn decoding_the_json_the_app_sends() {
        let cases = [
            (
                r#"{"op":"deletePage","index":3}"#,
                Command::DeletePage { index: 3 },
            ),
            (
                r#"{"op":"reorderPages","order":[2,0,1]}"#,
                Command::ReorderPages {
                    order: vec![2, 0, 1],
                },
            ),
            (
                r#"{"op":"insertBlankPage","at":1,"widthPt":595,"heightPt":842}"#,
                Command::InsertBlankPage {
                    at: 1,
                    width_pt: 595.0,
                    height_pt: 842.0,
                                    fill: None,
                                    ruling: 0,
                },
            ),
            (
                r#"{"op":"setPageRotation","index":0,"quarterTurns":1}"#,
                Command::SetPageRotation {
                    index: 0,
                    quarter_turns: 1,
                },
            ),
            // A mark is a *nested* object under "annotation". Merging its fields
            // into the command reads perfectly well and decodes as
            // `missing field annotation` — which is how the app first sent it, and
            // what a device run rather than either test suite had to catch.
            (
                r#"{"op":"addAnnotation","pageIndex":0,"annotation":{"kind":"highlight","rects":[{"left":1.0,"top":2.0,"right":3.0,"bottom":4.0}],"color":{"r":255,"g":224,"b":102,"a":128}}}"#,
                Command::AddAnnotation {
                    page_index: 0,
                    annotation: Annotation::Highlight {
                        rects: vec![Rect {
                            left: 1.0,
                            top: 2.0,
                            right: 3.0,
                            bottom: 4.0,
                        }],
                        color: Color {
                            r: 255,
                            g: 224,
                            b: 102,
                            a: 128,
                        },
                    },
                },
            ),
            (
                r#"{"op":"removeAnnotation","pageIndex":3,"index":7}"#,
                Command::RemoveAnnotation {
                    page_index: 3,
                    index: 7,
                },
            ),
            (
                r#"{"op":"redact","pageIndex":2,"area":{"left":10.0,"top":20.0,"right":90.0,"bottom":34.0}}"#,
                Command::Redact {
                    page_index: 2,
                    area: Rect { left: 10.0, top: 20.0, right: 90.0, bottom: 34.0 },
                    fill: Some(Color { r: 0, g: 0, b: 0, a: 255 }),
                    allow_incomplete: false,
                    outlined_fonts: Vec::new(),
                },
            ),
        ];

        for (json, expected) in cases {
            let decoded: Command = serde_json::from_str(json)
                .unwrap_or_else(|e| panic!("the app sends {json}, which failed to decode: {e}"));
            assert_eq!(expected, decoded, "decoded {json} into the wrong command");
        }
    }

    /// Every command must also *encode* to the same shape, so a saved script can be
    /// read back by either side.
    #[test]
    fn encoding_matches_what_the_app_expects_to_read() {
        let encoded = serde_json::to_string(&Command::SetPageRotation {
            index: 2,
            quarter_turns: 3,
        })
        .expect("encode");

        assert!(
            encoded.contains(r#""quarterTurns":3"#),
            "fields must be camelCase like the tag, got {encoded}",
        );
        assert!(
            encoded.contains(r#""op":"setPageRotation""#),
            "got {encoded}"
        );
    }

    /// An unknown operation must be an error rather than a silent no-op.
    #[test]
    fn an_unrecognised_command_is_refused() {
        // Fully qualified: `Result` in this crate is an alias with one parameter.
        let result: std::result::Result<Command, serde_json::Error> =
            serde_json::from_str(r#"{"op":"encryptEverything"}"#);
        assert!(
            result.is_err(),
            "an operation this build does not implement must fail loudly, not be ignored",
        );
    }
}
