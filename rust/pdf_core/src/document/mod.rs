//! The document abstraction.
//!
//! Everything above this layer — the JNI bridge, the cache, the command stack —
//! talks to `dyn Document`. Mutation arrives as a separate trait implemented
//! against **PDFium, the single writer**, and deliberately behind no feature flag:
//! a flag around editing guarantees the default build never type-checks the
//! editing path, which is exactly how the old `editing` feature came to declare a
//! module nobody had written.

pub mod sensitive;
#[cfg(target_os = "linux")]
pub mod system_fonts;
pub mod sensitivity;
pub mod blank;
pub mod classify;
pub mod frame;
pub mod glyphs;
pub mod layout;
pub mod search;
pub mod metadata;
mod outlined;
pub mod pdfium_doc;
pub mod redact;

pub use blank::{blank_document, Ruling};
pub use classify::{PageClassification, PageTextKind};
// Re-exported here because `DocumentMut` and `Command` both name them.
pub use crate::ocr::{RecognisedWord, Recogniser, TEXT_LAYER_ID};
pub use layout::{PageText, TextBlock, TextLine};
pub use metadata::DocumentMetadata;
pub use redact::{Redaction, RedactionReport, Uncleared};

use std::io::Write;

use serde::{Deserialize, Serialize};

use crate::error::{PdfError, Result};
use crate::render::{Bitmap, RenderTarget};

/// A page's text with a box for every character of it.
///
/// What selection needs and runs cannot give. A run is a whole line, so a
/// selection built from runs can only start and end at a line — dragging across
/// half a sentence would copy all of both lines it touched. Characters make the
/// selection say what the user pointed at.
///
/// `text` and `boxes` are built from a single walk of the page and are aligned by
/// construction: four floats per character, in `text`'s own order. That alignment
/// is the whole contract, which is why the two arrive together rather than from
/// two calls that could be made against different states.
///
/// The alignment is in **UTF-16 code units**, not code points, because the
/// consumer is Kotlin and a Kotlin string is indexed that way. A character
/// outside the basic plane contributes its box twice, so `text.length` and
/// `boxes.len() / 4` agree on both sides of the boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageCharacters {
    pub text: String,
    /// Left, top, right, bottom — four per code unit, top-left origin.
    pub boxes: Vec<f32>,
}

/// What Fill & Sign can put on a page without a font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillMark {
    Tick,
    Cross,
    /// For the boxes that want filling in rather than ticking.
    Dot,
}

impl FillMark {
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "tick" | "check" | "checkmark" | "yes" => Some(FillMark::Tick),
            "cross" | "x" | "no" => Some(FillMark::Cross),
            "dot" | "bullet" | "filled" => Some(FillMark::Dot),
            _ => None,
        }
    }

    pub fn describe(&self) -> &'static str {
        match self {
            FillMark::Tick => "tick",
            FillMark::Cross => "cross",
            FillMark::Dot => "dot",
        }
    }
}

/// Ink this program placed as somebody's signature, and where it sits.
///
/// **How a signature is told apart from a drawing.** Both are ink annotations,
/// and flattening a drawing because it looked like a signature would be a poor
/// way to lose somebody's markup. So a placed signature carries a key of this
/// engine's own naming it — written into the file, so it survives closing and
/// reopening, and readable by anything that can read a PDF.
#[derive(Debug, Clone, PartialEq)]
pub struct SignatureMark {
    /// PDFium's index for the annotation, which is what removes it.
    pub index: usize,
    /// What the signature was called when it was placed.
    pub name: String,
    pub strokes: Vec<Vec<Point>>,
    pub color: Color,
    pub width: f32,
}

/// The same idea, for a signature that is a picture rather than ink — kept as
/// a separate type rather than folded into [`SignatureMark`] because that is
/// how every caller already thinks of the two: strokes are one tool, a placed
/// image is another, and a struct that carried both shapes at once would let
/// somebody construct a mark that was neither.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageSignatureMark {
    /// PDFium's index for the annotation, which is what removes it.
    pub index: usize,
    pub name: String,
    pub rect: Rect,
    /// Straight RGBA, row-major, top row first — see [`Annotation::Image`].
    /// Real alpha when one was found under [`Self::alpha_id`], the
    /// annotation's own (opaque) pixels otherwise.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The id these pixels were found under, when `rgba` above is the real,
    /// alpha-bearing original rather than the annotation's own opaque
    /// pixels — see `PdfiumDocument::image_alpha`. Kept so a caller that
    /// consumes this mark (applying it) can also retire the entry.
    pub alpha_id: Option<u64>,
    /// How far clockwise this picture is turned about its own centre, in
    /// degrees — 0.0 for every picture never rotated, which by count is
    /// almost all of them. `rect` stays the picture's own unrotated
    /// footprint throughout; this is a separate transform applied about
    /// its middle, not a change to `rect` itself.
    pub rotation: f32,
}

/// A plain picture placed on a page — [`Document::add_annotation`] with an
/// [`Annotation::Image`] that was never named a signature.
///
/// **Not [`ImageSignatureMark`].** The two are read from disjoint sets of the
/// same annotation kind — this one skips anything carrying a signature's
/// name — on purpose: `apply_signatures` burns in every `ImageSignatureMark`
/// it finds, and a decorative picture caught in that net would be applied,
/// listed and removed as though somebody had signed with it.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedImageMark {
    /// PDFium's index for the annotation, which is what removes it.
    pub index: usize,
    pub rect: Rect,
    /// Straight RGBA, row-major, top row first — see [`Annotation::Image`].
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// How far clockwise this picture is turned about its own centre, in
    /// degrees — see [`ImageSignatureMark::rotation`].
    pub rotation: f32,
}

/// Something worth a second look, and where it sits.
#[derive(Debug, Clone, PartialEq)]
pub struct SensitiveOnPage {
    pub kind: crate::document::sensitive::Kind,
    /// What was found, so a person can judge it before anything happens to it.
    pub text: String,
    pub area: Rect,
    pub page_index: usize,
}

/// A run of text on a page, with where it sits.
///
/// Coordinates are in points with the origin at the page's **top-left** and y
/// increasing downwards — deliberately not PDF's own bottom-left convention.
/// Every consumer of this is a UI that hit-tests a touch against these rects, and
/// flipping the axis once here is far safer than expecting each caller to
/// remember to do it.
///
/// A run is at most one line, and never spans two of them. Runs arrive from
/// [`Page::text_segments`] in the document's **character order**, which is the
/// order the text is read in; see that method for why callers must not throw
/// that ordering away.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextSegment {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub text: String,

    // Extended once, deliberately, rather than twice under two pressures:
    // layout reconstruction needs the size to derive a line tolerance that
    // scales with the type, and the editing path will need the same fields.
    //
    // Every field below is defaulted, so a bridge that has not been taught
    // about them reads the JSON exactly as before.
    /// Points, as rendered — including any vertical scale in the text matrix.
    #[serde(default)]
    pub font_size: f32,
    /// The font's own name, for the editor to match against.
    #[serde(default)]
    pub font_name: String,
    /// The run's direction, taken from the script of its characters rather than
    /// from the document's language field, which is often absent and often
    /// wrong.
    #[serde(default)]
    pub direction: crate::document::layout::Direction,
}

impl TextSegment {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

/// Page dimensions in PostScript points (1/72"), as authored in the PDF.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width_pt: f32,
    pub height_pt: f32,
}

impl PageSize {
    /// Pixel dimensions this page occupies at the given scale, clamped to at
    /// least 1x1 so a degenerate page can never produce a zero-sized bitmap.
    pub fn pixel_size(&self, scale: f32) -> (u32, u32) {
        let w = (self.width_pt * scale).round().max(1.0) as u32;
        let h = (self.height_pt * scale).round().max(1.0) as u32;
        (w, h)
    }
}

/// Quarter-turn page rotation applied at render time (not persisted to the file).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

impl Rotation {
    /// Rotation swaps the axes for odd quarter-turns, so callers sizing a target
    /// bitmap must ask through here rather than using the raw page size.
    pub fn swaps_axes(self) -> bool {
        matches!(self, Rotation::Clockwise90 | Rotation::Clockwise270)
    }

    pub fn from_quarter_turns(turns: i32) -> Self {
        match turns.rem_euclid(4) {
            1 => Rotation::Clockwise90,
            2 => Rotation::Clockwise180,
            3 => Rotation::Clockwise270,
            _ => Rotation::None,
        }
    }
}

/// What to draw, and how big. Kept separate from `RenderTarget` (where to draw)
/// so a request can be hashed into a cache key without involving the destination.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderRequest {
    /// Points-to-pixels multiplier. 1.0 renders at 72 dpi.
    pub scale: f32,
    pub rotation: Rotation,
    /// Draw annotation appearances (highlights, form field borders, stamps).
    pub render_annotations: bool,
    /// Draw interactive form field contents on top of the page.
    pub render_form_data: bool,
}

impl Default for RenderRequest {
    fn default() -> Self {
        RenderRequest {
            scale: 1.0,
            rotation: Rotation::None,
            render_annotations: true,
            render_form_data: true,
        }
    }
}

/// What to capture out of a page, and how sharply.
///
/// Separate from [`RenderRequest`] because the two are sized by opposite ends.
/// A screen render is sized by its destination — Kotlin measures the view and the
/// bitmap's dimensions decide the pixels. An export is sized by the crop and an
/// explicit scale, so the output resolution stays independent of the display.
///
/// `crop` is in page points with a top-left origin and y increasing downwards
/// (decision 4.4), the same space as [`Annotation`] geometry, and it is resolved
/// against the page rather than trusted: see [`crate::render::RegionPixels`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionRequest {
    pub crop: Rect,
    /// Points-to-pixels multiplier for the export. Lowered if it would breach the
    /// render ceiling; never raised.
    pub scale: f32,
    pub render_annotations: bool,
    pub render_form_data: bool,
}

impl Default for RegionRequest {
    fn default() -> Self {
        RegionRequest {
            crop: Rect {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            },
            scale: 2.0,
            render_annotations: true,
            render_form_data: true,
        }
    }
}

/// A single page of an open document.
///
/// The `'_` lifetime on `Document::page` is a deviation from the original sketch:
/// PDFium page handles borrow their document, so a `Box<dyn Page>` detached from
/// the document's lifetime could not be made sound.
pub trait Page {
    fn size(&self) -> PageSize;

    /// Rasterise into a caller-owned buffer. The buffer is supplied rather than
    /// returned so the hot path can draw straight into a locked Android Bitmap
    /// with no intermediate allocation or copy.
    fn render_into(&self, request: &RenderRequest, target: &mut RenderTarget<'_>) -> Result<()>;

    /// [`Self::render_into`], asking `stop` as the page is drawn and giving up
    /// when it says so: `Ok(false)`, the target then holding part of the page.
    /// For a render something more urgent may overtake — on a CAD page one
    /// holds the engine for seconds. By default drawn to the end.
    fn render_into_until(
        &self,
        request: &RenderRequest,
        target: &mut RenderTarget<'_>,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<bool> {
        let _ = stop;
        self.render_into(request, target).map(|_| true)
    }

    /// Rasterise one region of the page, at a scale of the caller's choosing.
    ///
    /// Returns an owned bitmap rather than filling a supplied one because the
    /// caller cannot know the size in advance: the render ceiling may have
    /// lowered the scale, and the resolved [`crate::render::RegionPixels`] is what
    /// decides the dimensions.
    ///
    /// Nothing outside `crop` appears in the result. That is what makes this an
    /// export rather than a screenshot — see decision 4.8.
    fn render_region(&self, _request: &RegionRequest) -> Result<Bitmap> {
        Err(PdfError::Unsupported("region rendering"))
    }

    /// Extracted text in reading order, as PDFium's text page reports it.
    fn text(&self) -> Result<String>;

    /// Text runs with their positions, for selection and highlighting.
    ///
    /// Separate from [`Page::text`] because the two have very different costs and
    /// callers: the flat string is for search and copy, while this walks every
    /// run on the page and is only wanted when the user is actually selecting.
    ///
    /// **The order is part of the contract.** Runs come back in the document's
    /// character order — the order the page is read in — not sorted by position.
    /// A selection is the interval between two runs in that order, which is the
    /// only thing that distinguishes one column of a page from the column beside
    /// it; the two share a y band and cannot be told apart geometrically. A
    /// caller that sorts, filters into a map, or otherwise discards the ordering
    /// has thrown away the information selection depends on.
    fn text_segments(&self) -> Result<Vec<TextSegment>> {
        Ok(Vec::new())
    }

    /// The page's text with a box for every character.
    ///
    /// Separate from [`Page::text_segments`] because it costs more and is wanted
    /// less often: runs are enough to draw a highlight over a line, and only a
    /// selection — which has to start and end where a finger points, mid-line —
    /// needs to know where each character sits.
    fn characters(&self) -> Result<PageCharacters> {
        Ok(PageCharacters {
            text: String::new(),
            boxes: Vec::new(),
        })
    }

    /// The page's characters as placed glyphs, for layout reconstruction.
    ///
    /// Separate from [`Page::characters`] because it carries the angle of each
    /// character as well as its box. Reconstruction needs that: a stamp set at
    /// 45° across a drawing must be segregated before lines are grouped, or it
    /// merges into every horizontal line it crosses.
    fn glyphs(&self) -> Result<Vec<layout::Glyph>> {
        Ok(Vec::new())
    }

    /// What kind of text, if any, this page has.
    ///
    /// Cheap: one text-page load and one walk of the object list. Every later
    /// extraction tier dispatches on it, and the reader can finally say "this
    /// page has no text layer" rather than leaving someone to wonder why
    /// selection does nothing.
    fn classify(&self) -> Result<PageClassification> {
        Ok(PageClassification {
            kind: PageTextKind::Empty,
            chars: 0,
            unmappable: 0,
            image_coverage: 0.0,
            paths: 0,
            glyph_paths: 0,
            rotated_chars: 0,
        })
    }

    /// Read type converted to outlines by matching its paths against a
    /// candidate face's own glyphs.
    ///
    /// **The caller supplies the face.** A page with no text objects has no
    /// font this engine can reach for on its own — the document's original
    /// font was thrown away the moment the artwork was converted to curves.
    /// Build the catalogue from whatever face the document is believed to have
    /// used; see [`glyphs::Catalogue::from_font`] and its own note that a face
    /// this does not have will never resolve.
    ///
    /// Returns `Ok` with an empty result for a page that matched nothing at
    /// all — a logo, a ruled table, plain decoration — which is not a failure
    /// of this page or this catalogue. It is only ever a shape that is not a
    /// letter in the face it was compared against.
    fn recognise_outlined(&self, _catalogue: &glyphs::Catalogue) -> Result<layout::PageText> {
        Ok(layout::PageText {
            blocks: Vec::new(),
            source: layout::Source::Reconstructed,
            confidence: 0.0,
        })
    }

    /// [`Page::recognise_outlined`], as words rather than reassembled prose.
    ///
    /// The shape [`RecognisedWord`] already is — the same one OCR produces for
    /// a scanned page — so [`crate::command::Command::AddTextLayer`] can take
    /// either without knowing which one recognised the words. This is the
    /// entry point an "Extract Text" feature wants: a scanned page and an
    /// outlined one have the same actual problem, no native text layer to
    /// select, and this is what lets them share the one fix for it rather than
    /// needing a second selection mechanism built for outlined pages alone.
    fn recognise_outlined_words(&self, _catalogue: &glyphs::Catalogue) -> Result<Vec<RecognisedWord>> {
        Ok(Vec::new())
    }

    /// Whether [`Page::recognise_outlined_words`]' own output is worth trusting
    /// over running OCR instead.
    ///
    /// **Answers a different question from `recognise_outlined_words` itself.**
    /// That method cannot know whether the face it was given is the *right*
    /// one — a font it was not built from will still return *some* matches,
    /// just wrong or sparse ones, because a handful of simple shapes coincide
    /// across almost any two sans-serif faces. This is the check that catches
    /// that: it compares how many characters were actually recognised against
    /// [`PageClassification::glyph_paths`] — the count of type-shaped paths
    /// [`Page::classify`] already found, for free, deciding the page was
    /// `Outlined` in the first place.
    ///
    /// **Measured, not guessed**, on a real page matched against three cases:
    ///
    /// ```text
    ///                                    matched chars / glyph_paths
    ///   the page's own face                        0.84 – 0.87
    ///   a plausible but wrong face                      0.27
    ///   no usable face at all                           0.00
    /// ```
    ///
    /// The gap between a right and a wrong face is wide, so the threshold sits
    /// with a healthy margin on both sides rather than close to either
    /// measurement — a fixture built from one page of one font pair is a
    /// calibration point, not a corpus, and a threshold that only just cleared
    /// the wrong-face case would be one bad measurement away from being wrong
    /// the other way.
    fn outlined_words_are_trustworthy(&self, words: &[RecognisedWord]) -> Result<bool> {
        const MINIMUM_RATIO: f32 = 0.5;
        let glyph_paths = self.classify()?.glyph_paths;
        // Zero glyph-shaped paths means nothing here could genuinely have
        // matched — `recognise_outlined_words` filters through the same
        // `looks_like_type` test `glyph_paths` is counted from. Guarded
        // explicitly rather than folded into the division below: a `.max(1)`
        // on the denominator would have made this case look *more*
        // trustworthy the less there was to measure, which is the wrong
        // direction for a divide-by-zero guard to fail in.
        if glyph_paths == 0 {
            return Ok(false);
        }
        let matched: usize = words.iter().map(|w| w.text.chars().count()).sum();
        Ok(matched as f32 / glyph_paths as f32 >= MINIMUM_RATIO)
    }
}

pub trait Document: Send + Sync {
    fn page_count(&self) -> usize;

    fn metadata(&self) -> Result<DocumentMetadata>;

    fn page(&self, index: usize) -> Result<Box<dyn Page + '_>>;

    /**
     * Page dimensions without loading the page.
     *
     * Split out from [`Page::size`] because loading a page parses its resources
     * and content-stream references, which on a large document is orders of
     * magnitude more expensive than reading two numbers out of the page tree.
     * Sizing happens constantly — measuring placeholders, choosing a render
     * scale, prefetching — so it must not drag a page load along with it.
     */
    fn page_size(&self, index: usize) -> Result<PageSize> {
        self.validate_page_index(index)?;
        Ok(self.page(index)?.size())
    }

