//! **Editing words that are not level on the page**: on their side, upside down, at
//! an angle, or on a page that was turned.
//!
//! Everything about the Edit Text box — finding the paragraph, laying its rows on the
//! page's own lines, folding, aligning, writing — is written for level text. So such
//! words are edited in a view of the document in which they *are* level
//! ([`Session::level_for`]), and only two things know they are not: the picture of the
//! box, which is laid out level and then turned as paint ([`Turned::shape`]), and the
//! pointer, which is turned the other way while it is over the box ([`LevelPointer`]).

use crate::caches::DocCaches;
use crate::overlay::PageView;
use crate::PagifyApp;
use egui::{Pos2, Rect, Shape, Vec2};
use pagify_shell::page_space::AppPoint;
use pagify_shell::session::Session;
use pdf_core::document::Point;
use std::sync::Arc;

/// The way some words read on the page as it is shown: right and down, of length one.
pub(crate) type Axis = (f32, f32);

pub(crate) fn is_level((x, y): Axis) -> bool {
    x > 0.0 && y.abs() < 1e-3
}

/// The view of a document in which one direction of one page is level, and what has
/// been read through it: a page's words, blocks and letters are all told in that view.
pub(crate) struct LevelView {
    page: usize,
    axis: Axis,
    /// The render epoch and undo generation it is good for.
    stamp: (u64, u64),
    session: Arc<Session>,
    caches: DocCaches,
}

impl PagifyApp {
    /// Run `work` with the open document seen so that words reading along `axis` on
    /// `page` are level. `None`, and a document already seen so, runs it as it is.
    pub(crate) fn on_level<R>(&mut self, page: usize, axis: Option<Axis>, work: impl FnOnce(&mut Self) -> R) -> R {
        let Some(axis) = axis.filter(|axis| !is_level(*axis)) else { return work(self) };
        // Counted here, where it may be known already: how heavy a page is does not
        // depend on which way it is looked at.
        let _ = self.page_weight(page);
        let Some(doc) = self.tab_mut().doc.as_mut().filter(|doc| !doc.session.is_level_view()) else { return work(self) };
        let (id, stamp) = (doc.id, (doc.render_epoch, doc.session.undo_generation()));
        let mut view = doc.level.take().filter(|v| v.page == page && v.axis == axis && v.stamp == stamp).unwrap_or_else(|| {
            Box::new(LevelView {
                page,
                axis,
                stamp,
                session: Arc::new(doc.session.level_for(page, axis)),
                caches: DocCaches::default(),
            })
        });
        view.caches.weight.set(doc.caches.weight.get());
        std::mem::swap(&mut doc.session, &mut view.session);
        std::mem::swap(&mut doc.caches, &mut view.caches);
        let done = work(self);
        if let Some(doc) = self.tab_mut().doc.as_mut().filter(|doc| doc.id == id) {
            std::mem::swap(&mut doc.session, &mut view.session);
            std::mem::swap(&mut doc.caches, &mut view.caches);
            if doc.render_epoch == stamp.0 {
                doc.level = Some(view);
            } else {
                // What `work` threw away was the view's: the page's own goes too.
                doc.caches.invalidate();
            }
        }
        done
    }

    /// The way the words being edited on `page` read, when that is not level.
    pub(crate) fn editing_axis(&self, page: usize) -> Option<Axis> {
        self.tab().edit.editing_run.as_ref().filter(|e| e.page == page)?.axis
    }

