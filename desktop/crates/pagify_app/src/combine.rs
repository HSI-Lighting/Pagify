//! Combine Files: several PDFs, or some of their pages, as one new file, with a
//! bookmark for each.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::SystemTime;

use pagify_shell::organize::parse_range;
use pagify_shell::Session;
use pdf_core::error::PdfError;
use pdf_core::pdf::combine::{combine, Part};

use crate::{theme, PagifyApp};

#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub path: PathBuf,
    pub count: usize,
    /// Which of its pages, as typed.
    pub pages: String,
    /// The bookmark it gets.
    pub title: String,
    size: u64,
    changed: Option<SystemTime>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Combine {
    pub rows: Vec<Row>,
    pub problem: Option<String>,
    /// The order last asked for, and whether backwards: asking again turns it round.
    sorted: Option<(SortBy, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortBy {
    Name,
    Date,
    Size,
}

/// Work that goes on while its window waits.
pub(crate) struct Aside {
    what: &'static str,
    done: mpsc::Receiver<Result<Outcome, String>>,
}

pub(crate) enum Outcome {
    /// A new file, to be opened, and what to say with it.
    Open(PathBuf, String),
    Say(String),
    /// Several new files, to be opened, and what went wrong with others.
    OpenAll(Vec<PathBuf>, Vec<String>),
}

/// Where a file's pages are read from.
pub(crate) enum Source {
    /// One open in a tab, with what has not been saved yet.
    Open(Session),
    Disk(PathBuf),
}

impl Source {
    pub(crate) fn session(self) -> Result<Session, String> {
        match self {
            Source::Open(session) => Ok(session),
            Source::Disk(path) => Session::open(&path).map_err(|e| match e {
                PdfError::PasswordRequired | PdfError::IncorrectPassword => {
                    format!("{} has a password. Open it in Pagify first, then add it here.", name_of(&path))
                }
                e => format!("{} could not be opened: {e}", name_of(&path)),
            }),
        }
    }
}

pub(crate) fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The PDFs in a folder, by name; or the path itself.
pub(crate) fn pdfs_in(path: &Path) -> Vec<PathBuf> {
    if !path.is_dir() {
        return vec![path.to_path_buf()];
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")))
        .collect();
    found.sort_by_key(|p| name_of(p).to_lowercase());
    found
}

/// The pages of `sources` as one file at `dest`.
pub(crate) fn combine_to(sources: Vec<(Source, String, Vec<usize>)>, dest: &Path) -> Result<(), String> {
    let mut parts = Vec::new();
    for (from, title, pages) in sources {
        let bytes = from.session()?.plain_bytes().map_err(|e| format!("{title}: {e}"))?;
        parts.push(Part { bytes, pages, title });
    }
    let bytes = combine(&parts).map_err(|e| e.to_string())?;
    drop(parts);
    std::fs::write(dest, bytes).map_err(|e| format!("{} could not be written: {e}", dest.display()))
}

impl Combine {
    pub(crate) fn sort(&mut self, by: SortBy) {
        let back = self.sorted == Some((by, false));
        match by {
            SortBy::Name => self.rows.sort_by_key(|r| name_of(&r.path).to_lowercase()),
            SortBy::Date => self.rows.sort_by_key(|r| r.changed),
            SortBy::Size => self.rows.sort_by_key(|r| r.size),
        }
        if back {
            self.rows.reverse();
        }
        self.sorted = Some((by, back));
    }

    /// Row `from` to where row `to` is.
    pub(crate) fn drop_on(&mut self, from: usize, to: usize) {
        if from < self.rows.len() && to < self.rows.len() {
            let row = self.rows.remove(from);
            self.rows.insert(to, row);
            self.sorted = None;
        }
    }
}

impl PagifyApp {
    pub(crate) fn open_combine(&mut self) {
        self.ui_state.combine = Some(Combine::default());
    }

    /// Add files, and the PDFs in folders, to the window that is asking for some.
    /// `false`: none is.
    pub(crate) fn take_dropped(&mut self, paths: &[PathBuf]) -> bool {
        let paths: Vec<PathBuf> = paths.iter().flat_map(|p| pdfs_in(p)).collect();
        if self.ui_state.combine.is_some() {
            self.add_to_combine(&paths);
            true
        } else if self.ui_state.page_marks.as_ref().is_some_and(|ask| ask.several) {
            self.add_to_page_marks(&paths);
            true
        } else {
            false
        }
    }

    /// The pages in a file, with what an open one has unsaved.
    pub(crate) fn pages_in(&self, path: &Path) -> Result<usize, String> {
        self.read_from(path)?.session()?.page_count().map_err(|e| format!("{} could not be read: {e}", name_of(path)))
    }

    pub(crate) fn add_to_combine(&mut self, paths: &[PathBuf]) {
        let mut problem = None;
        let mut rows = Vec::new();
        for path in paths {
            match self.pages_in(path) {
                Ok(count) => {
                    let about = std::fs::metadata(path).ok();
                    rows.push(Row {
                        path: path.clone(),
                        count,
                        pages: "all".into(),
                        title: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                        size: about.as_ref().map_or(0, |m| m.len()),
                        changed: about.and_then(|m| m.modified().ok()),
                    });
                }
                Err(e) => problem = Some(e),
            }
        }
        if let Some(ask) = &mut self.ui_state.combine {
            ask.rows.extend(rows);
            ask.problem = problem;
        }
    }

    /// Every document open in this window.
    pub(crate) fn open_paths(&self) -> Vec<PathBuf> {
        self.tabs.iter().filter_map(|t| t.doc.as_ref()).map(|d| d.session.path()).collect()
    }

    /// Where to read `path` from: the tab it is open in, or the disk.
    pub(crate) fn read_from(&self, path: &Path) -> Result<Source, String> {
        let real = std::fs::canonicalize(path).ok();
        let open = self.tabs.iter().find(|t| {
            t.doc.as_ref().is_some_and(|d| {
                let theirs = d.session.path();
                theirs == path || (real.is_some() && std::fs::canonicalize(theirs).ok() == real)
            })
        });
        match open {
            Some(tab) => crate::page_export::copy_as_drawn(tab).map(Source::Open),
            None => Ok(Source::Disk(path.to_path_buf())),
        }
    }

    /// What Combine reads, once everything typed makes sense.
    pub(crate) fn combine_sources(&self, ask: &Combine) -> Result<Vec<(Source, String, Vec<usize>)>, String> {
        let mut sources = Vec::new();
        for row in &ask.rows {
            let pages = parse_range(&row.pages, row.count).map_err(|e| format!("{}: {e}", name_of(&row.path)))?;
            sources.push((self.read_from(&row.path)?, row.title.clone(), pages));
        }
        if sources.is_empty() {
            return Err("Add the files to combine.".into());
        }
        Ok(sources)
    }

    /// What to say when one of `rows` has a password: the person should not think
    /// it went along with the pages.
    pub(crate) fn password_note(&self, rows: &[PathBuf]) -> String {
        let locked = |d: &crate::Doc| d.session.permissions().is_some() && rows.contains(&d.session.path());
        if self.tabs.iter().filter_map(|t| t.doc.as_ref()).any(locked) {
            "One of those files has a password. The new file has none.".into()
        } else {
            String::new()
        }
    }

    /// Why `dest` cannot be the new file.
    pub(crate) fn not_one_of(&self, rows: &[PathBuf], dest: &Path) -> Result<(), String> {
        self.not_open(dest)?;
        let target = std::fs::canonicalize(dest).ok();
        if target.is_some() && rows.iter().any(|r| std::fs::canonicalize(r).ok() == target) {
            return Err("that is one of the files being read. Choose another name, so it stays as it is.".into());
        }
        Ok(())
    }

    pub(crate) fn go_aside(&mut self, what: &'static str, work: impl FnOnce() -> Result<Outcome, String> + Send + 'static) {
        let (tx, done) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        self.ui_state.aside = Some(Aside { what, done });
    }

    /// Waits for what went aside; its window closes if it went well.
    pub(crate) fn draw_aside(&mut self, ctx: &egui::Context) {
        let Some(aside) = &self.ui_state.aside else { return };
        let outcome = match aside.done.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                let what = aside.what;
                egui::Modal::new(egui::Id::new("aside")).show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(what);
                    });
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Disconnected) => Err("it ended without finishing.".into()),
        };
        self.ui_state.aside = None;
        match outcome {
            Ok(outcome) => {
                self.ui_state.combine = None;
                self.ui_state.compare = None;
                self.ui_state.page_marks = None;
                match outcome {
                    Outcome::Open(path, note) => {
                        self.open(&path.to_string_lossy());
                        if !note.is_empty() {
                            self.say_info(note);
                        }
                    }
                    Outcome::Say(said) => self.say_info(said),
                    Outcome::OpenAll(paths, notes) => {
                        for path in &paths {
                            self.open(&path.to_string_lossy());
                        }
                        if let Some(first) = paths.first() {
                            let n = paths.len();
                            self.say_info(format!("{n} PDF{} made, in {}.", if n == 1 { "" } else { "s" }, first.parent().unwrap_or(first).display()));
                        }
                        for note in notes {
                            self.say_error(note);
                        }
                    }
                }
            }
            Err(e) => {
                if let Some(ask) = &mut self.ui_state.combine {
                    ask.problem = Some(e);
                } else if let Some(ask) = &mut self.ui_state.compare {
                    ask.problem = Some(e);
                } else if let Some(ask) = &mut self.ui_state.page_marks {
                    ask.problem = Some(e);
                } else {
                    self.say_error(e);
                }
            }
        }
    }

    pub(crate) fn draw_combine(&mut self, ctx: &egui::Context) {
        if self.ui_state.aside.is_some() {
            return;
        }
        let Some(mut ask) = self.ui_state.combine.take() else { return };
        let (mut go, mut cancel, mut add) = (false, false, Vec::new());
        egui::Modal::new(egui::Id::new("combine")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.heading("Combine Files");
            ui.label("Makes one new file. The files themselves do not change.");
            ui.add_space(8.0);
            let any_open = self.tabs.iter().any(|t| t.doc.is_some());
            ui.horizontal(|ui| {
                add = file_buttons(ui, any_open.then(|| self.open_paths()));
                if ask.rows.len() > 1 {
                    ui.separator();
                    ui.label("Order by");
                    for (by, called) in [(SortBy::Name, "Name"), (SortBy::Date, "Date"), (SortBy::Size, "Size")] {
                        if ui.small_button(called).on_hover_text("Press again to turn it round").clicked() {
                            ask.sort(by);
                        }
                    }
                }
            });
            ui.add_space(6.0);
            let height = (ctx.content_rect().height() - 320.0).clamp(120.0, 420.0);
            let (mut out, mut moved) = (None, None);
            egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                let last = ask.rows.len().saturating_sub(1);
                for (i, row) in ask.rows.iter_mut().enumerate() {
                    let shown = ui.horizontal(|ui| {
                        ui.dnd_drag_source(egui::Id::new(("combine-row", i)), i, |ui| ui.label("\u{2261}")).response.on_hover_text("Drag to another place");
                        if ui.add_enabled(i > 0, egui::Button::new("Up").small()).clicked() {
                            moved = Some((i, i - 1));
                        }
                        if ui.add_enabled(i < last, egui::Button::new("Down").small()).clicked() {
                            moved = Some((i, i + 1));
                        }
                        if ui.small_button("Remove").clicked() {
                            out = Some(i);
                        }
                        let title = ui.add(egui::TextEdit::singleline(&mut row.title).desired_width(210.0));
                        title.on_hover_text(format!("{}\nIts bookmark in the new file", row.path.display()));
                        ui.label("Pages");
                        ui.add(egui::TextEdit::singleline(&mut row.pages).desired_width(90.0)).on_hover_text("For example 1-3,7");
                        ui.weak(format!("of {}", row.count));
                    });
                    if let Some(from) = shown.response.dnd_release_payload::<usize>() {
                        moved = Some((*from, i));
                    }
                }
                if ask.rows.is_empty() {
                    ui.weak("Add files, or drag them here from a folder.");
                }
            });
            if let Some((from, to)) = moved {
                ask.drop_on(from, to);
            }
            if let Some(i) = out {
                ask.rows.remove(i);
            }
            if let Some(problem) = &ask.problem {
                ui.add_space(6.0);
                ui.colored_label(theme::danger(), problem);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                go = ui.add_enabled(!ask.rows.is_empty(), egui::Button::new("Combine\u{2026}")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        if go {
            match self.combine_sources(&ask) {
                Err(e) => ask.problem = Some(e),
                Ok(sources) => {
                    if let Some(dest) = self.ask_new_pdf("Save the combined file", "Binder 1.pdf") {
                        let rows: Vec<PathBuf> = ask.rows.iter().map(|r| r.path.clone()).collect();
                        match self.not_one_of(&rows, &dest) {
                            Err(e) => ask.problem = Some(e),
                            Ok(()) => {
                                ask.problem = None;
                                let note = self.password_note(&rows);
                                self.go_aside("Combining the files\u{2026}", move || combine_to(sources, &dest).map(|()| Outcome::Open(dest, note)));
                            }
                        }
                    }
                }
            }
        }
        self.ui_state.combine = Some(ask);
        if !add.is_empty() {
            self.add_to_combine(&add);
        }
    }
}

/// Add Files, Add Folder and, given what is open, Add Open Files: what was chosen.
pub(crate) fn file_buttons(ui: &mut egui::Ui, open: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    if ui.button("Add files\u{2026}").clicked() {
        return rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files().unwrap_or_default();
    }
    if ui.button("Add folder\u{2026}").clicked() {
        return rfd::FileDialog::new().pick_folder().map(|dir| pdfs_in(&dir)).unwrap_or_default();
    }
    match open {
        Some(open) if ui.button("Add open files").on_hover_text("With what has not been saved yet").clicked() => open,
        _ => Vec::new(),
    }
}
