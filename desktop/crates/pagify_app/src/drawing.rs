//! Drawing: the seven shapes that are comments, and the window that offers them. The
//! Draw tab's shapes are part of the page; these are listed, answered and moved like
//! any other comment. See `pdf_core::document::Annotation::shape`.

use crate::{AppPoint, PagifyApp};
use pagify_shell::verbs::{CommentTool, Shape, SHAPES};
use pdf_core::document::{Annotation, Color, CommentKind, Point, Rect};

/// What new comments are made with, kept between runs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CommentPrefs {
    pub author: String,
    pub color: [u8; 3],
    pub width: f32,
}

impl Default for CommentPrefs {
    fn default() -> Self {
        CommentPrefs { author: std::env::var("USERNAME").unwrap_or_default(), color: [214, 48, 49], width: 2.0 }
    }
}

impl CommentPrefs {
    fn path() -> Option<std::path::PathBuf> {
        // A test must neither read nor write the person's own.
        if cfg!(test) {
            return None;
        }
        pagify_shell::state::state_dir().map(|dir| dir.join("comments.json"))
    }

    pub(crate) fn load() -> Self {
        let text = Self::path().and_then(|p| std::fs::read_to_string(p).ok());
        let kept: Option<(String, [u8; 3], f32)> = text.and_then(|t| serde_json::from_str(&t).ok());
        let prefs = kept.map_or_else(Self::default, |(author, color, width)| CommentPrefs { author, color, width: width.clamp(0.5, 12.0) });
        if !cfg!(test) {
            pdf_core::pdf::review::set_author(&prefs.author);
        }
        prefs
    }

    /// Use these from now on, and next time.
    pub(crate) fn keep(&self) {
        pdf_core::pdf::review::set_author(&self.author);
        if let (Some(path), Ok(text)) = (Self::path(), serde_json::to_string(&(&self.author, self.color, self.width))) {
            let _ = pagify_shell::state::write_own(&path, text.as_bytes());
        }
    }
}

/// `at` as Shift holds it: a square or a circle, or a line at a multiple of 45°.
pub(crate) fn held(shape: Shape, from: AppPoint, at: AppPoint) -> AppPoint {
    let (dx, dy) = (at.x - from.x, at.y - from.y);
    if matches!(shape, Shape::Rectangle | Shape::Oval) {
        let side = dx.abs().max(dy.abs());
        return AppPoint::new(from.x + side.copysign(dx), from.y + side.copysign(dy));
    }
    let step = std::f64::consts::FRAC_PI_4;
    let turn = (dy.atan2(dx) / step).round() * step;
    let along = dx * turn.cos() + dy * turn.sin();
    AppPoint::new(from.x + along * turn.cos(), from.y + along * turn.sin())
}

/// A shape's own line, for picking it up: not what it goes round, whose clicks are
/// for what is inside.
pub(crate) fn outline(what: CommentKind, r: &Rect, points: &[Point]) -> Vec<Point> {
    let mut ring = match what {
        CommentKind::Rectangle => {
            vec![Point { x: r.left, y: r.top }, Point { x: r.right, y: r.top }, Point { x: r.right, y: r.bottom }, Point { x: r.left, y: r.bottom }]
        }
        CommentKind::Oval => (0..32)
            .map(|n| (n as f32 / 32.0 * std::f32::consts::TAU).sin_cos())
            .map(|(sin, cos)| Point {
                x: (r.left + r.right) / 2.0 + (r.right - r.left) / 2.0 * cos,
                y: (r.top + r.bottom) / 2.0 + (r.bottom - r.top) / 2.0 * sin,
            })
            .collect(),
        _ => points.to_vec(),
    };
    if matches!(what, CommentKind::Rectangle | CommentKind::Oval | CommentKind::Polygon | CommentKind::Cloud) {
        ring.extend(ring.first().copied());
    }
    ring
}

