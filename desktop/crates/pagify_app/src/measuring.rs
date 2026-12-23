//! Measurements kept on the page: placed as standard comments, brought up to
//! date when the scale changes, and listed for a spreadsheet.
use crate::PagifyApp;
use pagify_shell::measure::{self, Calibration, Measurement};
use pagify_shell::page_space::AppPoint;
use pagify_shell::verbs::MeasureKind;
use pdf_core::command::Command;
use pdf_core::document::{Annotation, Color, MeasureKind as Kept, Point, Rect};

const INK: Color = Color { r: 220, g: 30, b: 30, a: 255 };

/// What `kind` reads over these points at this scale.
pub(crate) fn reading(kind: MeasureKind, scale: &Calibration, points: &[AppPoint]) -> Measurement {
    match kind {
        MeasureKind::Area => measure::measure_area(scale, points),
        MeasureKind::Distance | MeasureKind::Perimeter => measure::measure_path(scale, points),
    }
}

fn as_kept(kind: MeasureKind) -> Kept {
    match kind {
        MeasureKind::Distance => Kept::Distance,
        MeasureKind::Perimeter => Kept::Perimeter,
        MeasureKind::Area => Kept::Area,
    }
}

pub(crate) fn as_shown(kind: Kept) -> MeasureKind {
    match kind {
        Kept::Distance => MeasureKind::Distance,
        Kept::Perimeter => MeasureKind::Perimeter,
        Kept::Area => MeasureKind::Area,
    }
}

/// Where a pointer is on a measurement: its figure, and a narrow run of boxes
/// along each leg. Its whole rectangle would take every click inside a room.
pub(crate) fn hit_rects(kind: Kept, points: &[Point], label: &str, turns: u8) -> Vec<Rect> {
    let figure = pdf_core::document::figure_place(kind, points, label, turns).corners;
    let mut out = vec![figure.iter().fold(
        Rect { left: f32::MAX, top: f32::MAX, right: f32::MIN, bottom: f32::MIN },
        |r, p| Rect { left: r.left.min(p.x), top: r.top.min(p.y), right: r.right.max(p.x), bottom: r.bottom.max(p.y) },
    )];
    let mut ring = points.to_vec();
    if kind == Kept::Area {
        ring.extend(points.first().copied());
    }
    out.extend(along(&ring));
    out
}

/// A narrow run of boxes along each leg of a line.
pub(crate) fn along(ring: &[Point]) -> Vec<Rect> {
    const REACH: f32 = 4.0;
    let mut out = Vec::new();
    for leg in ring.windows(2) {
        let (dx, dy) = (leg[1].x - leg[0].x, leg[1].y - leg[0].y);
        // Bounded: a file may name points a long way off the page.
        let steps = (dx.hypot(dy) / (REACH * 2.0)).ceil().clamp(1.0, 2000.0) as usize;
        let at = |i: usize| {
            let t = i as f32 / steps as f32;
            Point { x: leg[0].x + dx * t, y: leg[0].y + dy * t }
        };
        out.extend((0..steps).map(|i| {
            let (a, b, pad) = (at(i), at(i + 1), REACH / 2.0);
            Rect { left: a.x.min(b.x) - pad, top: a.y.min(b.y) - pad, right: a.x.max(b.x) + pad, bottom: a.y.max(b.y) + pad }
        }));
    }
    out
}

/// One CSV field. A spreadsheet runs a cell that starts like a formula, and
/// this text came out of a file.
fn field(text: &str) -> String {
    let guard = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
    format!("\"{guard}{}\"", text.replace('"', "\"\""))
}

impl PagifyApp {
    /// Read, say, and — once the page has a scale — keep on the page.
    ///
    /// Without one the figure is only page geometry, so it is shown and not
    /// written: a comment saying "200 pt" would be read as a real size later.
    pub(crate) fn finish_measuring(
        &mut self,
        kind: MeasureKind,
        page: usize,
        points: Vec<AppPoint>,
    ) -> Result<String, String> {
        let fewest = if kind == MeasureKind::Area { 3 } else { 2 };
        if points.len() < fewest {
            return Err(match kind {
                MeasureKind::Area => "measure area: needs at least three corners.".into(),
                _ => "measure: needs at least two points.".into(),
            });
        }
        self.refresh_scales();
        let scale = self.scale_at(page, points.first().copied());
        let measured = reading(kind, &scale, &points);
        if !scale.is_calibrated() {
            self.tab_mut().last_measure = Some(crate::LastMeasure {
                page,
                points,
                label: measured.render_value(),
                closed: kind == MeasureKind::Area,
            });
            return Ok(format!("{}. Calibrate first to keep it on the page.", measured.render()));
        }
        self.run_group_command(vec![Command::AddAnnotation {
            page_index: page,
            annotation: Annotation::Measure {
                what: as_kept(kind),
                points: points.iter().map(|p| Point { x: p.x as f32, y: p.y as f32 }).collect(),
                label: measured.render_value(),
                color: INK,
                width: 1.0,
                units_per_point: scale.units_per_point(),
                unit: scale.unit.clone(),
                turns: 0,
            },
        }])?;
        // A mark changes no scale, and reading them again reads the whole file.
        let now = self.tab().doc.as_ref().map(|d| d.session.undo_generation());
        if let (Some(now), Some((at, _))) = (now, self.tab_mut().scales.as_mut()) {
            *at = now;
        }
        self.tab_mut().last_measure = None;
        Ok(format!("{}, kept on the page as a comment. `undo` takes it back.", measured.render()))
    }

