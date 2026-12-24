//! The View tab's ways of looking at a page: Night Mode, Read Mode, rulers with
//! guide lines, two views of one document (Split), and the View Setting window
//! that has all the switches in one place.
//!
//! Nothing here changes the PDF or what it prints.

use pagify_shell::verbs::{SmallTool, Verb};

use crate::overlay::PageView;
use crate::{theme, Doc, DocTab, PagifyApp, Rotation, ViewState, ZoomState};

/// What a ruler counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    Points,
    Millimetres,
    Centimetres,
    Inches,
}

impl Unit {
    pub(crate) const ALL: [(Unit, &'static str); 4] =
        [(Unit::Millimetres, "Millimetres"), (Unit::Centimetres, "Centimetres"), (Unit::Inches, "Inches"), (Unit::Points, "Points")];

    fn points(self) -> f32 {
        match self {
            Unit::Points => 1.0,
            Unit::Millimetres => 72.0 / 25.4,
            Unit::Centimetres => 72.0 / 2.54,
            Unit::Inches => 72.0,
        }
    }
}

/// How the person likes to look at pages, kept for next time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ViewPrefs {
    pub night: bool,
    pub rulers: bool,
    pub unit: Unit,
    /// Highlight Fields: a light blue over what can be filled in.
    pub fields_lit: bool,
    /// A field tool stays in hand after each field.
    pub keep_field_tool: bool,
}

impl Default for ViewPrefs {
    fn default() -> Self {
        ViewPrefs { night: false, rulers: false, unit: Unit::Millimetres, fields_lit: true, keep_field_tool: false }
    }
}

impl ViewPrefs {
    fn path() -> Option<std::path::PathBuf> {
        // A test must neither read nor write the person's own.
        if cfg!(test) {
            return None;
        }
        pagify_shell::state::state_dir().map(|dir| dir.join("view.json"))
    }

    pub(crate) fn load() -> Self {
        let text = Self::path().and_then(|p| std::fs::read_to_string(p).ok());
        let text = text.unwrap_or_default();
        // The first three alone, as they were kept before there were form fields.
        let old = || serde_json::from_str(&text).ok().map(|(night, rulers, unit)| (night, rulers, unit, true, false));
        let kept: Option<(bool, bool, usize, bool, bool)> = serde_json::from_str(&text).ok().or_else(old);
        kept.map_or_else(Self::default, |(night, rulers, unit, fields_lit, keep_field_tool)| ViewPrefs {
            night,
            rulers,
            unit: Unit::ALL.get(unit).map_or(Unit::Millimetres, |(u, _)| *u),
            fields_lit,
            keep_field_tool,
        })
    }

    pub(crate) fn keep(&self) {
        let unit = Unit::ALL.iter().position(|(u, _)| *u == self.unit).unwrap_or(0);
        if let (Some(path), Ok(text)) = (Self::path(), serde_json::to_string(&(self.night, self.rulers, unit, self.fields_lit, self.keep_field_tool))) {
            let _ = pagify_shell::state::write_own(&path, text.as_bytes());
        }
    }
}

/// A line across a page to line things up with. Only on screen, and only for as
/// long as the document is open.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Guide {
    pub page: usize,
    /// Up and down the page, as opposed to across it.
    pub upright: bool,
    /// How far from the page's left or top edge, in points.
    pub at: f32,
}

/// The other view of a document shown twice.
pub(crate) struct Split {
    /// The view the pointer is not in. The one it is in is the tab's own, so
    /// every tool, key and command works on it without knowing of a second.
    pub(crate) other: Pane,
    /// One above the other, rather than side by side.
    pub(crate) stacked: bool,
    /// The tab's own view is the right or lower one.
    pub(crate) second: bool,
    /// The first one's part of the room.
    share: f32,
}

/// A view of a document: a [`Doc`] of its own on the same open file, so that its
/// pictures, made for its own zoom, and its place are kept apart from the other's.
pub(crate) struct Pane {
    pub(crate) doc: Doc,
    pub(crate) view: ViewState,
    settle: ZoomState,
}

/// What one document has of all this.
#[derive(Default)]
pub(crate) struct TabView {
    pub(crate) guides: Vec<Guide>,
    /// A guide in the pointer's hand: whether it is an upright one.
    held: Option<bool>,
    pub(crate) split: Option<Box<Split>>,
}

/// How wide a ruler is.
const RULER: f32 = 20.0;
/// Between two views.
const BAR: f32 = 6.0;

