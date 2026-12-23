//! Page geometry and raster rendering: counts and sizes, page and region
//! rendering (with rotation), and prefetching the next scale.
//!
//! Part of the `session` module — split out of the single file the design
//! review flagged (Phase 4, file splits). Methods keep living on `Session`.
use super::*;

impl Session {
    pub fn page_count(&self) -> Result<usize> {
        registry::with_session(self.handle, |s| Ok(s.document.page_count()))
    }

    /// The page's size in points — the height this page's [`PageSpace`] must be
    /// built from.
    ///
    /// [`PageSpace`]: crate::page_space::PageSpace
    pub fn page_size(&self, index: usize) -> Result<pdf_core::PageSize> {
        registry::with_session(self.handle, |s| s.document.page_size(index))
    }

    /// The pixel dimensions a render at `scale` will produce, without rendering.
    pub fn page_pixel_size(&self, index: usize, scale: f32) -> Result<(u32, u32)> {
        self.page_pixel_size_rotated(index, scale, Rotation::None)
    }

    /// As [`Self::page_pixel_size`], for a rotated view. A quarter turn swaps
    /// the axes, so a caller sizing a texture must ask through here rather than
    /// using the raw page size.
    pub fn page_pixel_size_rotated(
        &self,
        index: usize,
        scale: f32,
        rotation: Rotation,
    ) -> Result<(u32, u32)> {
        let request = RenderRequest { scale, rotation, ..Default::default() };
        registry::with_session(self.handle, |s| engine::page_pixel_size(s, index, &request))
    }

    /// The document as it stands, as bytes — unsaved edits included, no
    /// password — for [`crate::preview`], which draws thumbnails from a copy
    /// of its own.
    pub fn current_bytes(&self) -> Result<Vec<u8>> {
        registry::with_session(self.handle, |s| s.document.current_bytes())
    }

    /// Rasterise a page at `scale`, where 1.0 is 72 dpi.
    pub fn render_page(&self, index: usize, scale: f32) -> Result<PageRaster> {
        self.render_page_rotated(index, scale, Rotation::None)
    }

    /// Rasterise a page at `scale`, turned a quarter at a time.
    ///
    /// This is a *view* rotation: it changes what is drawn, not what is stored.
    /// Rotating the page in the document is an edit, goes through the command
    /// stack, and belongs to the Organize tab in phase 10.
    pub fn render_page_rotated(
        &self,
        index: usize,
        scale: f32,
        rotation: Rotation,
    ) -> Result<PageRaster> {
        self.render_page_rotated_until(index, scale, rotation, None)?
            .ok_or_else(|| pdf_core::PdfError::Pdfium("a render with nothing to stop it stopped".into()))
    }

    /// [`Self::render_page_rotated`], asking `stop` as the page is drawn and
    /// giving up when it says so: `Ok(None)`. For the render worker, whose
    /// render of a CAD page holds the engine for seconds and can be overtaken
    /// by one somebody now wants more (see `pdf_core::document::Page::render_into_until`).
    pub fn render_page_rotated_until(
        &self,
        index: usize,
        scale: f32,
        rotation: Rotation,
        stop: Option<&mut dyn FnMut() -> bool>,
    ) -> Result<Option<PageRaster>> {
        let request = RenderRequest { scale, rotation, ..Default::default() };

        registry::with_session(self.handle, |s| {
            let (width, height) = engine::page_pixel_size(s, index, &request)?;

            let mut pixels = vec![0u8; width as usize * height as usize * 4];
            let outcome = {
                let mut target = RenderTarget::new(
                    width,
                    height,
                    width as usize * 4,
                    PixelOrder::Rgba,
                    &mut pixels,
                )?;
                engine::render_page_into_until(s, index, &request, &mut target, stop)?
            };

            Ok(outcome.map(|outcome| PageRaster {
                width,
                height,
                pixels,
                from_cache: outcome == RenderOutcome::CacheHit,
            }))
        })
    }

