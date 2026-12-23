//! Marks written as annotations — highlight, note, link — and the reading
//! queries beside them: classification, characters, page sizes, bookmarks.
//!
//! Part of the `session` module — split out of the single file the design
//! review flagged (Phase 4, file splits). Methods keep living on `Session`.
use super::*;

impl Session {
    /// Highlight a run of text, as one mark covering however many lines.
    pub fn highlight(
        &self,
        page: usize,
        rects: Vec<pdf_core::document::Rect>,
        colour: pdf_core::document::Color,
    ) -> Result<pdf_core::engine::EditState> {
        self.execute(pdf_core::command::Command::AddAnnotation {
            page_index: page,
            annotation: pdf_core::document::Annotation::Highlight { rects, color: colour },
        })
    }

    /// Anchor a note to a point on the page.
    pub fn note(
        &self,
        page: usize,
        rect: pdf_core::document::Rect,
        contents: String,
        colour: pdf_core::document::Color,
    ) -> Result<pdf_core::engine::EditState> {
        self.execute(pdf_core::command::Command::AddAnnotation {
            page_index: page,
            annotation: pdf_core::document::Annotation::Note { rect, contents, color: colour },
        })
    }

    /// Make one rectangle of the page a clickable link to `uri`.
    ///
    /// One call per line — see [`pdf_core::document::Annotation::Link`]'s own
    /// doc for why a link over wrapped text is several of these rather than
    /// one annotation with several rects.
    pub fn add_link(
        &self,
        page: usize,
        rect: pdf_core::document::Rect,
        uri: String,
    ) -> Result<pdf_core::engine::EditState> {
        self.execute(pdf_core::command::Command::AddAnnotation {
            page_index: page,
            annotation: pdf_core::document::Annotation::Link { rect, uri },
        })
    }

    /// Every page's drawing scales, areas in the displayed frame. Where two
    /// overlap, the later one wins.
    pub fn page_scales(&self) -> Result<Vec<Vec<pdf_core::document::DrawingScale>>> {
        let mut pages = registry::with_session(self.handle, |s| s.document.page_scales())?;
        for (page, scales) in pages.iter_mut().enumerate().filter(|(_, s)| !s.is_empty()) {
            let frame = self.frame(page);
            scales.iter_mut().for_each(|s| s.area = frame.rect(s.area));
        }
        Ok(pages)
    }

    /// The pages with measurements on them — see
    /// [`pdf_core::document::Document::measured_pages`].
    pub fn measured_pages(&self) -> Result<Vec<usize>> {
        registry::with_session(self.handle, |s| s.document.measured_pages())
    }

    /// What kind of text, if any, a page has.
    pub fn classify(&self, page: usize) -> Result<pdf_core::document::PageClassification> {
        registry::with_session(self.handle, |s| s.document.page(page)?.classify())
    }

    /// The characters on a page, unpacked for selection.
    pub fn characters(&self, page: usize) -> Result<crate::reader::Characters> {
        let mut raw = registry::with_session(self.handle, |s| s.document.page(page)?.characters())?;
        self.frame(page).characters(&mut raw);
        Ok(crate::reader::Characters::new(raw))
    }

    /// Every page's size, for laying out the continuous strip.
    pub fn page_sizes(&self) -> Result<Vec<pdf_core::PageSize>> {
        registry::with_session(self.handle, |s| {
            (0..s.document.page_count()).map(|i| s.document.page_size(i)).collect()
        })
    }

    /// Every bookmark: how deep it is, its title and the page it goes to.
    pub fn outline(&self) -> Result<Vec<(usize, String, usize)>> {
        registry::with_session(self.handle, |s| s.document.outline())
    }

    /// The top level only, as [`pdf_core::document::Document::bookmarks`] has it.
    pub fn bookmarks(&self) -> Result<Vec<(String, usize)>> {
        registry::with_session(self.handle, |s| s.document.bookmarks())
    }
}