/// A page's picture for reading in the dark: light and dark change places, and a
/// colour keeps its hue.
pub(crate) fn darken(image: &mut egui::ColorImage) {
    for pixel in &mut image.pixels {
        *pixel = dark(*pixel);
    }
}

/// Not all the way to black and white, which is hard on the eyes.
fn dark(color: egui::Color32) -> egui::Color32 {
    let [r, g, b, a] = color.to_array();
    let (high, low) = (r.max(g).max(b) as i32, r.min(g).min(b) as i32);
    let turn = |c: u8| (30 + (c as i32 + 255 - high - low) * 190 / 255) as u8;
    egui::Color32::from_rgba_premultiplied(turn(r), turn(g), turn(b), a)
}

/// Paper with nothing drawn on it yet.
pub(crate) fn paper(night: bool) -> egui::Color32 {
    if night { dark(egui::Color32::WHITE) } else { egui::Color32::WHITE }
}

/// The steps a ruler is numbered in and marked in, in its own unit, when one unit
/// is `px` wide: 1, 2 or 5 with noughts, numbers far enough apart to read.
fn steps(px: f32) -> (f32, f32) {
    let least = 48.0 / px.max(1e-6);
    let ten = 10f32.powf(least.log10().floor());
    let major = [1.0, 2.0, 5.0, 10.0].into_iter().map(|n| n * ten).find(|s| *s >= least).unwrap_or(10.0 * ten);
    let tenths = if (major / ten - 2.0).abs() < 0.01 { 4.0 } else { 10.0 };
    // A mark a pixel or two from the next is a smear.
    (major, if major / tenths * px >= 4.0 { major / tenths } else { major / tenths * if tenths == 4.0 { 2.0 } else { 5.0 } })
}

impl DocTab {
    /// The document as each of its views has it.
    pub(crate) fn docs_mut(&mut self) -> impl Iterator<Item = &mut Doc> {
        self.doc.as_mut().into_iter().chain(self.panels.view.split.as_mut().map(|s| &mut s.other.doc))
    }

    /// A second view of what this tab shows, at the page being read.
    fn another_view(&self) -> Option<Pane> {
        let doc = self.doc.as_ref()?;
        let page = self.view_state.page;
        let mut caches = crate::caches::DocCaches::default();
        caches.thumbs = doc.caches.thumbs.clone();
        let mut view = self.view_state.clone();
        view.scroll_to_pt = doc.strip.top_of(page);
        (view.view, view.pan_by, view.reveal, view.anchor_offset, view.copy_wanted) = (None, None, None, None, false);
        Some(Pane {
            doc: Doc {
                session: doc.session.clone(),
                id: crate::NEXT_DOC_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                render_epoch: 0,
                caches_at: doc.caches_at,
                strip: doc.strip.clone(),
                page_count: doc.page_count,
                labels: doc.labels.clone(),
                caches,
                level: None,
                night: doc.night,
            },
            view,
            settle: self.zoom_settle.clone(),
        })
    }

    /// The other view becomes the tab's own, and this one the other.
    fn swap_views(&mut self) {
        let (Some(split), Some(doc)) = (self.panels.view.split.as_mut(), self.doc.as_mut()) else { return };
        std::mem::swap(doc, &mut split.other.doc);
        std::mem::swap(&mut self.view_state, &mut split.other.view);
        std::mem::swap(&mut self.zoom_settle, &mut split.other.settle);
        // The document's, not a view's.
        std::mem::swap(&mut self.view_state.saved_revision, &mut split.other.view.saved_revision);
        std::mem::swap(&mut self.view_state.copy_wanted, &mut split.other.view.copy_wanted);
        split.second = !split.second;
    }

    /// The other view after something happened to the document: its pages may have
    /// come, gone or changed size, or the tab may have another document in it.
    fn keep_views_together(&mut self) {
        let (Some(split), Some(doc)) = (self.panels.view.split.as_mut(), self.doc.as_ref()) else {
            return self.panels.view.split = None;
        };
        if !std::sync::Arc::ptr_eq(&split.other.doc.session, &doc.session) {
            return self.panels.view.split = None;
        }
        let other = &mut split.other.doc;
        let same = other.page_count == doc.page_count && (0..doc.page_count).all(|p| other.strip.size_of(p) == doc.strip.size_of(p));
        if !same {
            let Ok(sizes) = other.session.page_sizes() else { return };
            let by_row = other.strip.is_by_row();
            other.strip = pagify_shell::reader::Strip::with_layout_turned(&sizes, pagify_shell::reader::PAGE_GAP_PT, other.strip.layout(), other.strip.turned());
            if by_row {
                other.strip = other.strip.clone().by_row(0);
            }
            other.page_count = doc.page_count;
            other.rendered_is_stale();
            other.caches.held.clear();
            other.caches.held_thumbs.clear();
            let last = doc.page_count.saturating_sub(1);
            split.other.view.page = split.other.view.page.min(last);
            split.other.settle.zoom_basis = split.other.settle.zoom_basis.min(last);
        }
        if split.other.doc.labels != doc.labels {
            split.other.doc.labels = doc.labels.clone();
        }
    }
}

