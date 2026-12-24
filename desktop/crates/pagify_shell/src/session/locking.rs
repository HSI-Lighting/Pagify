//! Locking: the redaction preview that decides what a lock covers, the two
//! lock commands, and lock repair.
//!
//! Part of the `session` module — split out of the single file the design
//! review flagged (Phase 4, file splits). Methods keep living on `Session`.
use super::*;

impl Session {
    /// What a redaction of this rectangle would destroy, and what it could not.
    ///
    /// Runs the survey and stops. A caller shows what is in the way and, where
    /// that is an image beside the words rather than the words themselves, asks
    /// the one person who can say whether it matters.
    ///
    /// `outlined_fonts`, given, are candidate faces' own bytes — `.ttf`/`.otf`
    /// believed to include the one type-converted-to-curves on this page
    /// used. Every candidate's glyphs are merged into one
    /// [`pdf_core::document::glyphs::Catalogue`] over a broad common alphabet
    /// here, rather than asking every caller to build one: almost every
    /// caller wants exactly that alphabet, none of them should have to know
    /// this type exists to redact an ordinary page, and — measured, not
    /// assumed — merging a body face with its bold measurably helped
    /// recognition on a real fixture rather than confusing it, since the
    /// shape distance decides which candidate a letter matches regardless of
    /// which one is closer. An empty slice — the overwhelming common case,
    /// since most redactions run against ordinary text — costs nothing extra
    /// and changes nothing from before this parameter existed.
    pub fn preview_redaction(
        &self,
        page_index: usize,
        area: pdf_core::document::Rect,
        outlined_fonts: &[&[u8]],
    ) -> Result<pdf_core::document::RedactionReport> {
        let catalogue = merged_catalogue(outlined_fonts);
        let area = self.frame(page_index).rect_back(area);
        registry::with_session(self.handle, |s| {
            s.document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("redacting this document"))?
                .preview_redaction(
                    &pdf_core::document::Redaction::new(page_index, area),
                    catalogue.as_ref(),
                )
        })
    }

    /// Hide an area, keeping a sealed copy a passcode can bring back.
    ///
    /// The passcode is borrowed and never stored — not here, not in the command
    /// history. `outlined_fonts` is the same candidate list
    /// [`Session::preview_redaction`] takes, for the same reason.
    /// Hide an area, keeping a sealed copy so a passcode can bring it back.
    ///
    /// `require_complete` is the difference between the two ways a reader can
    /// ask for this, and it is not a detail:
    ///
    /// - **A dragged rectangle** means *this area*, so anything inside it that
    ///   cannot be removed — an image the words sit on — has to refuse. Leaving
    ///   it would be a document somebody believes is clear and is not.
    /// - **A text selection** means *these words*. An image underneath them was
    ///   never part of what was picked, and refusing on account of it declines a
    ///   thing the reader did not ask for. They can right-click the image and
    ///   lock that too, which is a separate decision.
    pub fn lock_area(
        &self,
        page_index: usize,
        area: pdf_core::document::Rect,
        passcode: &[u8],
        outlined_fonts: &[&[u8]],
        require_complete: bool,
    ) -> Result<pdf_core::document::RedactionReport> {
        self.lock_shapes(page_index, &[area], passcode, outlined_fonts, require_complete)
    }

    /// Lock an exact set of shapes, which is what a text selection is.
    ///
    /// **A selection over two lines is not a rectangle.** The smallest
    /// rectangle holding it also holds the head of the first line and the tail
    /// of the last, and locking that takes words nobody picked — measured, a
    /// 39-character selection took 68. So the shapes travel whole, one per
    /// line, and the engine keeps their union only for the badge that undoes
    /// the lock. A dragged rectangle is one shape and takes the same path.
    pub fn lock_shapes(
        &self,
        page_index: usize,
        shapes: &[pdf_core::document::Rect],
        passcode: &[u8],
        outlined_fonts: &[&[u8]],
        require_complete: bool,
    ) -> Result<pdf_core::document::RedactionReport> {
        let catalogue = merged_catalogue(outlined_fonts);
        let f = self.frame(page_index);
        let shapes: Vec<pdf_core::document::Rect> = shapes.iter().map(|r| f.rect_back(*r)).collect();
        let request = pdf_core::document::Redaction::over(page_index, shapes)
            .ok_or(pdf_core::PdfError::InvalidArgument("nothing to lock".into()))?;
        let request = pdf_core::document::Redaction { require_complete, ..request };
        registry::with_session(self.handle, |s| {
            let report = s
                .document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("locking this document"))?
                .lock_area(&request, passcode, catalogue.as_ref())?;
            // Edits the page's own bytes directly rather than through
            // `execute`, which is what normally invalidates this cache after
            // a change — see `engine::invalidate`. `lock_pages`, `lock_image`
            // and `unlock_item` all edit the page the same way outside
            // `execute`, so each clears the cache itself rather than leaving
            // a stale raster for whatever next asks this session to render
            // this page at a scale it already rendered once before.
            s.cache.clear();
            Ok(report)
        })
    }

    /// Finish any lock that recorded its badge but never took its picture off
    /// the page. Returns how many were completed and how many dropped.
    ///
    /// Nothing is touched on a document with no such lock — see
    /// [`pdf_core::document::DocumentMut::repair_locks`].
    pub fn repair_locks(&self) -> Result<(usize, usize)> {
        registry::with_session(self.handle, |s| {
            s.document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("repairing this document"))?
                .repair_locks()
        })
    }
    pub fn lock_pages(&self, pages: &[usize], passcode: &[u8]) -> Result<usize> {
        registry::with_session(self.handle, |s| {
            let newly = s
                .document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("locking this document"))?
                .lock_pages(pages, passcode)?;
            // See `lock_shapes`'s own note on why this bypasses `execute`'s
            // usual cache invalidation and has to clear it directly.
            s.cache.clear();
            Ok(newly)
        })
    }

    /// Every image on a page, for offering one as something to lock.
    pub fn images_on(&self, page_index: usize) -> Result<Vec<pdf_core::document::PageImage>> {
        let mut images = registry::with_session(self.handle, |s| s.document.images_on(page_index))?;
        let f = self.frame(page_index);
        images.iter_mut().for_each(|i| f.page_image(i));
        Ok(images)
    }

    /// Take one image off its page and seal it. Returns the id naming the seal.
    pub fn lock_image(&self, page_index: usize, object: usize, passcode: &[u8]) -> Result<String> {
        registry::with_session(self.handle, |s| {
            let id = s
                .document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("locking this document"))?
                .lock_image(page_index, object, passcode)?;
            // See `lock_shapes`'s own note.
            s.cache.clear();
            Ok(id)
        })
    }

    /// Put one sealed object back, leaving every other seal alone.
    pub fn unlock_item(&self, id: &str, passcode: &[u8]) -> Result<()> {
        registry::with_session(self.handle, |s| {
            s.document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("unlocking this document"))?
                .unlock_item(id, passcode)?;
            // See `lock_shapes`'s own note.
            s.cache.clear();
            Ok(())
        })
    }

    /// What is sealed on one page, for drawing its badges.
    ///
    /// Reached through `as_document_mut` for the same reason `locked_pages` is:
    /// the vault lives beside the writes, even though asking what is in it does
    /// not change anything.
    pub fn locked_items_on(&self, page_index: usize) -> Vec<pdf_core::document::LockedItem> {
        let mut items: Vec<pdf_core::document::LockedItem> = registry::with_session(self.handle, |s| {
            Ok(s.document
                .as_document_mut()
                .and_then(|d| d.locked_items_on(page_index).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default();
        let f = self.frame(page_index);
        items.iter_mut().for_each(|i| f.locked(i));
        items
    }

    /// [`Self::locked_items_on`] that gives up at once if the engine is busy (a page
    /// is being drawn): `None`, and ask again. For the badges, which are drawn on
    /// every frame and can wait one out.
    pub fn try_locked_items_on(&self, page_index: usize) -> Option<Vec<pdf_core::document::LockedItem>> {
        let mut items: Vec<pdf_core::document::LockedItem> = registry::try_with_session(self.handle, |s| {
            Ok(s.document
                .as_document_mut()
                .and_then(|d| d.locked_items_on(page_index).ok())
                .unwrap_or_default())
        })
        .map(|read| read.unwrap_or_default())?;
        // Nearly every page: and asking for its frame loads the page whole, 1.2 s of a CAD
        // one on the UI thread, again after every edit.
        if items.is_empty() {
            return Some(items);
        }
        // Never waits: a frame that is not known and cannot be read now means
        // the badges are not drawn this frame, as when the engine is busy.
        let f = self.try_frame(page_index)?;
        items.iter_mut().for_each(|i| f.locked(i));
        Some(items)
    }

    /// Every locked page's original, decrypted and verified. Writes nothing —
    /// the caller puts them back through the command stack so undo works.
    pub fn open_lock(&self, passcode: &[u8]) -> Result<Vec<(usize, Vec<u8>)>> {
        registry::with_session(self.handle, |s| {
            s.document
                .as_document_mut()
                .ok_or(pdf_core::PdfError::Unsupported("unlocking this document"))?
                .open_lock(passcode)
        })
    }

    /// Which pages have a sealed original in this document.
    pub fn locked_pages(&self) -> Vec<usize> {
        registry::with_session(self.handle, |s| {
            Ok(s.document
                .as_document_mut()
                .and_then(|d| d.locked_pages().ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }
}