    /// The page as [`Page::render_into`] draws it, with the page objects at `hide`
    /// (positions in the page's object list, as [`TextRun::object`] counts them)
    /// left out.
    ///
    /// **A read: the document does not change.** Edit Text puts this under the
    /// paragraph being retyped so the old words do not show through the new ones.
    /// Refused, with nothing drawn, if any position is past the last object.
    /// Form-field contents are not drawn.
    fn render_page_hiding(&self, _index: usize, _request: &RenderRequest, _hide: &[usize]) -> Result<Bitmap> {
        Err(PdfError::Unsupported("rendering a page with objects left out"))
    }

    /// Draw a page on a Windows printer: `dc` is the printer's `HDC`, `x`, `y`, `w`,
    /// `h` where the turned page goes on it, in device pixels.
    ///
    /// Lines, fills and text reach the printer as lines, fills and text, not as a
    /// picture of the page, so it prints greys with black ink and thin lines solid.
    ///
    /// `Ok(false)` when the page can only be sent as a picture (see-through objects, or a
    /// form field with no look of its own): the caller then covers the area with one.
    fn draw_page_on_printer(&self, _index: usize, _dc: isize, _at: [i32; 4], _rotation: Rotation) -> Result<bool> {
        Err(PdfError::Unsupported("drawing on a printer"))
    }

    /// Marks already on a page, each with PDFium's index for it.
    ///
    /// Empty by default: a document that cannot report annotations is not an
    /// error, it simply has none to show. Types this engine does not model are
    /// skipped rather than guessed at — see [`IndexedAnnotation`] for why that
    /// makes the index, not the list position, the thing to address them by.
    fn annotations(&self, _page_index: usize) -> Result<Vec<IndexedAnnotation>> {
        Ok(Vec::new())
    }

    /// The links on a page that go to another page of this same document — a
    /// contents list, a "back to the index", a cross-reference.
    ///
    /// Apart from [`Document::annotations`] on purpose: that lists marks this
    /// engine can show, move and remove, and a `/GoTo` link is none of those —
    /// it is something a reader follows. Empty by default, for the same reason
    /// `annotations` is.
    fn internal_links(&self, _page_index: usize) -> Result<Vec<InternalLink>> {
        Ok(Vec::new())
    }

    /// Every bookmark in the document's own outline tree, top level only, in
    /// the order they appear: its title and which page it goes to.
    ///
    /// Empty by default, the same reasoning as [`Document::annotations`] —
    /// a document with no outline, or a backend that cannot read one, simply
    /// has nothing to list. Nesting is not modelled: a bookmark with
    /// children is reported alongside its siblings with none of its own,
    /// which is the whole tree PDFium's own read API hands back for the one
    /// thing this app ever writes — a flat list, appended to.
    fn bookmarks(&self) -> Result<Vec<(String, usize)>> {
        Ok(Vec::new())
    }

    /// Every bookmark that goes to a page, those inside others too: how deep it
    /// is, its title and its page.
    fn outline(&self) -> Result<Vec<(usize, String, usize)>> {
        Ok(self.bookmarks()?.into_iter().map(|(title, page)| (0, title, page)).collect())
    }

    /// Whether the document has a form in it.
    fn has_form(&self) -> bool {
        false
    }

    /// What the file calls a page — "iv", "A-3" — where that is not its number.
    fn page_label(&self, _index: usize) -> Option<String> {
        None
    }

    /// The document as it is now, as a file [`crate::pdf::File`] can read: with no
    /// password, whatever it was opened with.
    fn plain_bytes(&self) -> Result<Vec<u8>> {
        Err(PdfError::Unsupported("reading this document's file"))
    }

    /// The name and the bytes of the file attached at `index` of a page's marks.
    fn attached_file(&self, _page_index: usize, _index: usize) -> Result<(String, Vec<u8>)> {
        Err(PdfError::Unsupported("files attached to this document"))
    }

    /// Every run of text on a page, in the order the file stores them.
    ///
    /// A read, so it lives on `Document` rather than beside the write: showing
    /// somebody what is on a page should not require the power to change it.
    fn text_runs(&self, _page_index: usize) -> Result<Vec<TextRun>> {
        Ok(Vec::new())
    }

    /// Every text object on a page as a run, with **nothing filtered out** —
    /// [`Document::text_runs`] without its area filter, for a caller that
    /// wants to decide for itself what is clickable and what is visible.
    ///
    /// What `text_runs` leaves out is here: a run with no ink area (a blank
    /// one, a lone space). Every run keeps its colour as drawn, alpha 0
    /// included. `size` is the effective one, with the text matrix's scale
    /// folded in — what [`Document::text_runs_some`] reports, and not the bare
    /// `Tf` size that `1 Tf` under an 8x matrix would give.
    ///
    /// **What it costs grows with the page, linearly now.** A page of up to
    /// 1,500 text objects has the words of each read through PDFium's own call,
    /// one object at a time — about 66 ms at 1,500 and quadratic beyond (5,000
    /// objects take 0.75 s, 10,000 take 3.3 s, 40,000 take about 140 s) — and a larger
    /// page has all of them read in one pass over its characters, the same words
    /// (see [`crate::document::pdfium_doc::PdfiumDocument::text_words_by_characters`]),
    /// 50,000 objects in 0.3 s. [`Document::page_scale`] says how big a page is
    /// before any of this is asked.
    ///
    /// The same list as `text_runs` for a backend that does not tell the two
    /// apart.
    fn text_runs_unfiltered(&self, page_index: usize) -> Result<Vec<TextRun>> {
        self.text_runs(page_index)
    }

    /// Every text object's own bounding rect, without its words — the
    /// hit-testing half of [`Self::text_runs`]. See
    /// [`crate::document::pdfium_doc::PdfiumDocument::text_run_rects`] for
    /// why this earns its own method rather than a caller just reading
    /// `.rect` off `text_runs()`'s own answer: the whole point is not paying
    /// for the words of every run a click did not land on.
    fn text_run_rects(&self, _page_index: usize) -> Result<Vec<(usize, Rect)>> {
        Ok(Vec::new())
    }

    /// One text object's own full run — words included — by object index.
    /// See [`crate::document::pdfium_doc::PdfiumDocument::text_run_at`] for
    /// why this earns its own method rather than a caller reading one entry
    /// off `text_runs()`'s own answer: the whole point is not paying for
    /// every other run's words just to reach the one already known by id.
    /// `None` for an index that is not a text run at all — not an error, the
    /// same as `text_runs()` leaving such an object out of its own list.
    fn text_run_at(&self, _page_index: usize, _object: usize) -> Result<Option<TextRun>> {
        Ok(None)
    }

    /// Full runs — words included — for just the given objects. The middle
    /// ground between `text_runs()` (every run) and [`Self::text_run_at`]
    /// (one run, but a page open and a text layer are paid again on every
    /// call — about 12 ms each on the datasheet, so a few dozen runs fetched
    /// one call at a time cost more than every run on the page does at once).
    /// A caller after several specific runs pays that once here and reads
    /// the words only of the ones actually asked for. Order matches the page's own
    /// object order, not `wanted`'s; an id not on the page, or not a text
    /// run, is silently absent from the answer.
    fn text_runs_some(&self, _page_index: usize, _wanted: &std::collections::HashSet<usize>) -> Result<Vec<TextRun>> {
        Ok(Vec::new())
    }

    /// **What the page draws these pieces with, beyond font, size and colour** —
    /// character spacing, horizontal scaling, rise, and whether a line of this
    /// app's lies under or through each — in the units a [`SpanStyle`] writes
    /// them (see [`RunTextLook`]), so that what the Edit Text box shows is what
    /// writing it back would leave. An object that is not a text run, or whose
    /// drawing operator cannot be followed, is absent from the answer: the
    /// caller reads that as a piece with no look of its own. Read from one page
    /// open and one parse of its stream.
    fn run_text_looks(
        &self,
        _page_index: usize,
        _wanted: &std::collections::HashSet<usize>,
    ) -> Result<std::collections::HashMap<usize, RunTextLook>> {
        Ok(std::collections::HashMap::new())
    }

    /// **Temporary diagnostic.** The timing breakdown
    /// [`crate::document::pdfium_doc::PdfiumDocument::set_runs_in_stream`]
    /// left behind on its last call, taken rather than cloned — a caller
    /// asks for this once, right after the call it describes, to put in its
    /// own log. Reported from use: a paragraph apply that measured fast,
    /// repeatedly, as an isolated single edit in a fresh test still took
    /// several seconds in the real running app in a way that grew across a
    /// session — this exists to see which part of a real call actually
    /// spent that time, from the session itself, since `eprintln!` has
    /// nowhere to go in a windowed build with no console attached.
    fn take_last_batch_timing(&mut self) -> Vec<(&'static str, std::time::Duration)> {
        Vec::new()
    }

    /// Every image on a page, in the order the file stores them.
    ///
    /// A read, so it sits beside [`Document::text_runs`] rather than next to
    /// the write. What Lock needs to offer an image as something selectable,
    /// and what a right-click has to hit-test against.
    /// Things on a page somebody would not want to send out.
    ///
    /// **Candidates, not decisions.** See [`crate::document::sensitive`] — this
    /// finds what can be *checked*, and a person chooses what to do about it.
    /// Each comes back with the rectangle it occupies, ready to hand to
    /// [`DocumentMut::redact`] or to a lock.
    fn sensitive_on(&self, page_index: usize) -> Result<Vec<SensitiveOnPage>> {
        let characters = self.page(page_index)?.characters()?;

        let mut out = Vec::new();
        for found in crate::document::sensitive::scan(&characters.text) {
            // The boxes are per character and the finds are in characters, so
            // the two line up without conversion — which is the whole reason
            // `sensitive` counts in characters rather than bytes.
            let mut area =
                Rect { left: f32::MAX, top: f32::MAX, right: f32::MIN, bottom: f32::MIN };
            for index in found.at.clone() {
                let Some(b) = characters.boxes.get(index * 4..index * 4 + 4) else { continue };
                area.left = area.left.min(b[0]);
                area.top = area.top.min(b[1]);
                area.right = area.right.max(b[2]);
                area.bottom = area.bottom.max(b[3]);
            }
            if area.right <= area.left {
                // Found in the text but not on the page — nothing to point at,
                // so nothing to offer.
                continue;
            }
            out.push(SensitiveOnPage {
                kind: found.kind,
                text: found.text,
                area,
                page_index,
            });
        }
        Ok(out)
    }

    fn images_on(&self, _page_index: usize) -> Result<Vec<PageImage>> {
        Ok(Vec::new())
    }

    /// The pictures drawn on a page themselves, for saving as files: those inside
    /// a group too, and none smaller than `smallest` pixels on either side.
    fn pictures_on(&self, _page_index: usize, _smallest: u32) -> Result<Vec<Picture>> {
        Err(PdfError::Unsupported("taking pictures out of this document"))
    }

    /// The bytes of the font one text run is drawn in, if it can be had.
    ///
    /// **What Obfuscate needs and [`crate::crypto::tweak::coverage`] cannot
    /// give it.** That function answers for fonts the *app* registered and
    /// returns [`crate::crypto::tweak::Coverage::Unknown`] for a document's
    /// own — correctly, since it has no way to open one. Taken literally that
    /// refuses every obfuscation, because `Unknown` is never safe.
    ///
    /// It matters because FF1 preserves the alphabet but not the characters: a
    /// part number using seven distinct digits can be replaced by one using all
    /// ten, and an embedded font is usually subset to the glyphs the document
    /// already needed. `pdfium_doc`'s own text-splitting names this exact
    /// failure and sidesteps it by only ever writing a subset of what was
    /// already drawn — which is not open to a feature whose whole job is
    /// writing something else.
    ///
    /// `None` where there is no font to read rather than an error: a page
    /// object that is not text has no font, and that is an answer rather than a
    /// fault. Note that PDFium substitutes for a non-embedded font, so bytes
    /// coming back do not prove the document carried them — see
    /// [`Document::run_font_is_embedded`].
    fn run_font_data(&self, _page_index: usize, _object: usize) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    /// Whether that font is embedded in the document rather than substituted.
    ///
    /// A substituted font is the *viewer's* answer to a name in the file, and
    /// another reader will substitute differently — so its coverage says
    /// nothing about what a third party will see.
    fn run_font_is_embedded(&self, _page_index: usize, _object: usize) -> Result<bool> {
        Ok(false)
    }

    /// The words of some runs **as the page draws them**, for those that can be
    /// read that way. See `PdfiumDocument::exact_run_texts`: PDFium's text layer
    /// folds a run of space glyphs into one space, and this puts them back.
    /// Empty where a document has no way to say.
    fn run_exact_texts(
        &self,
        _page_index: usize,
        _objects: &[usize],
    ) -> Result<std::collections::HashMap<usize, String>> {
        Ok(std::collections::HashMap::new())
    }

    /// The name this run's own font goes by — its `/BaseFont`, as the reader
    /// already knows it, whether or not the font is embedded.
    ///
    /// Unlike [`Document::run_font_data`], which has nothing to answer with
    /// for a document's own standard font (Helvetica, Times) with no font
    /// program to read, a name always exists: it is what the run editor
    /// shows for "which font is this written in", so a run in an unembedded
    /// standard face must not read as "no font" any more than one whose
    /// program is right there in the file.
    fn run_font_name(&self, _page_index: usize, _object: usize) -> Result<Option<String>> {
        Ok(None)
    }

    /// Every text run's own font name, for the whole page in one pass.
    ///
    /// **What [`Document::run_font_name`] costs when asked once per run on a
    /// real, busy page.** Reported from use as the app freezing solid:
    /// matching one run's properties to every mismatched run elsewhere on
    /// the page used to call `run_font_name` once per run to find them, and
    /// each of those calls opens the page fresh to answer one question — a
    /// few hundred runs meant a few hundred page-opens for what one walk of
    /// the page already open here answers for all of them at once. Missing
    /// only for objects `run_font_name` itself would answer `None` for (not
    /// text, or no font at all), so a caller can still tell "no font" apart
    /// from "never asked".
    fn run_font_names(&self, _page_index: usize) -> Result<std::collections::HashMap<usize, String>> {
        Ok(std::collections::HashMap::new())
    }

    /// Every text run's [`RunStyle`] — which font program draws it, how thick
    /// that font's strokes are, which way it runs — for the whole page in one
    /// pass, keyed by object index like [`Document::run_font_names`].
    ///
    /// **It exists because `run_font_names` cannot answer the question it is
    /// asked.** A page whose producer stored several weights of one face under
    /// a single name reads as one font throughout, so "is this run in the same
    /// font as that one" was always "yes" and a heading could not be told from
    /// the body beside it. See [`RunStyle`] for what is measured instead, and
    /// for what a caller must not assume about it.
    ///
    /// Covers every text object, with or without ink. Missing only where PDFium
    /// has no font for the object at all — not an object that merely has no
    /// readable name, which `run_font_names` leaves out and this does not. The
    /// default is an empty map, for a document with no fonts to ask.
    fn run_styles(&self, _page_index: usize) -> Result<std::collections::HashMap<usize, RunStyle>> {
        Ok(std::collections::HashMap::new())
    }

    /// How many objects a page holds and how many of them are text — counted,
    /// not read: no word is extracted and no font is touched.
    ///
    /// **For deciding whether to read a page at all.** Reading the text of a page
    /// (and listing its shapes) costs by these numbers, and on a page of tens of
    /// thousands of objects it costs more than anyone will wait; this costs a page
    /// open and one question per object — milliseconds where reading took
    /// minutes. See [`PageScale`] for exactly what is counted. The default is
    /// nothing counted, for a document with no page to open.
    fn page_scale(&self, _page_index: usize) -> Result<PageScale> {
        Ok(PageScale::default())
    }

    /// [`Self::page_scale`], [`Self::annotations`], [`Self::internal_links`]
    /// and the page's characters together. Asked one by one, each loads the
    /// page, and a load parses its whole content stream; an engine that can
    /// answer all four from one load should.
    fn page_reads(&self, page_index: usize) -> PageReads {
        reads_apart(self, page_index)
    }

    /// Every text mark on a page, as the blobs the app stored beside them.
    ///
    /// Empty by default, and empty for every page this app has never written
    /// words onto. Text is page content rather than an annotation, so it appears
    /// in neither [`Document::annotations`] nor any index — these blobs are what
    /// make saved words a mark again instead of part of the page.
    fn text_marks(&self, _page_index: usize) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    /// Every page's drawing scales, in drawing order: where two overlap, the
    /// later one wins. Read from the whole file, so asked for when measuring
    /// starts rather than while drawing.
    fn page_scales(&self) -> Result<Vec<Vec<DrawingScale>>> {
        Ok(Vec::new())
    }

    /// The pages that carry measurements, Pagify's or another program's. Asked
    /// of the file as a whole: listing a page's marks loads the page.
    fn measured_pages(&self) -> Result<Vec<usize>> {
        Ok(Vec::new())
    }

    /// Whether any page could hold a text mark ([`Self::text_marks`]).
    /// `false` is a promise that none does; `true` is only a maybe. Asking
    /// every page loads every page, which on a CAD set is most of the time
    /// the document takes to open.
    fn may_hold_text_marks(&self) -> bool {
        true
    }

    /// The document as it stands, as bytes another reader can open: unsaved
    /// edits included, no password. For a second renderer to draw from
    /// (`pagify_shell::preview`); `Unsupported` where there is no such copy.
    fn current_bytes(&self) -> Result<Vec<u8>> {
        Err(PdfError::Unsupported("this document has no copy to give"))
    }

    /// What this document permits, when it is encrypted.
    ///
    /// `None` for a document with no password, and that is not the same as
    /// "everything permitted": permission bits in an unencrypted file are
    /// decoration, since nothing enforces them and every reader ignores them.
    /// Saying so is the honest answer; reporting "everything permitted" would
    /// suggest a restriction is possible and simply not in force.
    fn permissions(&self) -> Option<crate::pdf::encrypt::Permissions> {
        None
    }

