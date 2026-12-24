//! Page-level operations: the crop box a page carries, duplicating pages
//! and importing pages from another file.
//!
//! Part of the `session` module — split out of the single file the design
//! review flagged (Phase 4, file splits). Methods keep living on `Session`.
use super::*;

impl Session {
    /// A page's crop box, in page points with a top-left origin.
    pub fn page_crop(&self, index: usize) -> Result<pdf_core::document::Rect> {
        let crop = registry::with_session(self.handle, |s| {
            s.document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("reading this document's boundaries"))
                .and_then(|d| d.page_crop(index))
        })?;
        Ok(self.frame(index).rect(crop))
    }

    /// The document as it is now, as a file with no password.
    pub fn plain_bytes(&self) -> Result<Vec<u8>> {
        registry::with_session(self.handle, |s| s.document.plain_bytes())
    }

    /// Whether the document has a form in it.
    pub fn has_form(&self) -> bool {
        registry::with_session(self.handle, |s| Ok(s.document.has_form())).unwrap_or(false)
    }

    /// Fields read from [`Self::plain_bytes`], put where the pages show them.
    pub fn place_fields(&self, fields: &mut [pdf_core::pdf::form::Field]) {
        for w in fields.iter_mut().flat_map(|f| &mut f.widgets) {
            let [left, top, right, bottom] = w.rect;
            let r = self.frame(w.page).rect(pdf_core::document::Rect { left, top, right, bottom });
            w.rect = [r.left, r.top, r.right, r.bottom];
        }
    }

    /// The name and the bytes of an attached file.
    pub fn attached_file(&self, page: usize, index: usize) -> Result<(String, Vec<u8>)> {
        registry::with_session(self.handle, |s| s.document.attached_file(page, index))
    }

    /// Comments read from [`Self::plain_bytes`], put where the pages show them.
    pub fn place_comments(&self, comments: &mut [pdf_core::pdf::review::Comment]) {
        for c in comments {
            let [left, top, right, bottom] = c.rect;
            let r = self.frame(c.page).rect(pdf_core::document::Rect { left, top, right, bottom });
            c.rect = [r.left, r.top, r.right, r.bottom];
        }
    }

    /// One page as a file of its own, with no password.
    pub fn page_alone(&self, page: usize) -> Result<Vec<u8>> {
        registry::with_session(self.handle, |s| {
            let doc = s.document.as_document_mut().ok_or(pdf_core::PdfError::Unsupported("reading those pages"))?;
            doc.extract_pages(&[page])?.plain_bytes()
        })
    }

    /// What the file calls each page, where that is not its number.
    pub fn page_labels(&self, count: usize) -> Vec<Option<String>> {
        registry::with_session(self.handle, |s| Ok((0..count).map(|page| s.document.page_label(page)).collect())).unwrap_or_default()
    }

    /// Copy pages within this document, inserting the copies at `at`.
    ///
    /// The same machinery as importing from another file, aimed at itself: the
    /// pages are extracted into a document of their own, saved to bytes, and
    /// brought back in through `ImportPages`. There is no cheaper route — a page
    /// is not a value that can be cloned, it is a node in a tree with resources
    /// hanging off it, and PDFium's own copy path is the extract.
    ///
    /// It goes through `execute`, so a duplicate can be undone like any other
    /// edit.
    pub fn duplicate_pages(&self, pages: &[usize], at: usize) -> Result<usize> {
        if pages.is_empty() {
            return Err(pdf_core::PdfError::InvalidArgument("no pages to duplicate".into()));
        }
        let command = registry::with_session(self.handle, |s| {
            let mut slice = s
                .document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("duplicating in this document"))?
                .extract_pages(pages)?;
            let mut bytes = Vec::new();
            slice
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("reading those pages"))
                .and_then(|d| d.save_full_copy(&mut bytes).map(|_| ()))?;
            Ok(pdf_core::command::Command::ImportPages { at, pdf: bytes })
        })?;

        self.execute(command).map(|state| state.page_count)
    }

    /// Bring pages in from another file.
    pub fn import_from(&self, source: &Path, pages: &[usize], at: usize) -> Result<usize> {
        self.execute(Session::open(source)?.pages_to_import(pages, at)?).map(|state| state.page_count)
    }

    /// Bring pages in from several documents, one after the other, as one step to undo.
    pub fn import_all(&self, sources: &[(std::sync::Arc<Session>, Vec<usize>)], mut at: usize) -> Result<usize> {
        let mut commands = Vec::new();
        for (source, pages) in sources {
            commands.push(source.pages_to_import(pages, at)?);
            at += pages.len();
        }
        self.execute(pdf_core::command::Command::Batch { commands }).map(|state| state.page_count)
    }

    /// Put `with` of another document where `pages` are, which need not be as many.
    /// They go in where the first of `pages` was; one undo puts it all back.
    pub fn replace_from(&self, pages: &[usize], source: &Session, with: &[usize]) -> Result<usize> {
        let mut pages = pages.to_vec();
        pages.sort_unstable();
        pages.dedup();
        let (Some(&at), false) = (pages.first(), with.is_empty()) else {
            return Err(pdf_core::PdfError::InvalidArgument("no pages to replace".into()));
        };
        // In first, so the document is never without a page. Out from the back.
        let mut commands = vec![source.pages_to_import(with, at)?];
        commands.extend(
            pages.iter().rev().map(|p| pdf_core::command::Command::DeletePage { index: p + with.len() }),
        );
        self.execute(pdf_core::command::Command::Batch { commands }).map(|state| state.page_count)
    }

    /// See [`pdf_core::document::Document::pictures_on`].
    pub fn pictures_on(&self, page: usize, smallest: u32) -> Result<Vec<pdf_core::document::Picture>> {
        registry::with_session(self.handle, |s| s.document.pictures_on(page, smallest))
    }

    /// What puts `pages` of this document into another one at `at`.
    fn pages_to_import(&self, pages: &[usize], at: usize) -> Result<pdf_core::command::Command> {
        registry::with_session(self.handle, |src| {
            let mut slice = src
                .document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("reading from that document"))?
                .extract_pages(pages)?;
            let mut bytes = Vec::new();
            slice
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("reading those pages"))
                .and_then(|d| d.save_full_copy(&mut bytes).map(|_| ()))?;
            Ok(pdf_core::command::Command::ImportPages { at, pdf: bytes })
        })
    }
}