impl PagifyApp {
    /// The View tab's tools; `false` for one that is not among them.
    pub(crate) fn view_tool(&mut self, tool: SmallTool) -> bool {
        match tool {
            SmallTool::Night => {
                self.prefs_state.view.night = !self.prefs_state.view.night;
                self.prefs_state.view.keep();
                self.say_info(if self.prefs_state.view.night {
                    "night mode: on — only how pages look here. The PDF and what it prints are as they were."
                } else {
                    "night mode: off."
                });
            }
            SmallTool::Rulers => {
                self.prefs_state.view.rulers = !self.prefs_state.view.rulers;
                self.prefs_state.view.keep();
                self.say_info(if self.prefs_state.view.rulers {
                    "rulers: on — drag from one onto the page for a guide line, and off the page to remove it. Right-click a ruler for its unit."
                } else {
                    "rulers: off."
                });
            }
            SmallTool::ViewSetting => self.ui_state.view_setting = !self.ui_state.view_setting,
            SmallTool::ReadMode if self.ui_state.read_mode => self.ui_state.read_mode = false,
            SmallTool::ReadMode | SmallTool::Split if self.tab().doc.is_none() => self.say_error("nothing open."),
            SmallTool::ReadMode => {
                self.ui_state.read_mode = true;
                self.ui_state.organize_open = false;
                self.say_info("read mode — Escape or Ctrl+H brings the tools back.");
            }
            SmallTool::Split => {
                let next = match &self.tab().panels.view.split {
                    None => Some(false),
                    Some(split) if !split.stacked => Some(true),
                    Some(_) => None,
                };
                self.split_view(next);
                self.say_info(match next {
                    Some(false) => "split: side by side. Each view scrolls and zooms by itself; Split again puts one above the other.",
                    Some(true) => "split: one above the other. Split again goes back to one view.",
                    None => "split: off.",
                });
            }
            _ => return false,
        }
        true
    }

    /// One view, or two: stacked, or side by side.
    pub(crate) fn split_view(&mut self, stacked: Option<bool>) {
        let tab = self.tab_mut();
        match (stacked, tab.panels.view.split.as_mut()) {
            (None, _) => tab.panels.view.split = None,
            (Some(stacked), Some(split)) => split.stacked = stacked,
            (Some(stacked), None) => {
                tab.panels.view.split = tab.another_view().map(|other| Box::new(Split { other, stacked, second: false, share: 0.5 }));
            }
        }
    }