    /// The face the last edit fell back to, if it was not the run's own.
    ///
    /// `None` when the words were written in the font that was already there,
    /// which is the ordinary case and the one nobody needs telling about.
    fn substituted_face(&self) -> Option<String> {
        None
    }

    /// Whether the file had to be mended in memory to be opened — a file an
    /// earlier build damaged when it saved it. The file on disk is as it was
    /// until it is saved over. `false` for every ordinary document.
    fn repaired_on_open(&self) -> bool {
        false
    }


    /// Shift one page object by a distance, in page points.
    ///
    /// Text, image or path alike — a reader dragging something on a page does
    /// not distinguish, and neither does this.
    ///
    /// **This re-emits the page's content stream**, which is the one thing this
    /// crate avoids wherever it can: PDFium's object model is the only way to
    /// move an object, and committing a change to it needs
    /// `FPDFPage_GenerateContent`. Measured before it was offered — see the
    /// tests — because a move that quietly reflowed the paragraph beside it
    /// would be a poor trade.
    /// What one step up or down through the drawing order would pass — the
    /// nearest thing in that direction that **overlaps** this one.
    ///
    /// **Stacking is only visible where things overlap.** A step past the next
    /// object in the file is invisible when that object is on the other side
    /// of the page, which is most of the time; reported from use as "moving up
    /// or down doesn't do anything". So a step is defined against what shares
    /// the object's space. `None` means there is nothing to pass: it is
    /// already in front of, or behind, everything it overlaps.
    fn stacking_neighbour(
        &self,
        _page_index: usize,
        _object: usize,
        _up: bool,
    ) -> Result<Option<DrawnObject>> {
        Err(PdfError::Unsupported("reading the drawing order"))
    }

    /// Resize one thing about a point, keeping that point where it is.
    ///
    /// `anchor` is in page points with a top-left origin — the corner or edge
    /// opposite the one being dragged — and `sx`, `sy` are the factors. Words
    /// inside a text box of their own resize with the box; words sharing a
    /// text object with others cannot be resized this way, because there is
    /// nothing of their own to transform, and are refused — their size is a
    /// font size, which the run editor changes.
    fn scale_object(
        &mut self,
        _page_index: usize,
        _object: usize,
        _anchor: Point,
        _sx: f32,
        _sy: f32,
    ) -> Result<()> {
        Err(PdfError::Unsupported("resizing an object"))
    }

    /// Turn one thing about `pivot`, **clockwise as it is seen on the page** by
    /// `degrees` (negative turns it the other way).
    ///
    /// `pivot` is in page points with a top-left origin — usually the middle of
    /// the thing, so that it turns in place. Words that share a text object with
    /// others cannot be turned on their own, for the reason they cannot be
    /// resized (see [`Document::scale_object`]), and are refused.
    fn rotate_object(
        &mut self,
        _page_index: usize,
        _object: usize,
        _pivot: Point,
        _degrees: f32,
    ) -> Result<()> {
        Err(PdfError::Unsupported("turning an object"))
    }

    /// Make one thing more or less see-through: `opacity` from 0 (invisible)
    /// to 1 (as drawn). Absolute, not cumulative — setting it twice sets it
    /// twice, it does not multiply.
    fn set_opacity(&mut self, _page_index: usize, _object: usize, _opacity: f32) -> Result<()> {
        Err(PdfError::Unsupported("changing an object's opacity"))
    }

    /// Put one thing at the front or the back of the page's drawing order.
    ///
    /// **The only way a PDF stacks anything is the order it draws it**, so this
    /// moves the operators that draw the object to the start or the end of the
    /// content stream — leaving every other byte alone — and re-establishes the
    /// state they were drawn under, because that state is set by operators they
    /// have now been moved away from.
    ///
    /// Words, pictures and shapes. Refuses rather than guess: a clipping path
    /// in force where the object was drawn cannot be reproduced at the other
    /// end of the stream without carrying the clip too, and an object drawn
    /// behind one that is no longer there is a worse answer than declining. A
    /// shape that *sets* a clip is refused for the mirror of that reason —
    /// `q`/`Q` restores the clipping path, so wrapping one would close its clip
    /// at the wrong moment.
    fn restack(
        &mut self,
        _page_index: usize,
        _object: usize,
        _where_to: Stacking,
    ) -> Result<()> {
        Err(PdfError::Unsupported("changing the drawing order"))
    }

    fn move_object(&mut self, _page_index: usize, _object: usize, _by: Point) -> Result<()> {
        Err(PdfError::Unsupported("moving an object on this page"))
    }

    /// Take one picture, shape or run of words off the page entirely — its
    /// drawing operators removed from the content stream, not hidden under
    /// something else. The same object-locating logic [`Self::move_object`]
    /// and [`Self::scale_object`] use, so it refuses on exactly the pages
    /// those do (a picture or shape drawn in a way this cannot follow) and
    /// succeeds everywhere they succeed — deleting never needs a run's own
    /// scope the way a geometric resize does, so it is not refused for a
    /// shared text box the way that is.
    fn remove_object(&mut self, _page_index: usize, _object: usize) -> Result<()> {
        Err(PdfError::Unsupported("removing an object from this page"))
    }

    /// Take several objects off one page in a single pass.
    ///
    /// Not [`Self::remove_object`] called once per object: each one of those
    /// re-saves and re-parses the whole document to locate and splice out just
    /// one object's operators, which is fine for one object and ruinous for a
    /// marquee selection of hundreds. The default here just does that anyway
    /// (so nothing but the real engine needs to care this method exists);
    /// [`crate::document::pdfium_doc::PdfiumDocument`] overrides it to pay the
    /// save/parse cost once for the whole batch instead of once per object.
    fn remove_objects(&mut self, page_index: usize, objects: &[usize]) -> Result<()> {
        // Highest object index first, same reason `delete_group` already sorted
        // its own loop this way: removing one object shifts nothing's *index*
        // (objects are addressed by content-stream position, not by a list that
        // shrinks), so order would not matter for correctness — but matching the
        // established convention costs nothing and keeps this and the override
        // trivially comparable in tests.
        let mut sorted: Vec<usize> = objects.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        for object in sorted {
            self.remove_object(page_index, object)?;
        }
        Ok(())
    }

    /// Turn one run of words into one object per character — the same run,
    /// drawn the same way, just no longer as a single object a click can
    /// only take or leave whole.
    ///
    /// Idempotent-ish: a run already down to one character is left alone
    /// rather than treated as an error, so a caller does not have to check
    /// first. Declines a run something else's drawing continues right after
    /// with no positioning operator between them — splitting that one would
    /// need to shift what follows character by character too, which
    /// [`Self::move_object`] itself declines for the same shared-line
    /// reason (see `object_wrap_site`).
    fn split_run_into_characters(&mut self, _page_index: usize, _object: usize) -> Result<()> {
        Err(PdfError::Unsupported("splitting this into characters"))
    }

    /// The area one page object covers.
    ///
    /// **For the case where a drawn word is part of something bigger.** A
    /// heading converted to outlines is often a single path holding every
    /// letter of it, and a rectangle around one word merely crosses that path
    /// rather than containing it — which is the difference between a shape that
    /// can be taken off the page and one that cannot. A caller told *which*
    /// object is in the way needs to know how far it reaches.
    /// Everything drawn on a page, bottom first.
    ///
    /// The order is the page's own drawing order, which is the only stacking a
    /// PDF has — see [`DrawnObject`].
    fn drawn_objects(&self, _page_index: usize) -> Result<Vec<DrawnObject>> {
        Err(PdfError::Unsupported("listing what a page draws"))
    }

    /// Where the lines a page draws begin, turn and end: what a measurement is
    /// taken from. In no particular order, and with repeats.
    fn line_ends(&self, _page_index: usize) -> Result<Vec<Point>> {
        Ok(Vec::new())
    }

    /// Every path a page draws, those inside its groups too, in no particular
    /// order: what tells a table's rules from a drawing.
    fn page_shapes(&self, _page_index: usize) -> Result<Vec<PageShape>> {
        Ok(Vec::new())
    }

    /// Some of a page's pictures and shapes, lifted out of its content stream
    /// into a one-page clip that draws exactly them — the page's own operators
    /// and original images, not a picture of them. Words are refused.
    fn lift_objects(&self, _page_index: usize, _objects: &[usize]) -> Result<Lifted> {
        Err(PdfError::Unsupported("copying drawings as lines"))
    }

    /// The paths of a page — exactly the entries of [`Document::drawn_objects`]
    /// whose kind is [`DrawnKind::Shape`], the same ones in the same order — for
    /// a caller that has no use for the rest.
    ///
    /// **It exists because the rest is the expensive part.** Listing everything
    /// a page draws reads the words of every text object to give each a label,
    /// and that read is slower than the page has objects (an object costs as much
    /// as the characters on the page); the paths of the same page are a walk. A
    /// block detector wants rules, boxes and outlined words and nothing else.
    /// The default is `drawn_objects` filtered, correct for any backend.
    fn drawn_shapes(&self, page_index: usize) -> Result<Vec<DrawnObject>> {
        Ok(self
            .drawn_objects(page_index)?
            .into_iter()
            .filter(|d| d.kind == DrawnKind::Shape)
            .collect())
    }

    /// The walk [`Document::drawn_objects`] and [`Document::drawn_shapes`] are
    /// both made of, for a backend that has one: `shapes_only` skips what only
    /// the other needs (the words of every text object, the pictures'
    /// descriptions) and returns the page's shapes. Not for a caller to use
    /// directly — and an implementor that has no such walk leaves it alone.
    fn drawn_walk(&self, _page_index: usize, _shapes_only: bool) -> Result<Vec<DrawnObject>> {
        Err(PdfError::Unsupported("listing what a page draws"))
    }

    fn object_bounds(&self, _page_index: usize, _object: usize) -> Result<Rect> {
        Err(PdfError::Unsupported("measuring an object on this page"))
    }

    /// One path object's own ink, flattened to polylines in page points
    /// (top-left origin, the same space [`DrawnObject::rect`] already uses)
    /// — a contour per closed or open sub-path, curves already sampled into
    /// line segments.
    ///
    /// **For hit-testing against the actual shape, not its bounding box.**
    /// [`DrawnObject::rect`] alone cannot tell a click near a long diagonal
    /// line from a click anywhere in the mostly-empty box that line's
    /// bounding rect sweeps out — reported from use on an AutoCAD export,
    /// where that box routinely also covers a dozen nearby outlined-glyph
    /// paths with far smaller boxes of their own, so the smallest-box
    /// heuristic every bounding-box hit test uses picked a random letter
    /// instead of the line someone actually clicked on. Called per
    /// *candidate* object a bounding-box pass has already narrowed things
    /// down to, not for a whole page at once — walking every path object on
    /// a 28,000-object CAD page to answer one click would cost far more than
    /// the handful of candidates actually near it.
    ///
    /// `Err`/empty for anything that is not a path object (words, pictures,
    /// groups) or where the engine cannot say — callers fall back to the
    /// bounding box they already had.
    fn object_outline(&self, _page_index: usize, _object: usize) -> Result<Vec<Vec<(f32, f32)>>> {
        Err(PdfError::Unsupported("reading this object's own path"))
    }

    /// The signatures placed on a page, as opposed to any other ink on it.
    ///
    /// Empty for a document that has none, and for one this program did not
    /// place them in — see [`SignatureMark`] for how the two are told apart.
    fn signature_marks(&self, _page_index: usize) -> Result<Vec<SignatureMark>> {
        Ok(Vec::new())
    }

    /// The same, for a signature that is a picture — see [`ImageSignatureMark`].
    fn image_signature_marks(&self, _page_index: usize) -> Result<Vec<ImageSignatureMark>> {
        Ok(Vec::new())
    }

    /// The plain pictures placed on a page — see [`PlacedImageMark`].
    fn placed_image_marks(&self, _page_index: usize) -> Result<Vec<PlacedImageMark>> {
        Ok(Vec::new())
    }

    /// How many annotations a page carries, of any type.
    ///
    /// Separate from [`Document::annotations`] because it answers a different
    /// question and is far cheaper: it counts what is actually on the page,
    /// including the widgets and links this engine does not model. That makes it
    /// the honest check that a save really wrote something — reading back through
    /// our own model could only ever confirm that we can parse what we wrote.
    fn annotation_count(&self, _page_index: usize) -> Result<usize> {
        Ok(0)
    }

    /// Whether the page read last may stay loaded for the next read of it, and let it go when
    /// not. Off for a document nobody asked it of. Asked by the registry, whose lock and whose
    /// one way to a change ([`Self::as_document_mut`]) are what make it safe.
    fn keep_read_page(&mut self, _keep: bool) {}

    /// `Some` only for implementations that can mutate and save the file.
    ///
    /// Every mutation reaches a document through here and then through a
    /// [`Command`](crate::command::Command); there is no other way in, which is
    /// what keeps batch processing and scripting cheap to add later.
    ///
    /// Not named `as_mut`: on a `Box<dyn Document>` that resolves to `Box`'s own
    /// inherent method instead, silently handing back the document rather than
    /// its mutation interface.
    fn as_document_mut(&mut self) -> Option<&mut dyn DocumentMut> {
        None
    }

    /// This document's handle in whatever backend opened it, as an opaque
    /// number. `None` for a backend that has no such thing.
    ///
    /// The one place a backend detail reaches the trait, and it is here
    /// because moving pages needs *two* documents at once — the trait's
    /// methods each borrow one. Kept as a `usize` so the trait itself stays
    /// free of PDFium types; only the implementation knows what it means, and
    /// only that implementation may interpret it.
    fn backend_handle(&self) -> Option<usize> {
        None
    }

    /// Bounds check shared by every implementation.
    fn validate_page_index(&self, index: usize) -> Result<()> {
        let count = self.page_count();
        if index >= count {
            return Err(crate::error::PdfError::PageOutOfRange { index, count });
        }
        Ok(())
    }
}

/// A page lifted out of a document, held so it can be put back.
///
/// Deleting a page in PDFium destroys it, so undo cannot work by remembering an
/// index — the content has to be kept. This owns that content, and it is
/// deliberately opaque: whether it ends up as a one-page scratch document or as
/// serialised object bytes is the implementation's business, and nothing above
/// the engine should be able to inspect or rebuild one.
///
/// It is **not** serialisable and never leaves the process. See [`UndoRecord`].
#[derive(Debug)]
pub struct RemovedPage {
    /// The page's own size, which is all any caller legitimately needs.
    pub size: PageSize,
    /// Engine-owned payload. Written and read by the PDFium implementation; the
    /// page tree has no other way to hand content back after a delete.
    #[allow(dead_code)]
    pub(crate) payload: Vec<u8>,
}

impl RemovedPage {
    #[allow(dead_code)] // The PDFium implementation is the first non-test caller.
    pub(crate) fn new(size: PageSize, payload: Vec<u8>) -> Self {
        RemovedPage { size, payload }
    }

    /// Hand the content to whoever is putting the page back, consuming self so a
    /// removed page cannot be restored twice from the same record.
    pub(crate) fn into_payload(self) -> Vec<u8> {
        self.payload
    }
}

/// What the desktop asks a full copy to fix before it is written.
///
/// The defaults are Android's: `save_full_copy` writes exactly what it did. A
/// caller that wants the desktop's own fix-ups asks for them, and supplies the
/// finder — the engine reads no OS font, so its tests stay hermetic.
pub struct SaveFixups<'a> {
    /// The font program for a PostScript name, when the app has it.
    pub find_face: &'a dyn Fn(&str) -> Option<Vec<u8>>,
}

/// The scale one area of a page is drawn at.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawingScale {
    /// Where it holds, top-left origin.
    pub area: Rect,
    pub units_per_point: f64,
    pub unit: String,
}

/// What a fixed-up full copy did.
#[derive(Debug, Default, Clone)]
pub struct SaveFixupReport {
    /// Placed pictures baked into their pages.
    pub pictures: usize,
    /// Pagify's own ink and filled shapes baked into their pages, under a
    /// `/PagifyMarks` tag — the marks a preview and every other viewer now shows.
    pub marks_baked: usize,
    /// Highlights, underlines and ink given an appearance of their own.
    pub marks_drawn: usize,
    /// `/XObject` and `/Font` names taken off pages' resource lists because their drawing no longer
    /// names them — the bytes of a removed picture or line, left behind by Delete.
    pub resources_dropped: usize,
    /// Objects left out of the file because nothing referred to them — the full save's own garbage
    /// collection, as Acrobat's `PDSaveCollectGarbage` and Foxit's full save do.
    pub objects_dropped: usize,
    /// Fonts stored, by the program's own PostScript name, with its size.
    pub fonts_stored: Vec<(String, usize)>,
    /// Fonts the finder could not supply, or supplied only as a variable font.
    pub fonts_missing: Vec<String>,
    /// Simple fonts whose own `/Widths` disagree with the face's by over 2%.
    pub width_mismatches: Vec<String>,
    /// The milliseconds this step took.
    pub elapsed: std::time::Duration,
}

/// Mutation of a document's structure.
///
/// Named for what it does, and deliberately free of annotation vocabulary: marks
/// on a page are objects, and they arrive as commands against the object layer
/// rather than as methods here. The previous trait was shaped the other way round
/// — `add_annotation`, `add_signature`, `remove_annotation` — which left the whole
/// page tree unreachable and made it useless for the write path.
///
/// Every method is reached through a [`Command`](crate::command::Command), which
/// is what makes undo, batch processing and scripting fall out later rather than
/// having to be retrofitted.
pub trait DocumentMut {
    // ------------------------------------------------------------- page tree --

    /// Reorder in place. `order[i]` is the index the page currently at `i` moves to.
    fn reorder_pages(&mut self, order: &[usize]) -> Result<()>;


    /// Remove a page, handing back its content so the deletion can be undone.
    fn delete_page(&mut self, index: usize) -> Result<RemovedPage>;

    /// Put a previously removed page back.
    fn insert_page(&mut self, at: usize, page: RemovedPage) -> Result<()>;