    /// Draw the open box over words that are not level: laid out level, far off the
    /// window where no panel is, and its paint then turned into its place.
    pub(crate) fn draw_leaning_editor(
        &mut self,
        ui: &mut egui::Ui,
        page: usize,
        view: PageView,
        axis: Axis,
        textless: Option<&egui::TextureHandle>,
    ) {
        let Some((left, top, middle)) = self.tab().edit.editing_run.as_ref().map(|e| {
            let r = e.rect;
            (r.left.min(r.right), r.top.min(r.bottom), (r.top + r.bottom) / 2.0)
        }) else {
            return;
        };
        let size = self.tab().doc.as_ref().and_then(|d| d.strip.size_of(page)).unwrap_or((612.0, 792.0));
        let ctx = ui.ctx().clone();
        self.on_level(page, Some(axis), |app| {
            let Some(session) = app.tab().doc.as_ref().map(|d| d.session.clone()) else { return };
            let level = PageView { origin: AWAY - egui::vec2(left, top) * view.scale, scale: view.scale };
            let shown = |x: f32, y: f32| session.shown_point(page, Point { x, y });
            let corner = shown(left, top);
            let turned = Turned { from: AWAY, to: view.to_screen(AppPoint::new(corner.x as f64, corner.y as f64)), axis };
            // A line grows as far as the page goes the way it reads.
            let start = shown(left, middle);
            let room = |at: f32, step: f32, end: f32| {
                if step > 1e-3 { (end - at) / step } else if step < -1e-3 { -at / step } else { f32::INFINITY }
            };
            let page_width = left + room(start.x, axis.0, size.0).min(room(start.y, axis.1, size.1)).max(0.0);

            let layer = ui.layer_id();
            let clip = ui.clip_rect();
            let first = ctx.graphics_mut(|g| g.entry(layer).next_idx());
            let field = egui::Id::new(("run-editor", page));
            let caret_was = app.caret(&ctx, page);
            let mut away = ui.new_child(egui::UiBuilder::new().id_salt(field).max_rect(Rect::from_min_size(AWAY, Vec2::splat(1.0))));
            away.set_clip_rect(Rect::EVERYTHING);
            app.draw_run_editor_in(&mut away, page, level, textless, Some(page_width), Some(&turned));
            ctx.graphics_mut(|g| {
                let list = g.entry(layer);
                for index in first.0..list.next_idx().0 {
                    list.mutate_shape(egui::layers::ShapeIdx(index), |shape| {
                        turned.shape(&mut shape.shape);
                        shape.clip_rect = clip;
                    });
                }
            });

            // The box asked for its caret to be scrolled to where it was laid out.
            let caret = app.caret(&ctx, page);
            if caret != caret_was {
                if let Some((_, at)) = caret {
                    ui.scroll_to_rect(turned.around(at), None);
                }
            }
            ctx.output_mut(|o| {
                if let Some(ime) = &mut o.ime {
                    if ime.rect.min.x < AWAY.x / 2.0 {
                        ime.rect = turned.around(ime.rect);
                        ime.cursor_rect = turned.around(ime.cursor_rect);
                    }
                }
                let across = axis.1.abs() > axis.0.abs();
                o.cursor_icon = match o.cursor_icon {
                    egui::CursorIcon::Text if across => egui::CursorIcon::VerticalText,
                    egui::CursorIcon::ResizeHorizontal if across => egui::CursorIcon::ResizeVertical,
                    other => other,
                };
            });
            let hit = app.tab().edit.editing_run.as_ref().and_then(|e| e.frame).map(|frame| frame.expand2(egui::vec2(8.0, 4.0)));
            let pointer = ctx.plugin_or_default::<LevelPointer>();
            let mut pointer = pointer.lock();
            pointer.over = hit.map(|hit| (turned, hit));
            pointer.drawn_at = ctx.cumulative_pass_nr();
        });
    }

    /// The caret of the open box, and where on screen it was laid out.
    fn caret(&self, ctx: &egui::Context, page: usize) -> Option<(egui::text::CCursorRange, Rect)> {
        let edit = self.tab().edit.editing_run.as_ref()?;
        let id = egui::Id::new(("run-editor", page, edit.object));
        let range = egui::text_edit::TextEditState::load(ctx, id)?.cursor.char_range()?;
        let (galley, corner) = edit.shown.as_ref()?;
        Some((range, galley.pos_from_cursor(range.primary).translate(corner.to_vec2())))
    }
}

/// Where the box is laid out: off every window, so that nothing of it lies under a
/// panel, a menu or the page itself.
const AWAY: Pos2 = Pos2::new(-20_000.0, -20_000.0);

/// A turn about a corner: what was laid out level at `from`, on screen at `to`, reading
/// along `axis`.
#[derive(Clone, Copy)]
pub(crate) struct Turned {
    from: Pos2,
    to: Pos2,
    axis: Axis,
}

impl Turned {
    pub(crate) fn radians(&self) -> f32 {
        self.axis.1.atan2(self.axis.0)
    }

    pub(crate) fn point(&self, p: Pos2) -> Pos2 {
        let (d, (c, s)) = (p - self.from, self.axis);
        self.to + egui::vec2(d.x * c - d.y * s, d.x * s + d.y * c)
    }

    fn back(&self, p: Pos2) -> Pos2 {
        let (d, (c, s)) = (p - self.to, self.axis);
        self.from + egui::vec2(d.x * c + d.y * s, d.y * c - d.x * s)
    }