impl PagifyApp {
    /// What the clicks of a shape tool draw.
    pub(crate) fn draw_shape(&mut self, shape: Shape, page: usize, points: &[AppPoint]) -> Result<String, String> {
        let CommentPrefs { color: [r, g, b], width, .. } = self.prefs_state.comments;
        let mut at: Vec<Point> = points.iter().map(|p| Point { x: p.x as f32, y: p.y as f32 }).collect();
        at.dedup_by(|a, b| (a.x - b.x).hypot(a.y - b.y) < 0.5);
        let name = name_of(shape);
        let made = Annotation::shape(shape, &at, Color { r, g, b, a: 255 }, width).ok_or_else(|| {
            let ring = matches!(shape, Shape::Polygon | Shape::Cloud) && at.len() < 3;
            format!("{}: {}", name.to_lowercase(), if ring { "it needs at least three corners." } else { "that has no size." })
        })?;
        self.add_marks(page, vec![made])?;
        Ok(format!("{} drawn — `undo` takes it off.", name.to_lowercase()))
    }

    /// The shape being drawn, as it will look.
    pub(crate) fn preview_shape(&self, ui: &egui::Ui, shape: Shape, view: crate::overlay::PageView, points: &[AppPoint], at: AppPoint) {
        let CommentPrefs { color: [r, g, b], width, .. } = self.prefs_state.comments;
        let stroke = egui::Stroke::new((width * view.scale).max(1.0), egui::Color32::from_rgb(r, g, b));
        let Some(first) = points.first() else { return };
        let (from, to) = (view.to_screen(*first), view.to_screen(at));
        let painter = ui.painter();
        match shape {
            Shape::Rectangle => {
                painter.rect_stroke(egui::Rect::from_two_pos(from, to), 0.0, stroke, egui::StrokeKind::Middle);
            }
            Shape::Oval => {
                let area = egui::Rect::from_two_pos(from, to);
                painter.add(egui::Shape::ellipse_stroke(area.center(), area.size() / 2.0, stroke));
            }
            _ => {
                let mut line: Vec<egui::Pos2> = points.iter().map(|p| view.to_screen(*p)).collect();
                line.push(to);
                if matches!(shape, Shape::Polygon | Shape::Cloud) && points.len() > 1 {
                    line.push(from);
                }
                painter.add(egui::Shape::line(line, stroke));
                if shape == Shape::Arrow && from.distance(to) > 1.0 {
                    let back = (from - to).normalized() * (6.0 + 3.0 * width) * view.scale;
                    let side = back.rot90() * 0.4;
                    painter.add(egui::Shape::convex_polygon(vec![to + back + side, to, to + back - side], stroke.color, egui::Stroke::NONE));
                }
            }
        }
    }

    /// Drawing: which shape, in what colour and how thick.
    pub(crate) fn draw_shapes_window(&mut self, ctx: &egui::Context) {
        if !self.ui_state.shapes {
            return;
        }
        let armed = match self.tab().tool.as_ref().map(|t| &t.kind) {
            Some(crate::Tool::Comment(CommentTool::Shape(Some(shape)))) => Some(*shape),
            _ => None,
        };
        let mut open = true;
        let mut wanted = None;
        let mut prefs = self.prefs_state.comments.clone();
        egui::Window::new("Drawing")
            .id(egui::Id::new("shapes-window"))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_pos(egui::pos2(170.0, 190.0))
            .show(ctx, |ui| {
                ui.set_width(310.0);
                ui.horizontal_wrapped(|ui| {
                    for (shape, name) in SHAPES {
                        if ui.selectable_label(armed == Some(shape), name).clicked() {
                            wanted = Some(shape);
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Colour");
                    ui.color_edit_button_srgb(&mut prefs.color);
                    ui.add_space(12.0);
                    ui.label("Line");
                    ui.add(egui::DragValue::new(&mut prefs.width).range(0.5..=12.0).speed(0.1).suffix(" pt"));
                });
                ui.add_space(4.0);
                ui.weak("Shift keeps squares, circles and straight angles. Double-click ends a shape with many corners.");
            });
        if prefs != self.prefs_state.comments {
            prefs.keep();
            self.prefs_state.comments = prefs;
        }
        if let Some(shape) = wanted {
            let page = self.tab().view_state.page;
            self.arm_tool(crate::Tool::Comment(CommentTool::Shape(Some(shape))), page);
        }
        self.ui_state.shapes = open;
    }
}

pub(crate) fn name_of(shape: Shape) -> &'static str {
    SHAPES.iter().find(|(s, _)| *s == shape).map_or("Shape", |(_, name)| name)
}