    /// A copy of a page as it stands now, in the form [`DocumentMut::insert_page`]
    /// takes back.
    ///
    /// Exists for redaction's undo. Every other command reverses by describing
    /// the change — put the crop back, write the old words — and redaction
    /// cannot, because what it removes is gone from the object model. The only
    /// honest inverse is a copy of the page from before.
    ///
    /// The cost is the page's own bytes sitting in the undo stack, images and
    /// all, until the entry ages out. `ImportPages` already carries whole PDFs
    /// for the same reason, and the alternative — the one destructive operation
    /// in the app being the only one with no undo — is worse.
    fn snapshot_page(&self, _index: usize) -> Result<RemovedPage> {
        Err(PdfError::Unsupported("copying a page"))
    }

    fn insert_blank_page(
        &mut self,
        at: usize,
        size: PageSize,
        fill: Option<Color>,
        ruling: Ruling,
    ) -> Result<()>;

    /// Persisted rotation, unlike the view rotation the reader applies at render
    /// time — this one survives a save.
    fn set_page_rotation(&mut self, index: usize, quarter_turns: u8) -> Result<()>;

    /// The rotation a page is currently at, in quarter turns.
    ///
    /// Read *before* a change so undo can restore it. Without it an undo record
    /// could only ever put back zero, which is correct exactly when the page was
    /// unrotated to begin with and silently wrong otherwise.
    fn page_rotation(&self, index: usize) -> Result<u8>;

    /// Turn each of `pages` by `quarters` from the way it is now: clockwise, or
    /// anticlockwise below nought. In one go, because a document may have to be
    /// written out to do it.
    fn turn_pages(&mut self, pages: &[usize], quarters: i32) -> Result<()> {
        for &index in pages {
            let to = (i32::from(self.page_rotation(index)?) + quarters).rem_euclid(4);
            self.set_page_rotation(index, to as u8)?;
        }
        Ok(())
    }

    /// The page's crop box, in page points with the origin at the **top left**
    /// — the same convention every other rectangle in this crate uses.
    ///
    /// The crop box is what a reader sees and what this crate reports as the
    /// page size. The media box is the sheet it was laid out on, and the two
    /// differ on any document that has been trimmed.
    fn page_crop(&self, index: usize) -> Result<Rect>;


    /// Set the crop box. Clamped to the media box by the engine — a crop larger
    /// than the sheet is not a page, it is a mistake.
    fn set_page_crop(&mut self, index: usize, crop: Rect) -> Result<()>;

    /// Replace the words in one run, leaving where it sits and how it looks
    /// alone.
    ///
    /// Returns **the words and the appearance it replaced**. Undo needs both,
    /// and reading them here rather than beforehand means they cannot be taken
    /// from a different state than the one the change is applied to.
    fn set_text_run(&mut self, page_index: usize, object: usize, text: &str) -> Result<String> {
        self.set_text_run_styled(page_index, object, text, &TextStyle::default())
            .map(|(words, _)| words)
    }

    /// As [`DocumentMut::set_text_run`], also changing size, colour or position.
    fn set_text_run_styled(
        &mut self,
        page_index: usize,
        object: usize,
        text: &str,
        style: &TextStyle,
    ) -> Result<(String, TextStyle)>;

    /// Several runs on the same page, written as one transaction — the
    /// batched counterpart to [`DocumentMut::set_text_run_styled`], for a
    /// multi-line paragraph's several lines. The default just calls that
    /// once per edit, in order — correct for any implementor, including the
    /// test doubles in this crate's own tests — but pays whatever per-call
    /// cost that method has once per line. [`PdfiumDocument`] overrides this
    /// with a real batch that pays that cost once for the whole group; see
    /// its own doc for why that matters.
    ///
    /// [`PdfiumDocument`]: crate::document::pdfium_doc::PdfiumDocument
    fn set_text_runs_styled(
        &mut self,
        page_index: usize,
        edits: &[(usize, String, TextStyle)],
    ) -> Result<Vec<(String, TextStyle)>> {
        edits
            .iter()
            .map(|(object, text, style)| self.set_text_run_styled(page_index, *object, text, style))
            .collect()
    }

    /// Edit lines of text by **replacing their pieces**, as one transaction.
    ///
    /// For each [`TextLineEdit::Retype`] the first piece is written exactly as
    /// [`DocumentMut::set_text_runs_styled`] writes an edit — its own font where
    /// that can spell the words, another font of the page, or a font the caller
    /// offered; a new size if `style` has one — and every object in `remove` is
    /// taken off the page: its show-text operator and operands are cut out of the
    /// content stream, and the `Tf`, colour and positioning operators around it
    /// stay. A [`TextLineEdit::Remove`] takes a line off outright.
    ///
    /// **Atomic.** Every object is resolved, and every refusal made, before
    /// anything is written; an `Err` leaves the page as it was.
    ///
    /// **Every object number of the page is stale afterwards.** Objects that were
    /// removed are gone, so every object after them has a lower index, and the
    /// page is reopened besides. A caller that kept ids must read the page again.
    ///
    /// **Refused** rather than done wrongly:
    /// - a piece to remove that a *kept* piece depends on for its place. A piece
    ///   drawn with nothing repositioning before it starts where the one before
    ///   it ended, so taking that one out moves it. (A piece placed by a `Td`,
    ///   `Tm`, `T*`, `'` or `"` is placed by its own operator and is not moved.)
    /// - an object that is not a text object of the page, or one named twice;
    /// - a `Retype` whose `style` has a colour or a position, which cannot be
    ///   written in the same step; and text drawn in a clipping render mode.
    ///
    /// **A `Retype` with a `justify_to` is spread to that width.** The new words
    /// are written first as they come, to a copy of the document that is read and
    /// thrown away; PDFium's own box for the retyped piece says how far it falls
    /// from the width asked for, and the words are then written with a `TJ`
    /// spacing number after each of the line's gaps — the spaces between its first
    /// and last letters, or the places between the letters of a line of one word —
    /// the same share of the difference at each, so that the box is exactly that
    /// wide. The numbers are part of the operator that draws the line: **no `Tw`,
    /// `Tc` or `Tz` is written, and nothing is left in force for the lines drawn
    /// after it.** It works for a composite font as for a simple one (a `Tw`
    /// finds no single-byte space in a two-byte font), whatever `Tc`, `Tw` or `Tz`
    /// is in force where the line is drawn (they are in the width that is
    /// measured), and with a font the edit has to write into the file. A line
    /// that is **refused, with nothing written, and the whole batch with it**:
    /// text drawn at an angle or vertically (its box is not its width), a line
    /// of one character (no gap to open), a line so much wider than the width
    /// that its gaps would have to close by more than a third of an em (words on
    /// top of each other), a single word that would have to open by more than a
    /// third of an em between its letters, and a width that is not a positive
    /// number.
    ///
    /// Lines that each need a new font written into the file go one at a time
    /// instead of in one pass — slower, and still all or nothing.
    ///
    /// The quote operators `'` and `"` move to the next line before they draw,
    /// so one that is removed is replaced by the `T*` it contains (with the
    /// `Tw` and `Tc` a `"` sets) and the lines after it keep their place.
    ///
    /// Undo is by a page snapshot, taken by [`crate::command::Command::ReplaceTextLines`]
    /// before this runs; this method does not take one.
    fn replace_text_lines(&mut self, _page_index: usize, _edits: &[TextLineEdit]) -> Result<()> {
        Err(PdfError::Unsupported("replacing the lines of text on this page"))
    }

    // ------------------------------------------------------------- object --
    // Named again here, `_mut`-suffixed, rather than reached through
    // `Document` alone: [`Command::execute`] only ever holds a
    // `&mut dyn DocumentMut` — the one door every mutation goes through so
    // undo, redo and scripting do not each need their own — and a type
    // implementing both traits under the *same* method name make an
    // ordinary `doc.move_object(...)` call ambiguous the moment both are in
    // scope, on every caller that ever holds the concrete type rather than
    // a trait object, existing ones included.
    // [`PdfiumDocument`](crate::document::pdfium_doc::PdfiumDocument)
    // implements these by calling straight through to its own [`Document`]
    // methods, so there is exactly one real implementation of each; this is
    // only the second name for it that the command stack can see.

    /// See [`Document::move_object`].
    fn move_object_mut(&mut self, _page_index: usize, _object: usize, _by: Point) -> Result<()> {
        Err(PdfError::Unsupported("moving an object on this page"))
    }

    /// Move several objects of one page by the same distance in one edit — see
    /// [`crate::command::Command::MoveObjects`]. A refusal changes nothing,
    /// and the command then moves them one at a time.
    fn move_objects_mut(&mut self, _page_index: usize, _objects: &[usize], _by: Point) -> Result<()> {
        Err(PdfError::Unsupported("moving several objects in one go"))
    }

    /// Move several objects of one page, **each by its own distance**, in one edit — see
    /// [`crate::command::Command::MoveObjectsEach`]: the lines of a paragraph centred or set right
    /// move by different amounts. A refusal changes nothing, and the command then moves them one
    /// at a time.
    fn move_objects_each_mut(&mut self, _page_index: usize, _moves: &[(usize, Point)]) -> Result<()> {
        Err(PdfError::Unsupported("moving several objects in one go"))
    }

    /// See [`Document::restack`].
    fn restack_mut(&mut self, _page_index: usize, _object: usize, _where_to: Stacking) -> Result<()> {
        Err(PdfError::Unsupported("changing the drawing order"))
    }

    /// See [`Document::set_opacity`].
    fn set_opacity_mut(&mut self, _page_index: usize, _object: usize, _opacity: f32) -> Result<()> {
        Err(PdfError::Unsupported("changing how see-through this is"))
    }

    /// Resize several objects of one page about the same point in one edit —
    /// see [`crate::command::Command::ScaleObjects`]. A refusal changes
    /// nothing, and the command then resizes them one at a time.
    fn scale_objects_mut(&mut self, _page_index: usize, _objects: &[usize], _anchor: Point, _sx: f32, _sy: f32) -> Result<()> {
        Err(PdfError::Unsupported("resizing several objects in one go"))
    }

    /// See [`Document::scale_object`].
    fn scale_object_mut(
        &mut self,
        _page_index: usize,
        _object: usize,
        _anchor: Point,
        _sx: f32,
        _sy: f32,
    ) -> Result<()> {
        Err(PdfError::Unsupported("resizing an object on this page"))
    }

    /// See [`Document::rotate_object`].
    fn rotate_object_mut(
        &mut self,
        _page_index: usize,
        _object: usize,
        _pivot: Point,
        _degrees: f32,
    ) -> Result<()> {
        Err(PdfError::Unsupported("turning an object on this page"))
    }

    /// See [`Document::remove_object`].
    fn remove_object_mut(&mut self, _page_index: usize, _object: usize) -> Result<()> {
        Err(PdfError::Unsupported("removing an object from this page"))
    }

    /// Put a lifted clip ([`Document::lift_objects`]) down on a page, its
    /// operators written into the page's own drawing so each pasted line is a
    /// shape of the page's, centred on `at` (page points, top-left origin).
    /// Checked before it is kept; a refusal changes nothing.
    fn paste_lifted_mut(&mut self, _page_index: usize, _lifted: &[u8], _at: Point) -> Result<()> {
        Err(PdfError::Unsupported("pasting drawings as lines"))
    }

    /// See [`Document::remove_objects`].
    fn remove_objects_mut(&mut self, _page_index: usize, _objects: &[usize]) -> Result<()> {
        Err(PdfError::Unsupported("removing objects from this page"))
    }

    /// See [`Document::split_run_into_characters`].
    fn split_run_into_characters_mut(&mut self, _page_index: usize, _object: usize) -> Result<()> {
        Err(PdfError::Unsupported("splitting this into characters"))
    }

    /// Destroy every piece of content inside a rectangle.
    ///
    /// **Not a black rectangle drawn on top.** The text objects are deleted, the
    /// runs that straddle the edge are rebuilt without the covered characters,
    /// and what is returned says what was destroyed and what — an image crossing
    /// the boundary, a drawing under the mark — survived it.
    ///
    /// The document is left needing a full-copy save afterwards; see
    /// [`DocumentMut::must_save_full_copy`].
    ///
    /// `catalogue` is what turns a page whose words are curves from wholly
    /// refused into partly redactable. **Without one**, a page classified
    /// [`PageTextKind::Outlined`] still refuses outright, unchanged from
    /// before this parameter existed — there being no font is exactly the
    /// case that refusal exists for. **With one**, a path shaped like a
    /// letter is matched against it; matched paths already wholly inside the
    /// rectangle were always removable regardless of shape, and this is what
    /// lets a matched path merely *crossing* the rectangle's edge join them,
    /// rather than sitting forever as [`crate::document::Uncleared::OutlinedText`].
    /// A path that cannot be matched is unaffected either way — still
    /// reported, never guessed at.
    fn redact(
        &mut self,
        _request: &Redaction,
        _catalogue: Option<&glyphs::Catalogue>,
    ) -> Result<RedactionReport> {
        Err(PdfError::Unsupported("redacting this document"))
    }

    /// What a redaction **would** do, without doing any of it.
    ///
    /// The same survey [`DocumentMut::redact`] runs, stopped before it acts. A
    /// caller shows the report, and where the only thing in the way is an image
    /// beside the text rather than the text itself, asks the one person who can
    /// answer whether it matters — instead of refusing on their behalf.
    fn preview_redaction(
        &mut self,
        _request: &Redaction,
        _catalogue: Option<&glyphs::Catalogue>,
    ) -> Result<RedactionReport> {
        Err(PdfError::Unsupported("redacting this document"))
    }

    /// Replace a page with a copy of one.
    ///
    /// Delete-then-insert at the same index, so nothing after it moves. Used by
    /// undo and by unlocking, which are the same operation seen from two sides.
    fn replace_page(&mut self, _index: usize, _pdf: &[u8]) -> Result<()> {
        Err(PdfError::Unsupported("replacing a page"))
    }

    // ------------------------------------------------------------------ lock --

    /// Hide an area, keeping a sealed copy so a passcode can bring it back.
    ///
    /// **Lock hides; Redact destroys.** The content comes off the page exactly
    /// as a redaction takes it, and the page as it was goes into the document
    /// sealed under `passcode`. Everything that refuses a redaction refuses this
    /// too — a page whose words are curves cannot have them taken off it, and
    /// keeping a copy does not change that.
    ///
    /// The sealed copy is written **before** the removal. If the write fails,
    /// nothing has been taken off the page; if the removal then fails, the
    /// document carries a way back to a page that was never changed, which is
    /// harmless. The other order has a window where content is gone and nothing
    /// can return it.
    fn lock_area(
        &mut self,
        _request: &Redaction,
        _passcode: &[u8],
        _catalogue: Option<&glyphs::Catalogue>,
    ) -> Result<RedactionReport> {
        Err(PdfError::Unsupported("locking this document"))
    }

    /// Lock whole pages: seal each one, then leave it blank.
    ///
    /// **Deliberately not [`DocumentMut::lock_area`] over the whole page.**
    /// That routes through redaction, which has to identify and remove text
    /// objects precisely — and therefore refuses a page whose words are curves
    /// or a scan, exactly as `an_outlined_page_refuses_to_lock` pins down.
    /// Hiding an *entire* page needs no precision at all: the page is sealed
    /// and replaced by a blank one of the same size. So this works on every
    /// page, including the outlined and scanned ones area-locking must turn
    /// away, which is what "lock the whole document" has to mean for it to be
    /// worth offering.
    ///
    /// Every page is sealed and the vault written **before any page is
    /// blanked**, for the reason [`DocumentMut::lock_area`] gives: a failure
    /// part-way through then leaves a document carrying copies of pages that
    /// were never changed, rather than blank pages with no way back.
    ///
    /// Returns how many pages were newly locked. A page already locked keeps
    /// the way back it has — see [`crate::crypto::Vault::seal_page`] — and is
    /// not counted again.
    fn lock_pages(&mut self, _pages: &[usize], _passcode: &[u8]) -> Result<usize> {
        Err(PdfError::Unsupported("locking this document"))
    }

    /// Take one image off its page and seal it under a passcode.
    ///
    /// **The image itself is sealed, not the page it sat on.** An image is
    /// self-contained bytes and a matrix, with none of the font dependency that
    /// makes a sealed text run unreliable — so this one object can come back on
    /// its own, which is what a lock badge that unlocks what it sits on has to
    /// mean.
    ///
    /// Returns the id naming that seal from now on.
    fn lock_image(
        &mut self,
        _page_index: usize,
        _object: usize,
        _passcode: &[u8],
    ) -> Result<String> {
        Err(PdfError::Unsupported("locking an image in this document"))
    }

    /// Put one sealed object back where it came from.
    ///
    /// Unlike [`DocumentMut::open_lock`], this restores a single item and
    /// leaves every other seal alone — clicking one badge must not reveal the
    /// rest of the page.
    fn unlock_item(&mut self, _id: &str, _passcode: &[u8]) -> Result<()> {
        Err(PdfError::Unsupported("unlocking an item in this document"))
    }

    /// Everything sealed on one page, for drawing its badges.
    /// Finish any lock that recorded its badge but never took its picture off
    /// the page — and drop the badge where that still cannot be done.
    ///
    /// Returns how many were completed and how many were dropped. Nothing is
    /// touched on a document with no such lock, so this is safe to call on
    /// every open.
    fn repair_locks(&mut self) -> Result<(usize, usize)> {
        Ok((0, 0))
    }

    fn locked_items_on(&self, _page_index: usize) -> Result<Vec<LockedItem>> {
        Ok(Vec::new())
    }

    /// Every locked page's original, decrypted and verified.
    ///
    /// **Verifies before it returns anything.** Each page's tag is checked, and
    /// a single failure fails the call — so a document with one damaged seal
    /// cannot half restore and leave nobody able to say which pages are which.
    /// Nothing is written; the caller puts the pages back through the command
    /// stack so that undo works.
    fn open_lock(&mut self, _passcode: &[u8]) -> Result<Vec<(usize, Vec<u8>)>> {
        Err(PdfError::Unsupported("unlocking this document"))
    }

