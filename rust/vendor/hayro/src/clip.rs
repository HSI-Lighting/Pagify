use crate::{Renderer, convert_fill_rule};
use hayro_interpret::{ClipPath, FillRule};
use kurbo::{Affine, BezPath, Rect};

impl Renderer<'_> {
    pub(super) fn push_clip_path_inner(&mut self, clip_path: &BezPath, fill: FillRule) {
        let old_transform = *self.ctx.transform();

        self.ctx.set_fill_rule(convert_fill_rule(fill));
        self.ctx.set_transform(Affine::IDENTITY);
        self.ctx.push_clip_path(clip_path);

        self.ctx.set_transform(old_transform);
    }

    pub(super) fn push_clip_path(&mut self, clip_path: &ClipPath) {
        self.push_clip_path_inner(&clip_path.path, clip_path.fill);
    }

    pub(super) fn push_clip_rect(&mut self, rect: &Rect) {
        self.ctx.set_fill_rule(convert_fill_rule(FillRule::NonZero));
        self.ctx.set_transform(Affine::IDENTITY);
        self.ctx.push_clip_rect(&whole_pixels(rect));
    }

    pub(super) fn pop_clip(&mut self) {
        self.ctx.pop_clip();
    }
}

/// Pagify: `rect` grown to the whole pixels it touches, the way PDFium clips to
/// a rectangle. With its edges anti-aliased, two pictures clipped to boxes that
/// share an edge each cover a part of the pixels on it, and the page shows
/// through as a thin line. An edge within 1/256 of a pixel boundary is on it;
/// a box with no area stays as it is and shows nothing.
fn whole_pixels(rect: &Rect) -> Rect {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return *rect;
    }
    const ON: f64 = 1.0 / 256.0;
    let (x0, y0) = ((rect.x0 + ON).floor(), (rect.y0 + ON).floor());
    Rect::new(x0, y0, (rect.x1 - ON).ceil().max(x0 + 1.0), (rect.y1 - ON).ceil().max(y0 + 1.0))
}