    /// The upright rectangle round where `r` goes.
    fn around(&self, r: Rect) -> Rect {
        Rect::from_points(&[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].map(|p| self.point(p)))
    }

    fn shape(&self, shape: &mut Shape) {
        let turn = |points: &mut [Pos2]| points.iter_mut().for_each(|p| *p = self.point(*p));
        match shape {
            Shape::Noop | Shape::Callback(_) => {}
            Shape::Vec(shapes) => shapes.iter_mut().for_each(|s| self.shape(s)),
            Shape::Circle(c) => c.center = self.point(c.center),
            Shape::Ellipse(e) => {
                e.center = self.point(e.center);
                e.angle += self.radians();
            }
            Shape::LineSegment { points, .. } => turn(points),
            Shape::Path(p) => turn(&mut p.points),
            Shape::Rect(r) => {
                r.rect = Rect::from_center_size(self.point(r.rect.center()), r.rect.size());
                r.angle += self.radians();
            }
            Shape::Text(t) => {
                t.pos = self.point(t.pos);
                t.angle += self.radians();
            }
            Shape::Mesh(m) => Arc::make_mut(m).vertices.iter_mut().for_each(|v| v.pos = self.point(v.pos)),
            Shape::QuadraticBezier(b) => turn(&mut b.points),
            Shape::CubicBezier(b) => turn(&mut b.points),
        }
    }
}

/// While the pointer is over a turned box — or dragging from it — it is told as being
/// over the box where that was laid out, before anything reads it: clicks, the caret,
/// a selection and the handles then need to know nothing of the turn.
#[derive(Default)]
pub(crate) struct LevelPointer {
    /// The turn, and the box where it was laid out.
    over: Option<(Turned, Rect)>,
    drawn_at: u64,
    /// Where the pointer really is.
    real: Option<Pos2>,
    dragging: bool,
}

impl egui::Plugin for LevelPointer {
    fn debug_name(&self) -> &'static str {
        "level pointer"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // Not drawn in the last frame: put away.
        if ctx.cumulative_pass_nr() > self.drawn_at + 1 {
            self.over = None;
            self.dragging = false;
        }
        let Some((turned, hit)) = self.over else { return };
        let mut events = Vec::with_capacity(input.events.len());
        for mut event in std::mem::take(&mut input.events) {
            match &mut event {
                egui::Event::PointerMoved(pos) => {
                    self.real = Some(*pos);
                    let level = turned.back(*pos);
                    if self.dragging || hit.contains(level) {
                        *pos = level;
                    }
                }
                egui::Event::PointerButton { pos, button, pressed, .. } => {
                    self.real = Some(*pos);
                    let level = turned.back(*pos);
                    let inside = hit.contains(level);
                    if self.dragging || inside {
                        *pos = level;
                    }
                    if *button == egui::PointerButton::Primary {
                        self.dragging = *pressed && inside;
                    }
                }
                // The page scrolls and zooms about where the pointer really is.
                egui::Event::MouseWheel { .. } | egui::Event::Zoom(_) => {
                    events.extend(self.real.map(egui::Event::PointerMoved));
                }
                _ => {}
            }
            events.push(event);
        }
        input.events = events;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_goes_there_and_back_and_its_pictures_land_where_its_points_do() {
        for degrees in [90.0f32, 180.0, 270.0, 37.0] {
            let (s, c) = degrees.to_radians().sin_cos();
            let turned = Turned { from: AWAY, to: Pos2::new(300.0, 200.0), axis: (c, s) };
            let p = AWAY + egui::vec2(40.0, 7.0);
            assert!((turned.back(turned.point(p)) - p).length() < 0.02, "{degrees}");
            let level = Rect::from_min_size(AWAY, egui::vec2(40.0, 10.0));
            let mut shape = Shape::rect_filled(level, 0.0, egui::Color32::RED);
            turned.shape(&mut shape);
            assert!((shape.visual_bounding_rect().center() - turned.around(level).center()).length() < 0.02, "{degrees}");
        }
        // Clockwise on screen: words that read down go down.
        let down = Turned { from: AWAY, to: Pos2::new(300.0, 200.0), axis: (0.0, 1.0) };
        assert_eq!(down.point(AWAY + egui::vec2(40.0, 0.0)), Pos2::new(300.0, 240.0));
        assert_eq!(down.point(AWAY + egui::vec2(0.0, 10.0)), Pos2::new(290.0, 200.0));
    }
}