    /// Which pages have a sealed original in this document.
    fn locked_pages(&self) -> Result<Vec<usize>> {
        Ok(Vec::new())
    }

    /// Whether an incremental save would put back what a redaction removed.
    ///
    /// **The trap this exists for.** `FPDF_INCREMENTAL` keeps the original bytes
    /// verbatim and appends a delta, which is exactly right for preserving a
    /// signature and exactly wrong here: the words are still in the file, at
    /// their original offsets, and any reader that walks the earlier
    /// cross-reference section finds them. A redaction saved incrementally is a
    /// redaction that did not happen.
    fn must_save_full_copy(&self) -> bool {
        false
    }

    /// Put these pages on a sheet of this size, as each is seen: scaled by one
    /// factor and centred, with its marks and its measuring scale. Returns the
    /// document as it was, for [`Self::restore_document`].
    fn resize_pages(&mut self, _pages: &[usize], _width_pt: f32, _height_pt: f32) -> Result<Vec<u8>> {
        Err(PdfError::Unsupported("resizing a page of this document"))
    }

    // ------------------------------------------------------------ annotation --

    /// Add a mark to a page, returning the index PDFium gave it.
    ///
    /// The index is returned rather than assumed, because it is what makes the
    /// addition reversible: undo removes exactly that annotation.
    fn add_annotation(&mut self, page_index: usize, annotation: &Annotation) -> Result<usize>;

    /// Remove a mark and discard it.
    ///
    /// Split from [`DocumentMut::take_annotation`] because the two have very
    /// different requirements and only one of them is hard. Undoing an *add* needs
    /// nothing back — the mark is being thrown away — while undoing a *remove*
    /// needs the mark itself, which means reading quad points, ink lists and
    /// colours back out of PDFium. Keeping them apart is what lets a drawn mark be
    /// undoable before that reading exists.
    fn remove_annotation(&mut self, page_index: usize, index: usize) -> Result<()>;

    /// Remove a mark and hand it back, so the removal can be undone.
    fn take_annotation(&mut self, page_index: usize, index: usize) -> Result<Annotation>;

    /// The app's own description of the text mark [`id`] on this page.
    ///
    /// Stored beside the words when they were written, and handed back untouched.
    /// It is what lets a caption be rebuilt as an editable mark after a save, and
    /// what lets erasing one be undone.
    fn text_mark_restore(&mut self, page_index: usize, id: i32) -> Result<String>;

    /// Take the words of one text mark off the page.
    ///
    /// Every object the write put there carries the id, so this finds all of them
    /// however the page has been edited since — and leaves everything else,
    /// including the document's own text, exactly where it was.
    fn remove_text(&mut self, page_index: usize, id: i32) -> Result<()>;

    /// Take out the drawing Save baked into this page, if there is one.
    ///
    /// Every page object carrying a `/PagifyMarks` mark is removed
    /// **byte-safely**, the way [`DocumentMut::remove_text`] does it: the span
    /// that draws it is cut out of the page's own content, and the page is not
    /// regenerated. Returns how many objects went; **0 is not an error** — a
    /// page nobody baked has none.
    ///
    /// What a page's next commit calls, so the marks it writes as annotations
    /// are drawn once and not over the drawing the last Save left behind.
    fn remove_marked_drawing(&mut self, _page_index: usize) -> Result<usize> {
        Ok(0)
    }

    /// Write recognised words onto a page as invisible, selectable text.
    ///
    /// The page must look **byte-for-byte the same** afterwards. What changes is
    /// that it becomes selectable and searchable — and, because the words are
    /// real text objects, the result then flows back through ordinary
    /// extraction like any other native text. One extraction path, not two.
    ///
    /// Every word is written under [`TEXT_LAYER_ID`], so the whole layer comes
    /// off again in one call and undo needs nothing new.
    fn add_text_layer(&mut self, page_index: usize, words: &[RecognisedWord]) -> Result<usize> {
        let _ = (page_index, words);
        Err(PdfError::Unsupported("writing a text layer to this document"))
    }

    // -------------------------------------------------------------- outline --
    // Catalogue-level, not page content and not a page's own `/Annots` — an
    // outline entry can point at any page in the document, so it needs its
    // own command rather than piggy-backing on `AddAnnotation`. Default
    // implementations refuse, the same way `snapshot_page` does, so the two
    // lightweight `DocumentMut` test doubles elsewhere in this crate need no
    // changes to keep compiling.

    /// Add a bookmark for `page_index` to the end of the document's outline,
    /// after whatever is there already.
    ///
    /// Returns what [`DocumentMut::remove_bookmark`] needs to take back
    /// exactly this one addition and no other — see [`BookmarkAdded`]'s own
    /// doc for why that is more than just the new item's object number.
    fn add_bookmark(&mut self, _title: &str, _page_index: usize) -> Result<BookmarkAdded> {
        Err(PdfError::Unsupported("adding a bookmark to this document"))
    }

    /// Undo an [`DocumentMut::add_bookmark`], from exactly what it returned.
    fn remove_bookmark(&mut self, _added: BookmarkAdded) -> Result<()> {
        Err(PdfError::Unsupported("removing a bookmark from this document"))
    }

    /// A new document holding copies of the given pages. Does not mutate self.
    fn extract_pages(&self, range: &[usize]) -> Result<Box<dyn Document>>;

    /// Copy pages out of another open document into this one, at `at`.
    ///
    /// `indices` is taken in the order given, not sorted: "pages 3, 1 and 2"
    /// is a thing somebody can ask for, and quietly sorting the list hands
    /// them a different document without saying so. An empty list means every
    /// page of the source.
    ///
    /// Returns how many pages arrived, which is what an undo needs in order to
    /// take them back out.
    fn import_pages(
        &mut self,
        source: &dyn Document,
        indices: &[usize],
        at: usize,
    ) -> Result<usize>;

    /// [`DocumentMut::import_pages`], keeping `source` open as long as this
    /// document lives.
    ///
    /// **Why the source outlives the call.** PDFium's `FPDF_ImportPagesByIndex`
    /// clones every reference in a copied page, and
    /// `CPDF_PageOrganizer::UpdateReference` deliberately skips the keys
    /// `Parent`, `Prev` and `First`. That is right for a page tree and wrong
    /// for an annotation: a `Popup`'s `/Parent`, a reply thread's, or a form
    /// widget's is left bound to the **source** `CPDF_Document`. Closing the
    /// source then leaves the destination with a reference into freed memory,
    /// and a later full save walks it — an access violation inside
    /// `pdfium.dll` (`+0x7317e` on the pinned 151.0.7881 build), reported from
    /// use when a page carrying a placed picture and its Popup was pasted into
    /// another document and saved.
    ///
    /// The default is for the lightweight `DocumentMut` doubles used by tests:
    /// it imports and lets the source go, which is safe for pages without
    /// annotation back-references. `PdfiumDocument` overrides it and retains
    /// the source until it is itself dropped.
    fn import_pages_keeping_source(
        &mut self,
        source: Box<dyn Document>,
        indices: &[usize],
        at: usize,
    ) -> Result<usize> {
        let count = self.import_pages(source.as_ref(), indices, at)?;
        drop(source);
        Ok(count)
    }

    // ----------------------------------------------------------- persistence --

    /// Append a delta, leaving the original bytes untouched.
    ///
    /// The default, and not for speed: a digital signature covers a byte range of
    /// the file, so a full rewrite breaks every existing signature and makes it
    /// impossible to add one that survives a later edit.
    ///
    /// Measured on the pinned PDFium via `examples/incremental_probe.rs`: with
    /// `FPDF_INCREMENTAL` the original survives as an exact prefix and a second
    /// `%%EOF` follows it; without the flag the file is rewritten 216 bytes
    /// shorter and the prefix is gone. Note that `pdfium-render`'s own
    /// `save_to_writer` hardcodes the flag to zero, so it takes the second path.
    fn save_incremental(&mut self, dest: &mut dyn Write) -> Result<()>;

    /// A rewritten, compacted copy. Offered as an explicit user action — never as
    /// the default save, because it is the path that destroys signatures.
    fn save_full_copy(&mut self, dest: &mut dyn Write) -> Result<()>;

    /// A rewritten copy with the desktop's own fix-ups before the password:
    /// placed pictures baked into their pages, and fonts the file does not
    /// carry embedded when the app can supply them.
    ///
    /// The default is exactly [`Self::save_full_copy`]. Android shares this
    /// crate and must not change; the desktop asks for these explicitly.
    fn save_full_copy_with_fixups(
        &mut self,
        dest: &mut dyn Write,
        _fixups: &SaveFixups<'_>,
    ) -> Result<SaveFixupReport> {
        self.save_full_copy(dest)?;
        Ok(SaveFixupReport::default())
    }

    /// **Flatten**, as Foxit's Flatten Pages: every visible mark becomes part
    /// of its page — placed pictures, stamps, filled shapes, highlights,
    /// underlines, strike-outs and ink (given an appearance first where they
    /// have none, see [`crate::pdf::flatten::draw_appearances`]). Links, form
    /// fields and notes stay as they are.
    ///
    /// For a file that must look the same where marks are not drawn at all —
    /// Android's and WhatsApp's previews. Returns the document's bytes from
    /// before, which [`Self::restore_document`] puts back: an undo, until the
    /// file is saved.
    fn flatten_marks(&mut self) -> Result<Vec<u8>> {
        Err(PdfError::Unsupported("flattening this document"))
    }

    /// Say what scale these pages are drawn at, in the pages themselves, so it
    /// goes with them when they move and other programs read it. Returns what
    /// [`Self::restore_page_scales`] needs to undo it.
    fn set_page_scale(
        &mut self,
        _pages: &[usize],
        _units_per_point: f64,
        _unit: &str,
    ) -> Result<Vec<(usize, crate::pdf::measure::StoredViewports)>> {
        Err(PdfError::Unsupported("setting a scale on this document"))
    }

    fn restore_page_scales(&mut self, _before: &[(usize, crate::pdf::measure::StoredViewports)]) -> Result<()> {
        Err(PdfError::Unsupported("setting a scale on this document"))
    }

    /// Fill in fields of the form: see [`crate::pdf::form::fill`]. Appended to a signed
    /// document, whose signatures stay good. Returns what the changed fields held before.
    fn fill_form(
        &mut self,
        _values: &crate::pdf::form_data::Answers,
        _faces: &[String],
        _follow: bool,
    ) -> Result<crate::pdf::form_data::Answers> {
        Err(PdfError::Unsupported("filling in a form in this document"))
    }