    /// The edits that make every measurement on `pages` read right at `scale`,
    /// and how many there are. Another program's are included: a figure left
    /// at the old scale is a wrong one, whoever wrote it.
    pub(crate) fn remeasured(&self, pages: &[usize], scale: &Calibration) -> Result<(Vec<Command>, usize), String> {
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        let measured = doc.session.measured_pages().map_err(|e| e.to_string())?;
        let (mut commands, mut total) = (Vec::new(), 0);
        for page in measured.into_iter().filter(|p| pages.contains(p)) {
            let marks = doc.session.annotations(page).map_err(|e| e.to_string())?;
            let (mut off, mut on) = (Vec::new(), Vec::new());
            for mark in marks {
                let Annotation::Measure { what, points, color, width, turns, .. } = mark.annotation else { continue };
                let over: Vec<AppPoint> = points.iter().map(|p| AppPoint::new(p.x as f64, p.y as f64)).collect();
                off.push(Command::RemoveAnnotation { page_index: page, index: mark.index });
                on.push(Command::AddAnnotation {
                    page_index: page,
                    annotation: Annotation::Measure {
                        what,
                        label: reading(as_shown(what), scale, &over).render_value(),
                        points,
                        color,
                        width,
                        units_per_point: scale.units_per_point(),
                        unit: scale.unit.clone(),
                        turns,
                    },
                });
            }
            total += on.len();
            // Last first, so that taking one off does not renumber the rest.
            off.reverse();
            commands.extend(off);
            commands.extend(on);
        }
        Ok((commands, total))
    }

    /// Every measurement in the document, as a spreadsheet reads it.
    fn measurements_csv(&self) -> Result<(String, usize), String> {
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        // Excel reads "m²" as two wrong letters without the mark.
        let mut out = String::from("\u{feff}\"Page\",\"Type\",\"Value\",\"Unit\"\r\n");
        let mut total = 0;
        for page in doc.session.measured_pages().map_err(|e| e.to_string())? {
            for mark in doc.session.annotations(page).map_err(|e| e.to_string())? {
                let Annotation::Measure { what, label, .. } = mark.annotation else { continue };
                // The figure as shown, so the sheet and the page never disagree.
                let (value, unit) = label.trim().split_once(' ').unwrap_or((label.trim(), ""));
                let kind = match what {
                    Kept::Distance => "Distance",
                    Kept::Perimeter => "Perimeter",
                    Kept::Area => "Area",
                };
                out += &format!("\"{}\",\"{kind}\",{},{}\r\n", page + 1, field(value), field(unit));
                total += 1;
            }
        }
        Ok((out, total))
    }

    /// `measure export`: to `path`, or wherever is chosen.
    pub(crate) fn export_measurements(&mut self, path: Option<std::path::PathBuf>) {
        let (csv, total) = match self.measurements_csv() {
            Ok((_, 0)) => return self.say_info("there are no measurements in this document to export."),
            Ok(found) => found,
            Err(e) => return self.say_error(format!("measure export: {e}")),
        };
        let path = path.or_else(|| {
            let current = self.tab().doc.as_ref()?.session.path().to_path_buf();
            let stem = current.file_stem().map_or("document".into(), |s| s.to_string_lossy().into_owned());
            let mut dialog = rfd::FileDialog::new()
                .set_title("Export measurements to")
                .add_filter("CSV", &["csv"])
                .set_file_name(format!("{stem} measurements.csv"));
            if let Some(dir) = current.parent() {
                dialog = dialog.set_directory(dir);
            }
            dialog.save_file()
        });
        let Some(path) = path else { return };
        if self.is_open_document(&path) {
            return self.say_error("measure export: that is the document you have open — name another file.");
        }
        match std::fs::write(&path, csv) {
            Ok(()) => self.say_info(format!(
                "{total} measurement{} written to {}.",
                if total == 1 { "" } else { "s" },
                path.display()
            )),
            Err(e) => self.say_error(format!("measure export: {e}")),
        }
    }
}