    /// Where the pages are: one view of them, or two.
    pub(crate) fn draw_page_area(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, command_id: egui::Id) {
        let area = ui.available_rect_before_wrap();
        self.tab_mut().keep_views_together();
        let Some((stacked, share)) = self.tab().panels.view.split.as_ref().map(|s| (s.stacked, s.share)) else {
            return self.draw_view(ui, ctx, command_id, area, false);
        };
        let (first, bar, second) = if stacked {
            let y = area.top() + area.height() * share;
            (area.with_max_y(y - BAR / 2.0), area.with_min_y(y - BAR / 2.0).with_max_y(y + BAR / 2.0), area.with_min_y(y + BAR / 2.0))
        } else {
            let x = area.left() + area.width() * share;
            (area.with_max_x(x - BAR / 2.0), area.with_min_x(x - BAR / 2.0).with_max_x(x + BAR / 2.0), area.with_min_x(x + BAR / 2.0))
        };
        // The view the pointer goes into is the one in use, unless something is
        // being dragged across from the other.
        let (at, dragging) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.any_down() && !i.pointer.any_pressed()));
        let mine = |split: &Split| if split.second { (second, first) } else { (first, second) };
        let (_, others) = self.tab().panels.view.split.as_deref().map(mine).unwrap_or((first, second));
        if !dragging && at.is_some_and(|p| others.contains(p) && ctx.layer_id_at(p) == Some(ui.layer_id())) {
            self.tab_mut().swap_views();
        }
        let (own, others) = self.tab().panels.view.split.as_deref().map(mine).unwrap_or((first, second));
        self.draw_view(ui, ctx, command_id, own, false);
        self.tab_mut().swap_views();
        self.draw_view(ui, ctx, command_id, others, true);
        self.tab_mut().swap_views();

        ui.painter().rect_stroke(own, 0.0, egui::Stroke::new(1.0, theme::violet()), egui::StrokeKind::Inside);
        let id = self.panel_id("split-bar");
        let hold = ui.interact(bar, id, egui::Sense::drag());
        ui.painter().rect_filled(bar.shrink(2.0), 0.0, if hold.hovered() || hold.dragged() { theme::violet() } else { theme::line() });
        let hold = hold.on_hover_and_drag_cursor(if stacked { egui::CursorIcon::ResizeVertical } else { egui::CursorIcon::ResizeHorizontal });
        if let (true, Some(p), Some(split)) = (hold.dragged(), hold.interact_pointer_pos(), self.tab_mut().panels.view.split.as_mut()) {
            let to = if stacked { (p.y - area.top()) / area.height() } else { (p.x - area.left()) / area.width() };
            split.share = to.clamp(0.15, 0.85);
        }
    }

    /// The tab's own view in `area`, with its rulers. `quiet` is the one the pointer
    /// is not in: drawn, and answering nothing.
    fn draw_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, command_id: egui::Id, area: egui::Rect, quiet: bool) {
        let mut pages = area;
        if self.prefs_state.view.rulers {
            pages.min += egui::vec2(RULER, RULER);
        }
        self.tab_mut().view_state.canvas_pt = pages.size();
        ui.scope_builder(egui::UiBuilder::new().id_salt("page-view").max_rect(pages), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(pages));
            self.ui_state.quiet_view = quiet;
            self.draw_pages(ui, ctx, command_id);
            self.ui_state.quiet_view = false;
        });
        if self.prefs_state.view.rulers {
            self.draw_rulers(ui, area, pages, quiet);
        }
        if !quiet {
            self.carry_guide(ui, pages);
        }
    }

    fn draw_rulers(&mut self, ui: &mut egui::Ui, area: egui::Rect, pages: egui::Rect, quiet: bool) {
        let Some(view) = self.tab().view_state.last_view else { return };
        let page = self.tab().view_state.page;
        let Some((w, h)) = self.tab().doc.as_ref().and_then(|d| d.strip.frame_of(page)) else { return };
        let unit = self.prefs_state.view.unit;
        let px = unit.points() * view.scale;
        let (major, minor) = steps(px);
        let every = (major / minor).round() as i64;
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| pages.contains(*p));
        let font = egui::FontId::proportional(9.5);
        for upright in [false, true] {
            let strip = if upright { area.with_max_x(pages.left()).with_min_y(pages.top()) } else { area.with_max_y(pages.top()).with_min_x(pages.left()) };
            let painter = ui.painter().with_clip_rect(strip);
            painter.rect_filled(strip, 0.0, theme::chrome());
            let (from, to, zero, long) =
                if upright { (strip.top(), strip.bottom(), view.origin.y, h) } else { (strip.left(), strip.right(), view.origin.x, w) };
            // Where the page is, brighter than what is beside it.
            let on_page = egui::Rangef::new(zero, zero + long * view.scale);
            painter.rect_filled(if upright { egui::Rect::from_x_y_ranges(strip.x_range(), on_page) } else { egui::Rect::from_x_y_ranges(on_page, strip.y_range()) }, 0.0, theme::raised());
            let spot = |along: f32, back: f32| if upright { egui::pos2(strip.right() - back, along) } else { egui::pos2(along, strip.bottom() - back) };
            let first = ((from - zero) / (minor * px)).floor() as i64;
            let last = ((to - zero) / (minor * px)).ceil() as i64;
            for n in first..=last {
                let along = zero + n as f32 * minor * px;
                let numbered = n.rem_euclid(every) == 0;
                painter.line_segment([spot(along, 0.0), spot(along, if numbered { RULER } else { 5.0 })], egui::Stroke::new(1.0, theme::ink_faint()));
                if numbered {
                    let value = n as f32 * minor;
                    let words = painter.layout_no_wrap(format!("{}", (value * 100.0).round() / 100.0), font.clone(), theme::ink_dim());
                    if upright {
                        // Read upwards, beside its mark.
                        let at = egui::pos2(strip.left() + 1.0, along + words.size().x + 2.0);
                        painter.add(egui::epaint::TextShape::new(at, words, theme::ink_dim()).with_angle(-std::f32::consts::FRAC_PI_2));
                    } else {
                        painter.galley(egui::pos2(along + 2.0, strip.top() + 1.0), words, theme::ink_dim());
                    }
                }
            }
            if let Some(p) = pointer {
                let along = if upright { p.y } else { p.x };
                painter.line_segment([spot(along, 0.0), spot(along, RULER)], egui::Stroke::new(1.0, theme::violet_bright()));
            }
            if quiet {
                continue;
            }
            let ruler = ui.interact(strip, self.panel_id(if upright { "ruler-left" } else { "ruler-top" }), egui::Sense::click_and_drag());
            if ruler.drag_started_by(egui::PointerButton::Primary) {
                self.tab_mut().panels.view.held = Some(upright);
            }
            ruler.on_hover_text("Drag onto the page for a guide line. Right-click for the unit.").context_menu(|ui| {
                for (unit, name) in Unit::ALL {
                    if ui.radio(self.prefs_state.view.unit == unit, name).clicked() {
                        self.prefs_state.view.unit = unit;
                        self.prefs_state.view.keep();
                        ui.close();
                    }
                }
                ui.separator();
                if ui.add_enabled(!self.tab().panels.view.guides.is_empty(), egui::Button::new("Remove all guide lines")).clicked() {
                    self.tab_mut().panels.view.guides.clear();
                    ui.close();
                }
            });
        }
        ui.painter().rect_filled(egui::Rect::from_min_max(area.min, pages.min), 0.0, theme::chrome());
    }

    /// The guide lines on a page, each of which can be taken hold of.
    pub(crate) fn draw_guides(&mut self, ui: &mut egui::Ui, page: usize, rect: egui::Rect, view: PageView) {
        // ponytail: kept in the page's own upright coordinates, so not shown on a turned view.
        if self.tab().panels.view.guides.is_empty() || !matches!(self.tab().view_state.rotation, Rotation::None) {
            return;
        }
        // With a tool in hand the page has every click.
        let still = self.ui_state.quiet_view || self.tab().tool.is_some();
        let mut taken = None;
        for (n, guide) in self.tab().panels.view.guides.iter().enumerate().filter(|(_, g)| g.page == page) {
            let line = guide_line(rect, guide.upright, if guide.upright { view.origin.x } else { view.origin.y } + guide.at * view.scale);
            ui.painter().line_segment(line, egui::Stroke::new(1.0, theme::selected()));
            if still {
                continue;
            }
            let hold = ui.interact(egui::Rect::from_two_pos(line[0], line[1]).expand(3.0).intersect(ui.clip_rect()), self.panel_id("guide").with(n), egui::Sense::drag());
            if hold.drag_started_by(egui::PointerButton::Primary) {
                taken = Some(n);
            }
            hold.on_hover_and_drag_cursor(if guide.upright { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
        }
        if let Some(n) = taken {
            let guide = self.tab_mut().panels.view.guides.remove(n);
            self.tab_mut().panels.view.held = Some(guide.upright);
        }
    }

    /// A guide in hand follows the pointer, and stays on the page it is let go over.
    fn carry_guide(&mut self, ui: &egui::Ui, pages: egui::Rect) {
        let Some(upright) = self.tab().panels.view.held else { return };
        let (at, down) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down()));
        let Some(p) = at else { return self.tab_mut().panels.view.held = None };
        if down {
            ui.painter().with_clip_rect(pages).line_segment(guide_line(pages, upright, if upright { p.x } else { p.y }), egui::Stroke::new(1.0, theme::selected()));
            return ui.ctx().set_cursor_icon(if upright { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
        }
        self.tab_mut().panels.view.held = None;
        if let Some((page, view)) = self.tab().view_state.hover_view.filter(|_| pages.contains(p)) {
            let on_page = view.to_page(p);
            let at = if upright { on_page.x } else { on_page.y } as f32;
            self.tab_mut().panels.view.guides.push(Guide { page, upright, at });
        }
    }

    /// The guide lines as things to line up with: a line is a rectangle with no width.
    pub(crate) fn guide_edges(&self, page: usize, size: (f32, f32)) -> impl Iterator<Item = pdf_core::document::Rect> + '_ {
        self.tab().panels.view.guides.iter().filter(move |g| g.page == page).map(move |g| {
            if g.upright {
                pdf_core::document::Rect { left: g.at, right: g.at, top: 0.0, bottom: size.1 }
            } else {
                pdf_core::document::Rect { left: 0.0, right: size.0, top: g.at, bottom: g.at }
            }
        })
    }

    /// Whether a View button's own tool is on.
    pub(crate) fn view_is(&self, command: &str) -> bool {
        match command {
            "nightmode" => self.prefs_state.view.night,
            "ruler" => self.prefs_state.view.rulers,
            "viewsplit" => self.tab().panels.view.split.is_some(),
            "viewsetting" => self.ui_state.view_setting,
            _ => false,
        }
    }

    /// The way out of Read Mode, for the pointer.
    pub(crate) fn draw_read_mode(&mut self, ctx: &egui::Context) {
        if !self.ui_state.read_mode {
            return;
        }
        if self.tab().doc.is_none() {
            return self.ui_state.read_mode = false;
        }
        egui::Area::new(self.panel_id("read-mode")).anchor(egui::Align2::RIGHT_TOP, egui::vec2(-28.0, 52.0)).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                if ui.button("Leave Read Mode").on_hover_text("Escape or Ctrl+H").clicked() {
                    self.ui_state.read_mode = false;
                }
            });
        });
    }

    /// Every switch for how pages are shown, in one window.
    pub(crate) fn draw_view_setting(&mut self, ctx: &egui::Context) {
        if !self.ui_state.view_setting {
            return;
        }
        let (mut open, mut run) = (true, None);
        egui::Window::new("View Setting").id(self.panel_id("view-setting")).default_pos(ctx.content_rect().right_top() + egui::vec2(-400.0, 190.0)).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            let mut tick = |ui: &mut egui::Ui, on: bool, name: &str, verb: Verb| {
                let mut now = on;
                if ui.checkbox(&mut now, name).clicked() {
                    run = Some(verb);
                }
            };
            ui.strong("Show");
            tick(ui, self.ui_state.show_thumbs, "Pages panel", Verb::TogglePagesRail);
            tick(ui, self.prefs_state.view.rulers, "Rulers", Verb::SmallTool(SmallTool::Rulers));
            tick(ui, self.prefs_state.view.night, "Night mode", Verb::SmallTool(SmallTool::Night));
            tick(ui, self.prefs_state.exact_pages, "Pages exactly as they print", Verb::ToggleExact);
            ui.add_space(6.0);
            ui.strong("Drawing");
            tick(ui, self.prefs_state.ortho, "Keep lines level or upright (Ortho)", Verb::ToggleOrtho);
            tick(ui, self.prefs_state.keep_tool, "Keep comment tools in hand", Verb::SmallTool(SmallTool::KeepTool));
            ui.add_space(6.0);
            ui.strong("Rulers count in");
            ui.horizontal(|ui| {
                for (unit, name) in Unit::ALL {
                    if ui.radio(self.prefs_state.view.unit == unit, name).clicked() {
                        self.prefs_state.view.unit = unit;
                        self.prefs_state.view.keep();
                    }
                }
            });
            if ui.add_enabled(!self.tab().panels.view.guides.is_empty(), egui::Button::new("Remove all guide lines")).clicked() {
                self.tab_mut().panels.view.guides.clear();
            }
            ui.add_space(6.0);
            ui.strong("Views of this document");
            ui.add_enabled_ui(self.tab().doc.is_some(), |ui| {
                ui.horizontal(|ui| {
                    let now = self.tab().panels.view.split.as_ref().map(|s| s.stacked);
                    for (which, name) in [(None, "One"), (Some(false), "Two side by side"), (Some(true), "Two, one above the other")] {
                        if ui.radio(now == which, name).clicked() {
                            self.split_view(which);
                        }
                    }
                });
            });
        });
        if let Some(verb) = run {
            self.act(verb);
        }
        self.ui_state.view_setting &= open;
    }
}

/// The line of a guide through `at`, across `room`.
fn guide_line(room: egui::Rect, upright: bool, at: f32) -> [egui::Pos2; 2] {
    if upright {
        [egui::pos2(at, room.top()), egui::pos2(at, room.bottom())]
    } else {
        [egui::pos2(room.left(), at), egui::pos2(room.right(), at)]
    }
}