    /// Change the file itself, as `edit` says to. Refused on a signed document, and
    /// where a page of `pages` has something locked on it. Returns the document's
    /// bytes from before, for [`Self::restore_document`].
    fn edit_file(
        &mut self,
        _pages: &[usize],
        _edit: &dyn Fn(&crate::pdf::File<'_>) -> Result<crate::pdf::page_marks::Edited>,
    ) -> Result<Vec<u8>> {
        Err(PdfError::Unsupported("rewriting this document"))
    }

    /// Put the document back as `bytes` from [`Self::flatten_marks`] had it.
    fn restore_document(&mut self, _bytes: Vec<u8>) -> Result<()> {
        Err(PdfError::Unsupported("restoring this document"))
    }

    /// Put a password on the document — one another reader will ask for.
    ///
    /// **Not the same promise as Lock.** Lock takes content off the page and
    /// keeps a sealed copy inside the file, so the words are gone for anyone
    /// without the passcode but the document itself opens for everybody. This
    /// encrypts the whole file: nothing at all is readable without the
    /// password, in Pagify or anywhere else.
    ///
    /// `owner`, when given, opens the document with the restrictions lifted;
    /// without it the one password does both, which is what "put a password on
    /// this" usually means.
    ///
    /// Applied when the document is next saved, because a password is a
    /// property of the file rather than of what is on the pages — and because
    /// the encryption has to be the last thing that touches the bytes.
    fn secure_document(
        &mut self,
        _user: &[u8],
        _owner: Option<&[u8]>,
        _permissions: crate::pdf::encrypt::Permissions,
    ) -> Result<()> {
        Err(PdfError::Unsupported("this document cannot be secured"))
    }

    /// Put Pagify's own password on the file instead of PDF's.
    ///
    /// **Nothing else will read the result.** See [`crate::pdf::secure_plus`]:
    /// Argon2id and authenticated SM4-GCM, behind a security handler no other
    /// program implements. Measured, PDFium refuses such a file outright and
    /// macOS renders a blank page — no content escapes either way, but neither
    /// can open it.
    ///
    /// That is the trade, and a caller must put it to the person before they
    /// choose it, not afterwards.
    fn secure_document_plus(&mut self, _user: &[u8]) -> Result<()> {
        Err(PdfError::Unsupported("this document cannot be secured"))
    }

    /// Whether the password on this document is Pagify's own.
    fn is_secure_plus(&self) -> bool {
        false
    }

    /// Take the password back off, before it has been saved with one.
    fn unsecure_document(&mut self) -> Result<()> {
        Err(PdfError::Unsupported("this document carries no password"))
    }

    /// Whether a password is waiting to be written on the next save.
    fn is_secured(&self) -> bool {
        false
    }

    /// Whether the file this came from **already** has a password.
    ///
    /// Distinct from [`DocumentMut::is_secured`], which asks whether one is
    /// waiting to be written. This asks whether one is already there — and it
    /// is what says a second password cannot be added, because the content
    /// would be encrypted twice and the file would open for nobody.
    ///
    /// Asked so a caller can refuse before somebody types a password rather
    /// than after.
    fn already_has_password(&self) -> bool {
        false
    }

    /// Whether the file this came from had a password when it was opened.
    ///
    /// Unlike [`DocumentMut::already_has_password`], this does **not** change
    /// when one is on its way off. It answers a different question — "was this
    /// file already encrypted when we got it?" — which is what says whether
    /// writing a password over it in place loses anything.
    fn had_password_on_open(&self) -> bool {
        false
    }

    /// Whether this is the password the document was opened with.
    ///
    /// For changing one: the current password is asked for before a new one is
    /// chosen, so that an unattended open document cannot have its password
    /// changed by whoever walks past it.
    fn password_matches(&self, _typed: &[u8]) -> bool {
        false
    }

    /// What this document carries that is not on its pages.
    ///
    /// Reports; changes nothing. See [`crate::pdf::hidden`] for what counts and
    /// why the two are separate calls.
    fn hidden_data(&mut self) -> Result<crate::pdf::hidden::Hidden> {
        Err(PdfError::Unsupported("this document cannot be surveyed"))
    }

    /// Sign this document with a certificate.
    ///
    /// **A real signature**, not a picture of one: a detached CMS blob over the
    /// bytes of the file, which any reader can check. See
    /// [`crate::pdf::sign`].
    ///
    /// Applied at once rather than at save time, because the signature is over
    /// the file *as written* — anything done afterwards would break it, and it
    /// is better for that to be obvious than for a save to silently invalidate
    /// what somebody just signed.
    fn sign_document(
        &mut self,
        _pkcs12: &[u8],
        _password: &str,
        _about: &crate::pdf::sign::Reason,
    ) -> Result<String> {
        Err(PdfError::Unsupported("signing this document"))
    }

    /// How many signatures this document carries.
    fn signature_count(&self) -> usize {
        0
    }

    /// Check the signatures this document carries.
    ///
    /// Answers whether the file has changed since it was signed — which is
    /// arithmetic — and **not** whether the signer is who they claim to be,
    /// which needs a chain of trust nothing here supplies. See
    /// [`crate::pdf::validate`]; every verdict carries the distinction.
    fn validate_signatures(&mut self) -> Result<Vec<crate::pdf::validate::Signature>> {
        Err(PdfError::Unsupported("checking this document's signatures"))
    }

    /// Put a tick, a cross or a dot on a page.
    ///
    /// # Why these are drawn rather than typed
    ///
    /// A tick is `\u{2713}` and a cross is `\u{2717}`, and neither is in the
    /// fonts a PDF can rely on having — Helvetica has no tick, so typing one
    /// gets a blank box or a substitution nobody chose. Drawn as strokes, they
    /// look the same in every reader and need no font at all.
    ///
    /// They go into the page's own content rather than into an annotation, so
    /// they print and cannot be switched off — which is the whole point of
    /// filling a form in.
    fn stamp_mark(&mut self, _page_index: usize, _mark: FillMark, _at: Point, _size: f32)
        -> Result<()> {
        Err(PdfError::Unsupported("filling in this document"))
    }

    /// Offer fonts for typing characters this document's own fonts cannot
    /// spell.
    ///
    /// A subset font carries only the glyphs the file already uses, so editing
    /// text inside one is limited to the letters already on the page. These are
    /// the fonts a caller is willing to have written into the document instead
    /// — the reader's own, since a licensed typeface is theirs to supply. See
    /// [`crate::pdf::embed`].
    fn set_typing_fonts(&mut self, _fonts: Vec<Vec<u8>>) {}

    /// Offer one more font for typing, alongside whatever
    /// [`Self::set_typing_fonts`] already holds, without disturbing those.
    ///
    /// For a font picked at the moment of editing — the system font list, say
    /// — rather than the fonts a session started with: appended so it is
    /// available for the rest of this session (including the automatic
    /// fallback, once it is on the list), never written to the reader's own
    /// permanent font settings.
    fn add_typing_font(&mut self, _font: Vec<u8>) {}

    /// Rule a line, the way a form is filled in by hand.
    ///
    /// A pen stroke: for striking something out, or for the rule somebody draws
    /// to sign above. In the same ink as the tick and the box, and written into
    /// the page rather than laid over it — see [`DocumentMut::stamp_box`] for
    /// why that is kept apart from the drawing tools.
    fn stamp_line(&mut self, _page_index: usize, _from: Point, _to: Point) -> Result<()> {
        Err(PdfError::Unsupported("ruling a line on this document"))
    }

    /// Draw a box around something, the way a form is filled in by hand.
    ///
    /// The fill-and-sign rectangle: an outline in the same ink as the tick and
    /// the cross, written into the page rather than laid over it as a mark
    /// somebody can pick up and move. Kept apart from the drawing tools for
    /// that reason — a box drawn here is part of the filled-in form.
    fn stamp_box(&mut self, _page_index: usize, _area: Rect) -> Result<()> {
        Err(PdfError::Unsupported("drawing a box on this document"))
    }

    /// Record that an ink or image annotation is a signature rather than a
    /// drawing or a plain picture.
    ///
    /// Written onto the annotation in the file, so the distinction survives
    /// being closed and reopened — see [`SignatureMark`] and
    /// [`ImageSignatureMark`].
    fn mark_as_signature(&mut self, _page_index: usize, _index: usize, _name: &str) -> Result<()> {
        Err(PdfError::Unsupported("marking a signature in this document"))
    }

    /// Record that an ink or filled-shape annotation is one the **markup layer
    /// wrote**, so Save may draw it into the page.
    ///
    /// Written onto the annotation in the file (`/PagifyMarkup`), because the
    /// next commit has to tell it apart from ink that only *looks* like it:
    /// a drawn signature, an article box and ink from Pagify Android all carry
    /// `/PagifyColor` too, and none of them is in the hidden block — so baking
    /// one in and then removing the drawing would erase it for good.
    ///
    /// Not to be confused with [`Self::mark_as_signature`]: a signature is the
    /// opposite case, exactly the ink a commit must never take away.
    fn mark_as_markup(&mut self, _page_index: usize, _index: usize) -> Result<()> {
        Err(PdfError::Unsupported("marking the markup layer's drawing in this document"))
    }

    /// Keep a just-placed picture signature's original, alpha-bearing pixels
    /// for [`DocumentMut::apply_signatures`] to use later — an optional
    /// enhancement, not a requirement: a document type that does not
    /// override this simply applies with whatever the annotation's own
    /// pixels already are, exactly as before this existed.
    ///
    /// `rgba` is the picture as it was extracted or uploaded — not what was
    /// stored on the annotation, which for a picture with any transparency
    /// is a flattened, opaque approximation (see
    /// [`crate::document::Annotation::Image`]). Same-session only: nothing
    /// here reaches the file, so this is lost across a save and reopen —
    /// applying then falls back to the annotation's own pixels rather than
    /// failing.
    fn remember_image_alpha(&mut self, _page_index: usize, _index: usize, _rgba: Vec<u8>) -> Result<()> {
        Ok(())
    }

    /// Move or resize a placed picture signature to `rect`, before it is
    /// applied — the picture itself is untouched, only where it sits.
    ///
    /// Sets both the annotation's own `/Rect` (what a click hit-tests
    /// against, what any other reader shows) and the image object's
    /// placement matrix inside it (what actually draws the pixels) — the
    /// two are separate things PDFium tracks separately, and a caller that
    /// only meant to move a signature and instead sees it resize, or drawn
    /// in one place while selectable in another, almost always means only
    /// one of the two was updated.
    fn set_image_signature_rect(&mut self, _page_index: usize, _index: usize, _rect: Rect) -> Result<()> {
        Err(PdfError::Unsupported("moving a signature on this document"))
    }

    /// See [`crate::command::Command::MoveComment`].
    fn move_comment(&mut self, _page_index: usize, _index: usize, _by: Point) -> Result<()> {
        Err(PdfError::Unsupported("moving a comment on this document"))
    }

    /// See [`crate::command::Command::AnswerComment`]. Where the answer is.
    fn answer_comment(&mut self, _page_index: usize, _index: usize, _answer: &crate::pdf::review::Answer) -> Result<usize> {
        Err(PdfError::Unsupported("answering a comment on this document"))
    }

    /// See [`crate::command::Command::RedrawComment`]. Where it is now, and what it was.
    fn redraw_comment(&mut self, _page_index: usize, _index: usize, _mark: &Annotation) -> Result<(usize, Annotation)> {
        Err(PdfError::Unsupported("redrawing a comment on this document"))
    }

    /// See [`crate::command::Command::AttachFile`]. Where its icon is.
    fn attach_file(&mut self, _page_index: usize, _at: Point, _name: &str, _data: &[u8]) -> Result<usize> {
        Err(PdfError::Unsupported("attaching a file to this document"))
    }

    /// Whether a mark has answers, or a file, that erasing it alone would lose.
    fn is_answered(&self, _page_index: usize, _index: usize) -> bool {
        false
    }

    /// Who made a mark and when, and any note on it, for [`Self::sign_mark`] to put back.
    fn mark_signature(&self, _page_index: usize, _index: usize) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Say what [`Self::mark_signature`] gave of the mark now at `index`.
    fn sign_mark(&mut self, _page_index: usize, _index: usize, _said: &[(String, String)]) -> Result<()> {
        Ok(())
    }

    /// See [`crate::command::Command::RewordComment`]. What it said before.
    fn reword_comment(&mut self, _page_index: usize, _index: usize, _text: &str) -> Result<String> {
        Err(PdfError::Unsupported("rewording a comment on this document"))
    }

    /// Turn a placed picture signature `degrees` clockwise about its own
    /// centre, before it is applied — the picture and where its (unrotated)
    /// footprint sits are both untouched, only the angle it is drawn at.
    ///
    /// Like [`Self::set_image_signature_rect`], this moves the annotation's
    /// own placement together with the image object's matrix inside it, and
    /// for the same reason: a picture whose annotation and whose drawn
    /// pixels disagree about the angle is wrong in one of two ways
    /// depending which a caller happens to read.
    fn rotate_image_signature(&mut self, _page_index: usize, _index: usize, _degrees: f32) -> Result<()> {
        Err(PdfError::Unsupported("rotating a signature on this document"))
    }

    /// Burn this page's placed signatures — ink and image alike — into the
    /// page itself.
    ///
    /// Afterwards they are page content — the same as anything printed on the
    /// page — rather than annotations a reader can select and delete. **This is
    /// the point of it, and it does not undo**: what is written into a content
    /// stream cannot be lifted back out, any more than a whiteout can.
    ///
    /// Returns how many were applied.
    fn apply_signatures(&mut self, _page_index: usize) -> Result<usize> {
        Err(PdfError::Unsupported("applying signatures to this document"))
    }

    /// Mark how far this document may travel.
    ///
    /// Stamps every page and records the label in the document's information,
    /// so a person and a machine both find it. See
    /// [`crate::document::sensitivity`] — this marks; it does not protect, and
    /// a caller must not let the two be confused.
    ///
    /// Replaces any label already there, rather than stacking a second one.
    fn set_sensitivity(&mut self, _level: sensitivity::Sensitivity) -> Result<()> {
        Err(PdfError::Unsupported("marking this document"))
    }

    /// Take the marking off — every stamp, and the record.
    fn clear_sensitivity(&mut self) -> Result<()> {
        Err(PdfError::Unsupported("marking this document"))
    }

    /// What this document is marked as, if anything.
    fn sensitivity(&mut self) -> Option<sensitivity::Sensitivity> {
        None
    }

    /// Paint over an area without removing what is under it.
    ///
    /// # This is not redaction, and the difference is the whole point
    ///
    /// A whiteout is **paint**. The words underneath are still in the file,
    /// still selectable, still found by search, and still there for anyone who
    /// opens the document in a text editor. It covers a blemish on a scan, a
    /// pencil note in a margin, a stray mark — things somebody wants gone from
    /// the *look* of a page.
    ///
    /// It is the wrong tool for anything anyone must not read, and the right
    /// one for tidying. Every caller is expected to say so; the app does.
    ///
    /// Kept apart from [`DocumentMut::redact`] rather than offered as a flag on
    /// it, because a flag that turns "destroy" into "cover" is precisely the
    /// kind of thing that gets set by accident.
    fn whiteout(&mut self, _page_index: usize, _area: Rect, _colour: Color) -> Result<()> {
        Err(PdfError::Unsupported("painting over this document"))
    }

    /// Take that data out, and say what went.
    ///
    /// Applied at once rather than at save time, so the document in front of
    /// the person is the sanitised one — a survey that still reported the old
    /// findings afterwards would be worse than not offering this at all.
    fn remove_hidden_data(&mut self) -> Result<crate::pdf::hidden::Sanitised> {
        Err(PdfError::Unsupported("this document cannot be sanitised"))
    }

    fn is_dirty(&self) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// What an [`Annotation::Measure`] measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MeasureKind {
    Distance,
    Perimeter,
    Area,
}

/// What an [`Annotation::Comment`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommentKind {
    /// Words in a box.
    Textbox,
    /// Words in a box with a leader to what they are about.
    Callout,
    /// A word in a frame: Approved, Draft.
    Stamp,
    /// A caret where words should go in.
    Insert,
    /// A caret after words struck out, saying what goes in their place.
    Replace,
    /// One box of an article, whose title it says: see [`crate::pdf::article`].
    Article,
    /// Shapes: see [`Annotation::shape`]. Each says its line's width in `look`.
    Rectangle,
    Oval,
    Polygon,
    Cloud,
    Arrow,
    Line,
    PolyLine,
    /// A file kept in the document, behind an icon. Its bytes are not here: see
    /// [`Document::attached_file`].
    File,
}

/// How big a measurement's figure is set, and its arrowheads, in points.
pub(crate) const MEASURE_TEXT: f32 = 10.0;
pub(crate) const MEASURE_ARROW: f32 = 8.0;

/// Where a measurement's figure goes, top-left space like its points.
pub struct FigurePlace {
    /// The middle of the figure's baseline.
    pub middle: Point,
    /// Unit vector the words run along.
    pub along: (f32, f32),
    /// The room it is given, near enough: what hit tests and `/Rect` use.
    pub corners: [Point; 4],
}

/// Above the longest leg and along it, or level in the middle of an area, and
/// never upside down as the page is shown.
pub fn figure_place(kind: MeasureKind, points: &[Point], label: &str, turns: u8) -> FigurePlace {
    // To the reader's right, in the page's own frame.
    let right = [(1.0, 0.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 1.0f32)][usize::from(turns % 4)];
    let up = |(x, y): (f32, f32)| (y, -x);
    let (middle, along) = if kind == MeasureKind::Area {
        let n = points.len().max(1) as f32;
        let (x, y) = points.iter().fold((0.0, 0.0), |(x, y), p| (x + p.x / n, y + p.y / n));
        let u = up(right);
        // Down by a third of the letters' height: middle, not baseline.
        (Point { x: x - u.0 * MEASURE_TEXT / 3.0, y: y - u.1 * MEASURE_TEXT / 3.0 }, right)
    } else {
        let length = |w: &[Point]| (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
        let leg = points.windows(2).max_by(|a, b| length(a).total_cmp(&length(b)));
        match leg {
            Some(w) if length(w) > 0.0 => {
                let l = length(w);
                let mut t = ((w[1].x - w[0].x) / l, (w[1].y - w[0].y) / l);
                let across = t.0 * right.0 + t.1 * right.1;
                let climbs = t.0 * up(right).0 + t.1 * up(right).1;
                // Straight up the page reads from the bottom, as drawings do.
                if across < -1e-3 || (across.abs() <= 1e-3 && climbs < 0.0) {
                    t = (-t.0, -t.1);
                }
                let u = up(t);
                let gap = MEASURE_ARROW / 2.0 + 1.0;
                (Point { x: (w[0].x + w[1].x) / 2.0 + u.0 * gap, y: (w[0].y + w[1].y) / 2.0 + u.1 * gap }, t)
            }
            _ => (points.first().copied().unwrap_or(Point { x: 0.0, y: 0.0 }), right),
        }
    };
    // Helvetica's figures are 0.556 of the size wide; 0.6 leaves a little room.
    let half = label.chars().count() as f32 * MEASURE_TEXT * 0.3;
    let u = up(along);
    let at = |s: f32, h: f32| Point { x: middle.x + along.0 * s + u.0 * h, y: middle.y + along.1 * s + u.1 * h };
    FigurePlace {
        middle,
        along,
        corners: [at(-half, -MEASURE_TEXT * 0.25), at(half, -MEASURE_TEXT * 0.25), at(half, MEASURE_TEXT), at(-half, MEASURE_TEXT)],
    }
}

/// A point in page space, top-left origin with y increasing downwards.
///
/// A struct rather than a tuple so the JSON reads `{"x":1,"y":2}`. A bare pair
/// serialises as `[1,2]`, which is compact and unreadable the moment you are
/// staring at a malformed stroke wondering which number is which.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Annotation {
    /// Whether this mark puts no ink on the page.
    ///
    /// A fully transparent mark is bookkeeping, not something anyone can see —
    /// the drawing tools write one at the page origin to carry the data that
    /// lets a stroke be found and erased again. Treating it as a visible mark
    /// made every drawing on a page fail whenever a lock happened to cover that
    /// corner.
    pub fn draws_nothing(&self) -> bool {
        match self {
            Annotation::Highlight { color, .. }
            | Annotation::Underline { color, .. }
            | Annotation::StrikeOut { color, .. }
            | Annotation::Squiggly { color, .. }
            | Annotation::Ink { color, .. }
            | Annotation::Note { color, .. }
            | Annotation::Measure { color, .. }
            | Annotation::Comment { color, .. }
            | Annotation::Text { color, .. } => color.a == 0,
            // A picture is never invisible bookkeeping — it is always the
            // thing somebody put there.
            Annotation::Image { .. } => false,
            Annotation::Fill { fill_color, stroke_color, .. } => {
                fill_color.a == 0 && stroke_color.a == 0
            }
            // Borderless by design (see the variant's own doc), not absent —
            // a link with nothing to click would not be a link.
            Annotation::Link { .. } => false,
        }
    }

    /// The rectangle this mark covers, in the same top-left space as the rest of
    /// the API.
    ///
    /// Every variant has geometry; only `Note` states it outright, so the others
    /// are measured from the rects or points they are made of. `None` for a mark
    /// with no geometry at all, which cannot be said to overlap anything.
    ///
    /// **What this is for.** Locking an area has to take the marks over that
    /// area with it. Reported from use as "annotations don't get locked": ink
    /// drawn across a passage stayed exactly where it was, drawn on top of the
    /// black mark, because annotations are not page content — they live in the
    /// page's `/Annots` array and cutting the content stream never touched them.
    pub fn bounds(&self) -> Option<Rect> {
        fn around(points: impl Iterator<Item = (f32, f32)>) -> Option<Rect> {
            let mut found = None::<Rect>;
            for (x, y) in points {
                found = Some(match found {
                    None => Rect { left: x, top: y, right: x, bottom: y },
                    Some(r) => Rect {
                        left: r.left.min(x),
                        top: r.top.min(y),
                        right: r.right.max(x),
                        bottom: r.bottom.max(y),
                    },
                });
            }
            found
        }
        fn over(rects: &[Rect]) -> Option<Rect> {
            around(rects.iter().flat_map(|r| [(r.left, r.top), (r.right, r.bottom)]))
        }

        match self {
            Annotation::Highlight { rects, .. }
            | Annotation::Underline { rects, .. }
            | Annotation::StrikeOut { rects, .. }
            | Annotation::Squiggly { rects, .. } => over(rects),
            Annotation::Ink { strokes, width, .. } => {
                // A stroke is a path, and the pen has width — half of it either
                // side of the line, or thick ink over a boundary would read as
                // not touching it.
                around(strokes.iter().flatten().map(|p| (p.x, p.y))).map(|r| Rect {
                    left: r.left - width / 2.0,
                    top: r.top - width / 2.0,
                    right: r.right + width / 2.0,
                    bottom: r.bottom + width / 2.0,
                })
            }
            Annotation::Note { rect, .. } => Some(*rect),
            Annotation::Comment { rect, points, .. } => around(
                points.iter().map(|p| (p.x, p.y)).chain([(rect.left, rect.top), (rect.right, rect.bottom)]),
            )
            // Room for the border's own width and the leader's arrowhead.
            .map(|r| Rect { left: r.left - 4.0, top: r.top - 4.0, right: r.right + 4.0, bottom: r.bottom + 4.0 }),
            Annotation::Measure { what, points, label, width, turns, .. } => {
                around(points.iter().chain(&figure_place(*what, points, label, *turns).corners).map(|p| (p.x, p.y)))
                    .map(|r| {
                        // The arrowheads are wider than the line they end.
                        let pad = width / 2.0 + MEASURE_ARROW;
                        Rect { left: r.left - pad, top: r.top - pad, right: r.right + pad, bottom: r.bottom + pad }
                    })
            }
            // Every part and both ends of every line, so a mark's runs and rules are
            // all held to "nothing new goes over a lock".
            Annotation::Text { glyphs, more, rules, .. } => around(
                glyphs
                    .iter()
                    .chain(more.iter().flat_map(|part| &part.glyphs))
                    .map(|g| (g.x, g.y))
                    .chain(rules.iter().flat_map(|rule| [(rule.from.x, rule.from.y), (rule.to.x, rule.to.y)])),
            ),
            Annotation::Image { rect, .. } => Some(*rect),
            Annotation::Fill { outline, width, .. } => {
                around(outline.iter().map(|p| (p.x, p.y))).map(|r| Rect {
                    left: r.left - width / 2.0,
                    top: r.top - width / 2.0,
                    right: r.right + width / 2.0,
                    bottom: r.bottom + width / 2.0,
                })
            }
            Annotation::Link { rect, .. } => Some(*rect),
        }
    }
}