    /// Rasterise one crop of a page, at `scale` — the engine capability
    /// behind printing and export, reused here so a detail on a page too
    /// large to raster whole at the zoom asked for (an A1 drawing, say) can
    /// still be shown sharp: the crop, not the whole sheet, is what the
    /// render ceiling has to cover. `crop` is in page points, top-left
    /// origin, y increasing downwards — the same space [`Self::page_crop`]
    /// and every `Annotation` already use.
    ///
    /// **Not cached** — same as the engine's own `render_region`, and for
    /// the same reason: this is for the one crop currently on screen, which
    /// the caller (`PagifyApp::detail_texture_for`) caches itself, keyed by
    /// the crop and the quantised zoom, exactly as the whole-page path does.
    pub fn render_page_region(&self, index: usize, crop: pdf_core::document::Rect, scale: f32) -> Result<PageRaster> {
        let request = pdf_core::document::RegionRequest { crop, scale, ..Default::default() };
        registry::with_session(self.handle, |s| {
            let bitmap = engine::render_region(s.document.as_ref(), index, &request)?;
            Ok(PageRaster {
                width: bitmap.width,
                height: bitmap.height,
                pixels: bitmap.data,
                from_cache: false,
            })
        })
    }

    /// The page as [`Self::render_page_rotated`] draws it, with the page objects at
    /// `hide` left out — the page under a paragraph that is being retyped, so the old
    /// words do not show through the new ones.
    ///
    /// **A read: the document and its history do not change**, and **never cached**:
    /// which objects are left out is the caller's to key a picture on (the object
    /// numbers are the ones `text_runs` reports, whatever the page's own turn).
    /// Refused if any of them is not on the page.
    pub fn render_page_hiding(
        &self,
        index: usize,
        scale: f32,
        rotation: Rotation,
        hide: &[usize],
    ) -> Result<PageRaster> {
        let request = RenderRequest { scale, rotation, ..Default::default() };
        registry::with_session(self.handle, |s| {
            let bitmap = s.document.render_page_hiding(index, &request, hide)?;
            Ok(PageRaster { width: bitmap.width, height: bitmap.height, pixels: bitmap.data, from_cache: false })
        })
    }

    /// Draw a page on a Windows printer's `HDC` (`dc`), at `[x, y, w, h]` device pixels.
    /// See `pdf_core::document::Document::draw_page_on_printer`.
    pub fn draw_page_on_printer(&self, index: usize, dc: isize, at: [i32; 4], rotation: Rotation) -> Result<bool> {
        registry::with_session(self.handle, |s| s.document.draw_page_on_printer(index, dc, at, rotation))
    }

    /// Rasterise a page into the cache with no on-screen destination, so a
    /// later scroll onto it resolves to a copy. Phase 2 wires this to the
    /// viewport's neighbours; it is here now because the engine already has it.
    ///
    /// Returns whether it actually rasterised — `false` means the cache already
    /// held this page at this zoom. Propagated rather than swallowed because it
    /// is how a prefetch strategy can tell useful work from wasted work.
    pub fn prefetch_page(&self, index: usize, scale: f32) -> Result<bool> {
        let request = RenderRequest { scale, ..Default::default() };
        registry::with_session(self.handle, |s| engine::prefetch_page(s, index, &request))
    }
    /// A page's current rotation, in quarter-turns clockwise.
    ///
    /// Needed because `SetPageRotation` is absolute and rotating is relative: a
    /// document can arrive with pages already at different angles — a landscape
    /// drawing among portrait sheets — and setting them all to one value
    /// straightens some and turns others sideways.
    pub fn page_rotation(&self, index: usize) -> Result<u8> {
        registry::with_session(self.handle, |s| {
            s.document.as_document_mut().map_or(Ok(0), |d| d.page_rotation(index))
        })
    }
}