/// A mark on a page.
///
/// **Coordinates are top-left origin with y increasing downwards**, matching the
/// text runs and the Kotlin model — *not* PDF's bottom-left convention. The
/// PDFium implementation flips once at the boundary, in both directions, so that
/// nothing above the engine has to think about it. That is the same bargain
/// `text_segments` already makes, and breaking it for annotations would put every
/// restored mark on the wrong half of its page.
///
/// The set is deliberately small: these cover every tool the reader offers — a
/// signature is ink with several strokes, or a picture somebody placed. Anything
/// a document contains that does not map onto one of them — a form widget, a
/// link — is left alone rather than modelled badly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Annotation {
    /// Text picked out with the highlighter: one rect per line covered, which is
    /// why this is a list rather than a rect. A selection spanning three lines is
    /// one annotation, so erasing it takes one action rather than three.
    Highlight { rects: Vec<Rect>, color: Color },
    /// A line under the text.
    ///
    /// The same PDF construct as a highlight — *text markup*, a list of
    /// quadrilaterals over the words covered — differing only in subtype and in
    /// what a reader draws for it. Kept as separate variants rather than one
    /// with a `kind` field because that is how every caller thinks of them: an
    /// underline and a highlight are two tools on a toolbar, not one tool with a
    /// setting.
    Underline { rects: Vec<Rect>, color: Color },
    /// A line through the text.
    StrikeOut { rects: Vec<Rect>, color: Color },
    /// A wavy line under the text — conventionally "something is wrong here",
    /// where an underline means "look at this".
    Squiggly { rects: Vec<Rect>, color: Color },
    /// A freehand stroke, or several — a signature is ink committed all at once.
    Ink {
        strokes: Vec<Vec<Point>>,
        color: Color,
        width: f32,
    },
    /// A note anchored to a point on the page.
    Note {
        rect: Rect,
        contents: String,
        color: Color,
    },
    /// Words written onto the page, straight or along a curve.
    ///
    /// The one variant here that is **not** an annotation. The others are marks
    /// laid over a page; this becomes page content — real text objects — so a
    /// reader can select it, search it and copy it out. That is the whole reason
    /// for writing text rather than drawing letters.
    ///
    /// Every object written carries a marked-content tag naming this app and the
    /// mark's own id, and the first of them carries [`restore`] as well. That is
    /// what lets words be found again after any number of saves and taken back
    /// out — without it, text stopped being a mark the moment it was saved and
    /// the eraser could no longer touch it, which is exactly how a clouded
    /// caption came apart: the ring erased and the words stayed.
    ///
    /// The glyphs arrive already placed. The app walks the baseline with the
    /// font's own metrics and so does its preview; only one side can be the
    /// authority on where a letter sits, and it has to be the side the person was
    /// looking at when they put it there.
    Text {
        text: String,
        /// A standard-14 name, as `FPDFText_LoadStandardFont` expects.
        font: String,
        /// A font registered by the app, when the words need one.
        ///
        /// The standard-14 have no Arabic, no Devanagari, no CJK — nothing but
        /// Latin-1 — and they are not embedded, so there is nothing to add. A
        /// script they cannot draw needs a real font file in the file itself.
        #[serde(default)]
        font_asset: Option<String>,
        size: f32,
        color: Color,
        glyphs: Vec<Glyph>,
        /// The app's own id for this mark, tagged onto every object written.
        #[serde(default)]
        id: i32,
        /// Whatever the app needs in order to rebuild this mark when it reads the
        /// file again. Opaque here: the engine stores it and hands it back.
        #[serde(default)]
        restore: String,
        /// The ring drawn around the words, if any, as one closed polyline.
        ///
        /// Page content like the letters, and tagged with the same id, so the two
        /// are one thing in the file as well as on screen. Written as a separate
        /// ink annotation it was a separate mark the moment the file was reopened,
        /// and the eraser took the ring off a clouded caption and left the words.
        #[serde(default)]
        frame: Vec<Point>,
        /// How thick that ring is drawn, in points.
        #[serde(default)]
        frame_width: f32,
        /// How wide the first part's glyphs are drawn, as a share of their own width.
        #[serde(default = "unit_scale")]
        scale_x: f32,
        /// The rest of the mark when it is set in more than one look — a styled
        /// box's runs after its first. **One mark, not one per run**: an added text
        /// mark is undone by its id, and `remove_text` refuses an id already gone,
        /// so runs sharing an id would fail a batch undo after its first member.
        #[serde(default)]
        more: Vec<TextPart>,
        /// Lines under or through the words.
        #[serde(default)]
        rules: Vec<TextRule>,
    },
    /// A picture placed on the page — an uploaded signature image, not a
    /// drawn one. **Ink, exactly like [`Annotation::Ink`]**: it shows a
    /// picture, it does not prove who put it there, and it is placed and
    /// applied through the same signature machinery so that a person cannot
    /// tell, from the outside, that this one arrived as a file instead of a
    /// gesture. It is written as a `/Stamp` annotation carrying one image
    /// page object, so a reader that is not Pagify still shows it — nothing
    /// about a picture needs this engine's own encoding to be understood.
    Image {
        /// Where it sits, top-left origin, same space as everything else here.
        rect: Rect,
        /// RGBA, row-major, top row first — what the `image` crate decodes
        /// any source format to. Carried as pixels rather than as the
        /// original file's bytes so the engine never has to know PNG from
        /// JPEG from anything else; decoding happens once, above it.
        ///
        /// **The alpha byte is not honoured while merely placed — every
        /// annotation shows as opaque.** Tested, not assumed:
        /// `FPDFImageObj_SetBitmap` — the PDFium call that gives a placed
        /// picture the rest of the annotation machinery (selectable,
        /// removable, listed, read by any PDF viewer) — drops alpha even
        /// before anything is saved; PDFium's own `FPDFImageObj_GetBitmap`
        /// reads every alpha byte back as 255 regardless of what went in, in
        /// the same process, before a single byte reaches disk. A caller
        /// placing an image with real transparency should still flatten it
        /// onto a background for *this* field — a transparent PNG signature
        /// pastes as its shape on a colour, not as a cut-out, while it is
        /// only an annotation.
        ///
        /// **Applying is different, and can carry real alpha.** It never
        /// goes through PDFium's object API — see `image_xobject` and
        /// `alpha_smask_xobject` in `pdfium_doc` — so a picture whose
        /// original, alpha-bearing pixels were kept aside with
        /// [`DocumentMut::remember_image_alpha`] gets a real `/SMask` when
        /// it is burnt into the page, same-session only (nothing here
        /// persists across a save and reopen — see that method's doc).
        rgba: Vec<u8>,
        width: u32,
        height: u32,
    },
    /// A closed shape — a rectangle or circle — drawn filled rather than
    /// hollow. Its outline is written again, separately, as an
    /// [`Annotation::Ink`]; this variant carries only the solid interior an
    /// ink stroke has no way to hold, since a fill is a face and a stroke is
    /// just its edge.
    Fill {
        /// The boundary, in drawing order, closed. One ring — a fill with a
        /// hole in it is not modelled.
        outline: Vec<Point>,
        fill_color: Color,
        stroke_color: Color,
        width: f32,
    },
    /// A comment with words of its own: a text box, a callout, a stamp, or the
    /// caret of an insertion or a replacement.
    ///
    /// Placed as a stamp and saved as the standard annotation it is, like
    /// [`Annotation::Measure`] — see [`crate::pdf::comment`].
    Comment {
        what: CommentKind,
        /// The box the words sit in; for a caret, the caret's own.
        rect: Rect,
        /// A callout's leader, from what it points at to its box. A caret's own
        /// shape: one foot, the tip, the other foot.
        #[serde(default)]
        points: Vec<Point>,
        /// What it says, which a list of comments shows. A caret only says it.
        text: String,
        /// The border, leader or caret.
        color: Color,
        /// The words as drawn, placed like those of [`Annotation::Text`].
        #[serde(default)]
        words: Vec<TextPart>,
        #[serde(default)]
        rules: Vec<TextRule>,
        /// How whoever wrote it set the words, for opening them again: theirs to
        /// read, and only carried here. The letters above are already placed.
        #[serde(default)]
        look: String,
    },
    /// A distance, perimeter or area read off the page, with its figure.
    ///
    /// PDFium can make none of the three annotations PDF has for these, so one
    /// just placed is a stamp that looks right; every save writes it as the
    /// standard `/Line`, `/PolyLine` or `/Polygon` dimension other programs list
    /// and edit — see [`crate::pdf::measure::standardise`].
    Measure {
        what: MeasureKind,
        points: Vec<Point>,
        /// The figure as shown, `12.400 m`.
        label: String,
        color: Color,
        width: f32,
        /// The scale it was read at; `0` when the file does not say.
        units_per_point: f64,
        unit: String,
        /// Quarter turns clockwise the page is shown at, so that the figure
        /// reads upright.
        #[serde(default)]
        turns: u8,
    },
    /// A clickable web link over one rectangular area of the page.
    ///
    /// **One rect, not several — unlike [`Annotation::Highlight`].**
    /// `/QuadPoints` is a text-markup construct; a `/Link` annotation's own
    /// geometry is the one `/Rect` it has, so a link over text spanning more
    /// than one line is several of these, one per line, each carrying the
    /// same `uri`. The caller (whoever turns a text selection into a link)
    /// is what already has the per-line rects — see `Characters::line_rects`
    /// — so it is the natural place to issue one `AddAnnotation` per line.
    ///
    /// Borderless on purpose: `fill_annotation` sets a zero-width border, so
    /// the link works without drawing a box around the words it covers.
    Link {
        rect: Rect,
        uri: String,
    },
}

/// One placed glyph: what it is, where it goes, and which way it leans.
///
/// In the app's space — page points from the top left, y downwards, angles
/// clockwise. The flip to PDF's bottom-left convention happens once, at the
/// PDFium boundary, exactly as it does for every other mark.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Glyph {
    /// The character as a string: one glyph, but not always one `char`.
    ///
    /// Still what a standard-14 font is written from. For an embedded font it is
    /// carried anyway, because it is what the glyph *means* — the ToUnicode is
    /// built from it, and without that the words draw and cannot be copied.
    pub ch: String,
    /// The glyph's id in an embedded font, from the shaper.
    ///
    /// Zero where there is none, which is both "no embedded font" and glyph 0,
    /// the notdef box — a glyph nothing should ever deliberately draw.
    #[serde(default)]
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub radians: f32,
}

/// One more part of an [`Annotation::Text`] set in a look of its own: a styled
/// box's second run onwards. Written after the mark's first part and tagged with
/// the same id, so the mark stays one thing to undo and to erase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextPart {
    /// A standard-14 name, as for the mark's own `font`.
    pub font: String,
    /// A font registered by the app, as for the mark's own `font_asset`.
    #[serde(default)]
    pub font_asset: Option<String>,
    pub size: f32,
    pub color: Color,
    pub glyphs: Vec<Glyph>,
    /// How wide the glyphs are drawn, as a share of their own width.
    #[serde(default = "unit_scale")]
    pub scale_x: f32,
}

/// A line under or through an [`Annotation::Text`]'s words — page content, as the
/// words are, tagged with the mark's id. In the app's space, like every mark.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRule {
    pub from: Point,
    pub to: Point,
    /// How thick, in points.
    pub width: f32,
    pub color: Color,
}

/// What a mark written before widths could be set has: its glyphs at their own width.
fn unit_scale() -> f32 {
    1.0
}

/// An annotation together with **PDFium's own index** for it on the page.
///
/// The index is not the annotation's position in the returned list, and the
/// difference is load-bearing: a page can hold annotations this engine does not
/// model, and those are skipped on read. Numbering our own results would address
/// the wrong annotation as soon as a page contained one — and a delete would take
/// out somebody's form field instead of their highlight.
/// A run of text on a page, as the file stores it.
///
/// **Not a line and not a word.** A PDF holds text in runs decided by whoever
/// produced the file: one may be a whole paragraph, or a single letter that
/// needed different spacing. Editing works on runs because that is the unit the
/// file has — anything finer means rewriting the content stream, and anything
/// coarser is a guess about which runs belong together.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    /// Position in the page's object list. Stable until objects are added or
    /// removed, which is why an edit reads the list again rather than
    /// remembering one.
    pub object: usize,
    pub text: String,
    /// Page points, top-left origin.
    pub rect: Rect,
    /// Where the text is drawn *from*: the left end of its baseline, in page
    /// points with a top-left origin.
    ///
    /// **Not the top-left of `rect`**, which sits above it by the font's
    /// ascent. This is the point [`TextStyle::at`] means, and passing the box's
    /// top instead moved every restyled run up by most of its own height — a
    /// line of a paragraph drawn over the line above it, reported from use
    /// with a screenshot. Carried here so a caller cannot have to guess.
    pub origin: Point,
    pub size: f32,
    /// The way the words read, as [`RunStyle::axis`] says it: `(1.0, 0.0)` is level.
    pub axis: (f32, f32),
    /// How tall the words are set, whichever way they read. `size` where they are
    /// level; for words on their side `size` is 0, which is what tells them apart.
    pub height: f32,
    /// The colour it is drawn in.
    pub color: Color,
}

/// What a text object's *font* looks like, measured rather than taken from
/// its name — see [`Document::run_styles`].
///
/// **Why the name is not enough.** Page 1 of the datasheet this was built
/// against came out of Illustrator with five static instances of Montserrat
/// (ExtraBold headings, Light body, Regular, SemiBold, Medium) stored under one
/// `/BaseFont`, `Montserrat-Thin`, every one declaring `FontWeight 100` and
/// `StemV 20`. Name, weight, descriptor and flags all read "Thin" for each of
/// them, so a bold heading was indistinguishable from the light paragraph
/// beneath it. Two things do tell them apart, and this carries both: *which*
/// font program a run is drawn with, and how thick that program's own letters
/// are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunStyle {
    /// Which font program draws this run: 0, 1, 2 … in the order the page
    /// first uses its fonts.
    ///
    /// Equal ids mean the very same `/Font` resource — one program, so one
    /// look. **Meaningful only among the runs of one page returned by one
    /// call**: the next page numbers from 0 again, and PDFium's own font
    /// handle, which this stands in for, is an address that changes from one
    /// process run to the next.
    pub font: u32,
    /// The font's stroke thickness in thousandths of an em: the width of the
    /// lower half of its capital `I`, which is what separates the weights of a
    /// face (Montserrat: Thin 20, Light 51, Regular 74, Medium 100, SemiBold
    /// 124, ExtraBold 198).
    ///
    /// `l` and then `i` stand in, in that order, for a subset font whose
    /// embedded copy has no outline for the letter before; only the lower half
    /// is measured so that `i`'s dot, wider than its stem, does not count.
    ///
    /// **`None` is "no evidence", and it is never a stem.** It is the answer
    /// for a font that is **not embedded** (PDFium draws, and measures, a
    /// stand-in from this computer: a non-embedded `Montserrat-Light` reads 20,
    /// a Thin, here), for one with **no program of its own** (Type 3), for one
    /// that has **none of the three letters** — a subset drops the letters nobody
    /// typed and PDFium then draws the font's `.notdef`, which is a glyph in
    /// its own right (0.507 wide in Montserrat, 0.19 in ArialNarrow) and not a
    /// stem — and for a stem **above 300**, which a serif foot or a stray glyph
    /// makes and a weight never does. A composite font is measured through its
    /// own `/ToUnicode` and `CIDToGIDMap`, so one that has a map for the letter
    /// gives its stem and one that has not gives `None`. A caller that gets
    /// `None` for either of two fonts is to decide by their names, and not to
    /// call them different.
    ///
    /// Three things to know before comparing it across fonts:
    ///
    /// - The letter used shifts it a little. `l` measures 2–4% thinner than
    ///   `I` in the same Montserrat, and `i` agrees with `l`.
    /// - It is the width of the letter's lower half, so a serif face reads its
    ///   foot serif too (Times Regular's `I` comes out 284; Courier's, near 380,
    ///   is above 300 and skipped). Compare weights within a family, not across
    ///   families.
    /// - Two copies of one font can differ in which letter they have, and so
    ///   in the number: a copy with an `I` reads the `I`, one without reads its
    ///   `l`.
    pub stem_milli_em: Option<u16>,
    /// The unit vector the text runs along, in the same top-left, y-down page
    /// space as [`TextRun::rect`] and [`TextRun::origin`] — `(1.0, 0.0)` is
    /// upright and left to right, `(0.0, -1.0)` reads up the page.
    ///
    /// Taken from the object's own text matrix, which PDFium folds the
    /// graphics state's CTM into, so a rotation made either way shows up here.
    /// A page's own `/Rotate` is **not** applied, exactly as it is not for the
    /// rect and origin. It is the *matrix's* direction: vertical writing mode
    /// is not read.
    pub axis: (f32, f32),
}

/// How much a page holds, counted without reading any of it — see
/// [`Document::page_scale`].
///
/// What a caller needs to know **before** it asks for the page's text, because
/// what that costs grows with these numbers (and the text of a page is read
/// once for every object on it unless the page is large — see
/// [`Document::text_runs_unfiltered`]): refusing a page of forty thousand words
/// takes this one count and about 50 ms (a datasheet page: 5 to 8 ms, nearly all
/// of it PDFium opening the page); finding out by reading it took four and a half
/// minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PageScale {
    /// The text objects the page itself lists — the ones
    /// [`Document::text_runs_unfiltered`] returns one run for, and what a
    /// text read costs by. **Text inside a form XObject is not counted**: it is
    /// numbered inside the form and is not a page object.
    pub text_objects: usize,
    /// Every object the page itself lists: text, paths, pictures, forms,
    /// shadings. A form counts as one, whatever it holds.
    pub page_objects: usize,
}

/// What [`Document::page_reads`] read, each part with its own answer, so
/// that one refused part costs none of the others.
#[derive(Debug)]
pub struct PageReads {
    pub scale: Result<PageScale>,
    pub annotations: Result<Vec<IndexedAnnotation>>,
    pub links: Result<Vec<InternalLink>>,
    pub characters: Result<PageCharacters>,
}

/// [`Document::page_reads`] as four reads of their own, one load each.
pub(crate) fn reads_apart<D: Document + ?Sized>(doc: &D, page_index: usize) -> PageReads {
    PageReads {
        scale: doc.page_scale(page_index),
        annotations: doc.annotations(page_index),
        links: doc.internal_links(page_index),
        characters: doc.page(page_index).and_then(|page| page.characters()),
    }
}

/// Something sealed on a page, as the page needs to show it.
///
/// Deliberately carries no ciphertext: this is what draws a badge over the gap
/// an object left, and drawing a badge should not require holding the sealed
/// bytes in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct LockedItem {
    /// What an unlock asks for.
    pub id: String,
    /// Where the thing sat, in page points with a top-left origin.
    pub rect: Rect,
    /// Whether this is a *region* of the page rather than one object.
    ///
    /// The two want different marks. A locked area was redacted, so the page
    /// already carries the black rectangle that says so and anything drawn over
    /// it would be a second answer to the same question. A locked image left a
    /// genuine hole, which needs the chequerboard every editor uses for
    /// "nothing here" — and that chequerboard must not be painted over an area,
    /// where it would hide the black mark rather than explain it.
    pub is_area: bool,
    /// **The picture this stands over is still on the page.**
    ///
    /// A lock is two things: a sealed copy and a badge, written first, and the
    /// picture taken off the page, done second. A failure in between — and
    /// there was one, on any page carrying two pictures of the same size —
    /// left the badge with nothing behind it to explain. Reported from use as
    /// a grey layer over a picture that could not be selected or sent back:
    /// the chequerboard the badge draws, over a picture that was never
    /// removed. See [`DocumentMut::repair_locks`].
    pub stale: bool,
}

/// A picture taken out of a page — see [`Document::pictures_on`].
#[derive(Debug, Clone, PartialEq)]
pub enum Picture {
    /// The file's own JPEG, byte for byte.
    Jpeg(Vec<u8>),
    /// Straight RGBA.
    Pixels { rgba: Vec<u8>, width: u32, height: u32 },
}

/// An image on a page, as the file stores it.
///
/// Enough to show it as selectable, to decide how it could be sealed, and to
/// put it back afterwards — see [`crate::crypto::vault::SealedItem`].
#[derive(Debug, Clone, PartialEq)]
pub struct PageImage {
    /// Position in the page's object list, the same address
    /// [`TextRun::object`] uses.
    pub object: usize,
    /// Page points, top-left origin — where it is on screen.
    pub rect: Rect,
    /// The PDF matrix that placed it: `a b c d e f`.
    pub matrix: [f32; 6],
    /// Pixel dimensions of the image itself, which are not its size on the
    /// page: a 2000px photo may be drawn two inches wide.
    pub pixel_width: u32,
    pub pixel_height: u32,
    /// How many bytes the PDF holds for it, already compressed.
    pub raw_bytes: usize,
    /// The stream filters, outermost first — `DCTDecode` for a JPEG,
    /// `FlateDecode` for a PNG-ish one. Empty when the pixels are stored raw.
    pub filters: Vec<String>,
}

/// One path a page draws: see [`Document::page_shapes`].
#[derive(Debug, Clone, PartialEq)]
pub struct PageShape {
    /// Its corners, one list for each unbroken line; a closed one ends where it began.
    /// Of a curve, only the ends.
    pub contours: Vec<Vec<Point>>,
    pub curved: bool,
    /// What it is filled and outlined with. Neither, and it does not show.
    pub fill: Option<Color>,
    pub stroke: Option<Color>,
}

/// What kind of thing is drawn on a page.
///
/// Deliberately coarse. The question a reader is asking of a layer list is
/// "which of these is the photograph and which is the caption", not which PDF
/// operator drew it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DrawnKind {
    Words,
    Picture,
    /// A path: a rule, a box, a background panel.
    Shape,
    /// A gradient painted by itself (`sh`), cut to shape by the clip round it: how
    /// a design program writes a shaded wire or a highlight.
    Shading,
    /// A form XObject, or anything else with its own contents.
    Group,
}

impl DrawnKind {
    /// What to call it in a list somebody is reading.
    pub fn describe(&self) -> &'static str {
        match self {
            DrawnKind::Words => "words",
            DrawnKind::Picture => "picture",
            DrawnKind::Shape => "shape",
            DrawnKind::Shading => "gradient",
            DrawnKind::Group => "group",
        }
    }
}

/// Drawn objects lifted off a page: see [`Document::lift_objects`].
#[derive(Debug, Clone, PartialEq)]
pub struct Lifted {
    /// A one-page PDF that draws exactly the lifted objects, where they were.
    pub pdf: Vec<u8>,
    /// The union of their bounds, in page points with a top-left origin.
    pub rect: Rect,
    /// How many page objects the clip draws (a picture brings its frame).
    pub objects: usize,
}

/// One thing drawn on a page, in the order the page draws it.
///
/// **The order is the whole point.** A PDF has no z-index: what is drawn later
/// is on top, so the position in this list *is* the stacking. Index 0 is at the
/// bottom and the last entry is what covers everything else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawnObject {
    /// Position in the page's object list — the address [`TextRun::object`] and
    /// [`PageImage::object`] use, and what [`DocumentMut::move_object`] and
    /// [`DocumentMut::restack`] take.
    pub object: usize,
    pub kind: DrawnKind,
    /// Page points, top-left origin.
    pub rect: Rect,
    /// Something to show in a list: the first few words, or the picture's size.
    pub label: String,
    /// How deep inside a group this sits. `0` is drawn by the page itself.
    ///
    /// **A page can put nearly everything inside one group.** A brochure laid
    /// out in a design program routinely draws a whole panel through a single
    /// form, and a list that stopped at the page's own objects said "group,
    /// 145 × 63 pt" and nothing else — reported from use as a page that looked
    /// like it had layers which could not be read.
    pub depth: usize,
    /// How see-through it is drawn, 0 to 1, as the page has it.
    pub opacity: f32,
    /// Whether the drawing order can be changed for this one.
    ///
    /// **False inside a group.** What a group draws is a stream of its own,
    /// shared by every place the page draws it — restacking something in there
    /// would move it everywhere the group appears, which is not what anybody
    /// clicking one of them means. They are listed so the page can be read, and
    /// the group itself is what moves.
    pub movable: bool,
}

/// Where to put something in the page's drawing order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stacking {
    /// Drawn last, so it covers everything.
    Front,
    /// Drawn first, so everything covers it.
    Back,
    /// One step later in the order — over the thing that was just above it.
    Up,
    /// One step earlier — under the thing that was just below it.
    Down,
}

/// What an edit should change about a run, beyond its words.
///
/// Every field optional and every `None` meaning *leave it alone*. An edit that
/// silently reset what it was not asked to change is how white text came back
/// black: `FPDFText_SetText` writes the object afresh, and everything not
/// carried over is written as a default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStyle {
    pub size: Option<f32>,
    pub color: Option<Color>,
    /// Where the run sits: the left end of its baseline, in page points with a
    /// top-left origin. Moves it; does not resize it.
    ///
    /// The same point [`TextRun::origin`] reports, and it must be taken from
    /// there rather than from the top of a run's box — see that field.
    pub at: Option<(f32, f32)>,
    /// A specific font to write the run in, by the name
    /// [`crate::pdf::embed::face_name`] gives it — `None` keeps the automatic
    /// three-tier choice (`Self::set_run_in_stream`'s own doc): the run's own
    /// font, then another already on the page, then whichever offered font can
    /// spell it. Set, this skips straight to that named font, refusing rather
    /// than silently substituting a different one if it cannot spell the text.
    ///
    /// Not `Copy` any more because of this field — see the call sites this
    /// touched if that trait bound is ever wanted back.
    pub face: Option<String>,
}

/// The font a span of a retyped line is written in, when it is not the piece's
/// own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpanFont {
    /// A registered face by the name [`crate::pdf::embed::face_name`] gives it,
    /// embedded into the document when it is not on the page already.
    Face(String),
    /// The font that page object (a text object of the same page) is drawn in.
    LikeObject(usize),
}

/// The look of a stretch of a retyped line's characters where it differs from
/// the piece's own — see [`TextLineEdit::Retype`]'s `spans`.
///
/// Every `None` means the piece's own value. `size` is the size the characters
/// are drawn at, in page points, a superscript's reduction already applied;
/// `char_spacing` is in points after every character; `width_pct` the
/// horizontal scaling; `rise` in points up from the baseline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanStyle {
    /// Which characters of the edit's `text`, counted in characters.
    pub chars: std::ops::Range<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<SpanFont>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_spacing: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_pct: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rise: Option<f32>,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub strike: bool,
}

/// What a piece of the page's text is drawn with beyond its font, size and colour,
/// read back from the page in the units a [`SpanStyle`] is written in — see
/// [`Document::run_text_looks`].
///
/// `char_spacing` and `rise` are points on the page (the matrices that magnify the
/// text counted in), `width_pct` the horizontal scaling as a percentage;
/// `underline` and `strike` are whether a line this app drew lies under or
/// through the piece.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunTextLook {
    pub char_spacing: f32,
    /// Points after each glyph that the producer wrote as a `TJ` number rather than as `Tc`
    /// (`content::tracking`, §15): a letter-spaced line carries one after every glyph, beside a
    /// `Tc` it cancels. **Never written by Apply**, which carries those numbers with the words; read
    /// so that whatever draws the words (the Edit Text box) puts them where the page does.
    pub tracking: f32,
    pub width_pct: f32,
    /// How wide the text and page matrices draw the letters for their height: 0.4 for a heading
    /// set at 40% by its `Tm`, 1 for ordinary text. **Beside `Tz`, not in it, and never written by
    /// Apply**, which leaves the matrices as they are; read so the Edit Text box draws the same.
    pub squeeze: f32,
    pub rise: f32,
    pub underline: bool,
    pub strike: bool,
}

impl Default for RunTextLook {
    /// A piece with no look of its own: no spacing, full width, on the baseline.
    fn default() -> Self {
        RunTextLook { char_spacing: 0.0, width_pct: 100.0, rise: 0.0, underline: false, strike: false, tracking: 0.0, squeeze: 1.0 }
    }
}

/// What editing a line of text does to the objects that draw it — see
/// [`DocumentMut::replace_text_lines`].
///
/// A line is often drawn as several pieces: separate show-text operators, one
/// text object each. Typing a line's new words into its first piece and
/// painting the others in the page's colour leaves the old words in the file and
/// lets positioned pieces paint over the new ones; so an edited line
/// **replaces** its pieces: the first takes the new words, the others come off
/// the page.
///
/// Objects are PDFium page-object indices, as everywhere in this crate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum TextLineEdit {
    /// Put `text` on `first` with `style` (what [`DocumentMut::set_text_runs_styled`]
    /// means by an edit's words, face and size) and take every object in
    /// `remove` — the same line's other pieces — off the page.
    Retype {
        first: usize,
        text: String,
        #[serde(default)]
        style: TextStyle,
        #[serde(default)]
        remove: Vec<usize>,
        /// The width in points the retyped line is to span: PDFium's own box
        /// for the retyped piece — its right edge minus its left — comes out
        /// this wide, to a hundredth of a point, with its origin and its left
        /// edge where they were. **What a caller passes for a justified line is
        /// the width of the line it replaces**: the union of its pieces' boxes
        /// (`TextRun::rect`), right minus left. `None` writes the words as they
        /// come, which is a few points short of a margin the producer had
        /// spaced them to. See [`DocumentMut::replace_text_lines`] for how the
        /// width is made and what is refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        justify_to: Option<f32>,
        /// Stretches of `text` drawn in a look of their own — see [`SpanStyle`].
        /// None is the line as it always was, in the piece's own look.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        spans: Vec<SpanStyle>,
    },
    /// Take these objects off the page: a line deleted outright.
    Remove { objects: Vec<usize> },
}

/// A link that goes to another page of the same document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InternalLink {
    /// Where it can be clicked, in the page's own top-left space — the same
    /// space as every annotation's rect.
    pub rect: Rect,
    /// The page it goes to, zero-based. Where on that page is not carried: a
    /// follower arrives at the top of it.
    pub page: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedAnnotation {
    pub index: usize,
    #[serde(flatten)]
    pub annotation: Annotation,
}

/// What [`DocumentMut::add_bookmark`] needs remembered, so
/// [`DocumentMut::remove_bookmark`] can take back exactly this one addition
/// and no other.
///
/// Not serialisable, deliberately — like every [`crate::command::UndoRecord`]
/// this ends up inside: it names *these particular objects*, in *this
/// particular file*, and replaying it against a different document (or the
/// same one saved and reopened, where a rewrite may have renumbered
/// everything) would patch whatever now happens to hold these numbers.
#[derive(Debug, Clone, Copy)]
pub struct BookmarkAdded {
    /// The outline root's own object number — whether this call created it
    /// or it already existed.
    pub outlines_object: u32,
    /// Whether this call is what created the outline root. Undo drops
    /// `/Outlines` from the catalogue again only when this is true — an
    /// outline root that already existed is not this command's to remove.
    pub outlines_is_new: bool,
    /// The new item's own object number.
    pub item_object: u32,
    /// The item that was the outline's own `/Last` before this one, if
    /// there was one — undo restores it as `/Last` again and drops the
    /// `/Next` this addition pointed it to.
    pub previous_last: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Signature {
    pub rect: Rect,
    /// Rasterised visual appearance (PNG bytes).
    pub image: Vec<u8>,
    pub digital_signature: Option<DigitalSignature>,
}

#[derive(Debug, Clone)]
pub struct DigitalSignature {
    pub certificate: Vec<u8>,
    pub reason: String,
    pub location: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_size_scales_and_rounds() {
        let a4 = PageSize {
            width_pt: 595.0,
            height_pt: 842.0,
        };
        assert_eq!(a4.pixel_size(1.0), (595, 842));
        assert_eq!(a4.pixel_size(2.0), (1190, 1684));
    }

    #[test]
    fn pixel_size_never_collapses_to_zero() {
        let sliver = PageSize {
            width_pt: 0.4,
            height_pt: 800.0,
        };
        let (w, h) = sliver.pixel_size(0.01);
        assert_eq!(w, 1, "a zero-width bitmap would fail allocation downstream");
        assert_eq!(h, 8);
    }

    #[test]
    fn only_odd_quarter_turns_swap_axes() {
        assert!(!Rotation::None.swaps_axes());
        assert!(Rotation::Clockwise90.swaps_axes());
        assert!(!Rotation::Clockwise180.swaps_axes());
        assert!(Rotation::Clockwise270.swaps_axes());
    }

    fn segment(top: f32, bottom: f32) -> TextSegment {
        TextSegment {
            left: 10.0,
            top,
            right: 200.0,
            bottom,
            text: "run".into(),
            font_size: 12.0,
            font_name: "Helvetica".into(),
            direction: layout::Direction::Ltr,
        }
    }

    #[test]
    fn a_point_inside_a_run_is_detected() {
        let s = segment(100.0, 120.0);
        assert!(s.contains(50.0, 110.0));
        assert!(!s.contains(50.0, 130.0), "below the run");
        assert!(!s.contains(5.0, 110.0), "left of the run");
    }

    // The band tests that used to live here have been removed along with
    // `intersects_band`. They passed throughout the period in which highlighting
    // was visibly broken, because they asserted that a vertical band takes every
    // line it crosses — which it does, and which is the wrong question. On a
    // two-column page the band crosses both columns. Selection is now a range
    // over reading order, and is tested against runs extracted from a real
    // two-column page in `TextSelectionTest`.

    #[test]
    fn quarter_turns_wrap_in_both_directions() {
        assert_eq!(Rotation::from_quarter_turns(0), Rotation::None);
        assert_eq!(Rotation::from_quarter_turns(5), Rotation::Clockwise90);
        assert_eq!(Rotation::from_quarter_turns(-1), Rotation::Clockwise270);
    }

    // -- outlined_words_are_trustworthy -------------------------------------

    /// Only `glyph_paths` varies across these tests; everything else about
    /// `Page` is either unused by the default method under test or irrelevant
    /// to it, which is why the other three required methods are trivial stubs.
    struct FakePage {
        glyph_paths: usize,
    }

    impl Page for FakePage {
        fn size(&self) -> PageSize {
            PageSize { width_pt: 1.0, height_pt: 1.0 }
        }
        fn render_into(&self, _request: &RenderRequest, _target: &mut RenderTarget<'_>) -> Result<()> {
            unimplemented!("not used by outlined_words_are_trustworthy")
        }
        fn text(&self) -> Result<String> {
            unimplemented!("not used by outlined_words_are_trustworthy")
        }
        fn classify(&self) -> Result<PageClassification> {
            Ok(PageClassification {
                kind: PageTextKind::Outlined,
                chars: 0,
                unmappable: 0,
                image_coverage: 0.0,
                paths: self.glyph_paths,
                glyph_paths: self.glyph_paths,
                rotated_chars: 0,
            })
        }
    }

    fn word(text: &str) -> RecognisedWord {
        RecognisedWord {
            text: text.into(),
            rect: Rect { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 },
            confidence: 1.0,
            char_confidence: Vec::new(),
        }
    }

    /// The page's own face, measured: 0.84–0.87 characters recognised per
    /// glyph-shaped path found. Comfortably above the threshold.
    #[test]
    fn a_same_face_match_is_trusted() {
        let page = FakePage { glyph_paths: 468 };
        // "matched_chars=407" from the real measurement this threshold is
        // calibrated against.
        let words: Vec<RecognisedWord> = vec![word(&"x".repeat(407))];
        assert!(page.outlined_words_are_trustworthy(&words).unwrap());
    }

    /// A plausible but wrong face, measured at a 0.27 ratio. Comfortably
    /// below the threshold, with the same page and glyph count as the
    /// trusted case above — only the match quality differs.
    #[test]
    fn a_wrong_face_match_is_not_trusted() {
        let page = FakePage { glyph_paths: 468 };
        let words: Vec<RecognisedWord> = vec![word(&"x".repeat(127))];
        assert!(!page.outlined_words_are_trustworthy(&words).unwrap());
    }

    #[test]
    fn no_words_at_all_is_not_trusted() {
        let page = FakePage { glyph_paths: 468 };
        assert!(!page.outlined_words_are_trustworthy(&[]).unwrap());
    }

    /// A page with no glyph-shaped paths at all cannot divide by zero its way
    /// into looking trustworthy.
    #[test]
    fn zero_glyph_paths_does_not_panic_or_falsely_pass() {
        let page = FakePage { glyph_paths: 0 };
        let words = vec![word("anything")];
        assert!(!page.outlined_words_are_trustworthy(&words).unwrap());
    }

    /// The threshold itself, exercised at its own boundary — half of
    /// `glyph_paths` recognised is the cutover point by construction.
    #[test]
    fn the_threshold_is_inclusive_at_exactly_half() {
        let page = FakePage { glyph_paths: 100 };
        assert!(page.outlined_words_are_trustworthy(&[word(&"x".repeat(50))]).unwrap());
        assert!(!page.outlined_words_are_trustworthy(&[word(&"x".repeat(49))]).unwrap());
    }
}
