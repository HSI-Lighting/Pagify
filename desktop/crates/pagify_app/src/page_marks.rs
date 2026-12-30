//! Page Marks: headers and footers, watermarks, backgrounds and Bates numbers on
//! many pages at once, and what the pages are called.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pagify_shell::organize::parse_range;
use pagify_shell::verbs::PageMarks as On;
use pagify_shell::Session;
use pdf_core::command::Command;
use pdf_core::pdf::labels::{self, Label, LabelStyle};
use pdf_core::pdf::page_marks::{read, Art, Brought, Job, MarkKind, PageMark, Which};
use pdf_core::pdf::File;

use crate::combine::{file_buttons, name_of, Outcome, Source};
use crate::{theme, PagifyApp};

const MM: f32 = 25.4 / 72.0;

const TABS: [(On, &str); 5] = [
    (On::HeaderFooter, "Header & Footer"),
    (On::Watermark, "Watermark"),
    (On::Background, "Background"),
    (On::Bates, "Bates Numbers"),
    (On::Labels, "Page Labels"),
];

const STYLES: [(LabelStyle, &str); 6] = [
    (LabelStyle::Digits, "1, 2, 3"),
    (LabelStyle::SmallRoman, "i, ii, iii"),
    (LabelStyle::Roman, "I, II, III"),
    (LabelStyle::SmallLetters, "a, b, c"),
    (LabelStyle::Letters, "A, B, C"),
    (LabelStyle::None, "None"),
];

fn kind_of(on: On) -> MarkKind {
    match on {
        On::Watermark => MarkKind::Watermark,
        On::Background => MarkKind::Background,
        On::Bates => MarkKind::Bates,
        On::HeaderFooter | On::Labels => MarkKind::HeaderFooter,
    }
}

fn called(kind: MarkKind) -> &'static str {
    match kind {
        MarkKind::HeaderFooter => "header or footer",
        MarkKind::Watermark => "watermark",
        MarkKind::Background => "background",
        MarkKind::Bates => "Bates numbers",
    }
}

/// What a new mark of each kind starts as.
fn fresh(kind: MarkKind, face: &str) -> PageMark {
    let mut mark = PageMark { kind, face: face.to_owned(), ..Default::default() };
    match kind {
        MarkKind::HeaderFooter => mark.words[4] = "<<page>>".into(),
        MarkKind::Bates => mark.words[5] = "<<bates>>".into(),
        MarkKind::Watermark => {
            mark.art = Art::Words("DRAFT".into());
            (mark.turn, mark.opacity, mark.to_page, mark.scale) = (45.0, 0.3, true, 0.8);
            (mark.size, mark.color) = (48.0, [200, 30, 30]);
        }
        MarkKind::Background => {
            mark.art = Art::Colour;
            (mark.behind, mark.to_page, mark.color) = (true, true, [255, 250, 230]);
        }
    }
    mark
}

pub(crate) struct Ask {
    pub on: On,
    pub mark: PageMark,
    /// What the document has of this kind: as asked for, and others' that say nothing.
    pub found: (Vec<PageMark>, usize),
    /// In place of what is there, not beside it.
    pub change: bool,
    pub brought: Option<Brought>,
    /// The PDF whose page is brought, how many it has and which.
    art_file: Option<(PathBuf, usize, usize)>,
    /// Which of the six places Insert puts things in.
    field: usize,

    /// Marks go on copies of these files and not on the document.
    pub several: bool,
    pub files: Vec<(PathBuf, usize)>,
    pub folder: Option<PathBuf>,

    pub label: Label,
    pub label_range: String,
    pub go_on: bool,

    save_as: String,
    faces: Vec<String>,
    pub problem: Option<String>,
    preview: Preview,
}

struct Preview {
    off: bool,
    /// The page by itself, and which it is.
    base: Option<(String, Vec<u8>)>,
    /// What the picture is of.
    of: String,
    picture: Result<Option<egui::TextureHandle>, String>,
    took: std::time::Duration,
}

/// The day, month and year here.
pub(crate) fn today() -> (u16, u16, u16) {
    #[cfg(windows)]
    {
        // Safety: it only fills in what it returns.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        (now.wDay, now.wMonth, now.wYear)
    }
    #[cfg(not(windows))]
    {
        let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        #[cfg(target_os = "linux")]
        if let Some((year, month, day, ..)) = crate::linux_time::local(seconds as i64) {
            return (day as u16, month as u16, year as u16);
        }
        // ponytail: Greenwich's date, a day off for some hours; ask the system on macOS too.
        let (mut days, mut year) = (seconds / 86_400, 1970u16);
        let leap = |y: u16| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        while days >= 365 + u64::from(leap(year)) {
            days -= 365 + u64::from(leap(year));
            year += 1;
        }
        let lengths = [31, 28 + u64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let mut month = 0;
        while days >= lengths[month] {
            days -= lengths[month];
            month += 1;
        }
        (days as u16 + 1, month as u16 + 1, year)
    }
}

fn written((d, m, y): (u16, u16, u16), style: u8) -> String {
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
    ];
    let month = MONTHS[(usize::from(m).max(1) - 1) % 12];
    match style {
        0 => format!("{d:02}/{m:02}/{y}"),
        1 => format!("{m:02}/{d:02}/{y}"),
        2 => format!("{y}-{m:02}-{d:02}"),
        3 => format!("{d:02}.{m:02}.{y}"),
        4 => format!("{d} {month} {y}"),
        _ => format!("{month} {d}, {y}"),
    }
}

/// A picture file, no finer than a page can show.
pub(crate) fn picture(path: &Path) -> Result<Brought, String> {
    let bad = |e: String| format!("{} is not a picture this reads (PNG or JPEG): {e}", name_of(path));
    let reader = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(|e| bad(e.to_string()))?;
    let mut decoder = reader.into_decoder().map_err(|e| bad(e.to_string()))?;
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    pdf_core::render::bitmap::validate_dimensions(w, h).map_err(|_| format!("{w}x{h} is too large a picture to read."))?;
    let turned = image::ImageDecoder::orientation(&mut decoder).unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(|e| bad(e.to_string()))?;
    picture.apply_orientation(turned);
    // ponytail: finer than this is thrown away; keep the file's own JPEG if a large
    // print ever shows it.
    if picture.width().max(picture.height()) > 3000 {
        picture = picture.resize(3000, 3000, image::imageops::FilterType::Triangle);
    }
    let rgba = picture.into_rgba8();
    Ok(Brought::Picture { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() })
}

fn saved_path() -> Option<PathBuf> {
    pagify_shell::state::state_dir().map(|dir| dir.join("page-marks.json"))
}

/// Settings kept under a name.
fn saved() -> BTreeMap<String, PageMark> {
    let text = saved_path().and_then(|p| std::fs::read_to_string(p).ok());
    text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn keep(all: &BTreeMap<String, PageMark>) -> Result<(), String> {
    let path = saved_path().ok_or("there is nowhere to keep it.")?;
    let text = serde_json::to_string(all).map_err(|e| e.to_string())?;
    pagify_shell::state::write_own(&path, text.as_bytes()).map_err(|e| e.to_string())
}

/// A name in `dir` nothing has yet.
fn free_name(dir: &Path, path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    std::iter::once(dir.join(format!("{stem}.pdf")))
        .chain((2..).map(|n| dir.join(format!("{stem} {n}.pdf"))))
        .find(|p| !p.exists())
        .unwrap_or_else(|| dir.join(format!("{stem}.pdf")))
}

/// The mark on copies of `files` in `folder`; no mark, and what is there comes off.
pub(crate) fn mark_files(
    files: Vec<(Source, PathBuf)>,
    folder: &Path,
    kind: MarkKind,
    clear: bool,
    mark: Option<(PageMark, Option<Brought>)>,
) -> Result<String, String> {
    let total = files.len();
    let mut taken = 0;
    for (done, (from, path)) in files.into_iter().enumerate() {
        let name = name_of(&path);
        let say = |e: String| format!("{name}: {e} {done} of {total} files were written before it.");
        let session = from.session().map_err(say)?;
        let count = session.page_count().map_err(|e| say(e.to_string()))?;
        let job = match &mark {
            Some((mark, brought)) => {
                let job = Job {
                    pages: parse_range(&mark.range, count).map_err(say)?,
                    file: name.clone(),
                    date: written(today(), mark.date_style),
                    mark: mark.clone(),
                    brought: brought.clone(),
                    taken,
                    shown: None,
                };
                taken += job.wanted().len();
                Some(Box::new(job))
            }
            None => None,
        };
        let pages = (0..count).collect();
        session.execute(Command::SetPageMark { kind, clear, job, pages }).map_err(|e| say(e.to_string()))?;
        session.save_to(&free_name(folder, &path), false).map_err(|e| say(e.to_string()))?;
    }
    Ok(format!("{total} file{} written to {}. The originals are as they were.", if total == 1 { "" } else { "s" }, folder.display()))
}

impl Ask {
    /// Look for marks of the kind now shown, and start from the one that is there.
    fn look(&mut self, bytes: Option<&[u8]>) {
        let kind = kind_of(self.on);
        let face = self.mark.face.clone();
        self.found = bytes.and_then(|b| read(&File::parse(b).ok()?, kind).ok()).unwrap_or_default();
        self.change = self.found.0.len() + self.found.1 > 0;
        self.mark = self.found.0.last().cloned().unwrap_or_else(|| fresh(kind, &face));
        // Shown with the font it has if that is here to be used.
        if !self.faces.contains(&self.mark.face) {
            self.mark.face = face;
        }
        self.brought = matches!(self.mark.art, Art::Placed(_)).then_some(Brought::Kept);
        self.art_file = None;
        self.problem = None;
    }
}

impl PagifyApp {
    pub(crate) fn open_page_marks(&mut self, on: On) {
        let mut faces: Vec<String> = self.writing_faces();
        let usual = self.default_box_face();
        // **No test reads this PC's fonts**: slow, and different on every PC.
        if self.faces_state.system_fonts.is_none() && !cfg!(test) {
            self.faces_state.system_fonts = Some(crate::system_fonts::list());
        }
        faces.extend(self.faces_state.system_fonts.iter().flatten().map(|f| f.name.clone()));
        faces.sort_by_key(|f| f.to_lowercase());
        faces.dedup();
        let nothing = self.tab().doc.is_none();
        let mut ask = Ask {
            on,
            mark: fresh(kind_of(on), &usual),
            found: Default::default(),
            change: false,
            brought: None,
            art_file: None,
            field: 4,
            several: nothing,
            files: Vec::new(),
            folder: None,
            label: Label::default(),
            label_range: "all".into(),
            go_on: false,
            save_as: String::new(),
            faces,
            problem: None,
            preview: Preview { off: false, base: None, of: String::new(), picture: Ok(None), took: Default::default() },
        };
        ask.look(self.marked_bytes().as_deref());
        self.ui_state.page_marks = Some(ask);
    }

    fn marked_bytes(&self) -> Option<Vec<u8>> {
        self.tab().doc.as_ref()?.session.plain_bytes().ok()
    }

    pub(crate) fn add_to_page_marks(&mut self, paths: &[PathBuf]) {
        let mut files = Vec::new();
        let mut problem = None;
        for path in paths {
            match self.pages_in(path) {
                Ok(count) => files.push((path.clone(), count)),
                Err(e) => problem = Some(e),
            }
        }
        if let Some(ask) = &mut self.ui_state.page_marks {
            ask.files.extend(files);
            ask.problem = problem;
        }
    }

    fn use_face(&mut self, name: &str) -> Result<(), String> {
        if pdf_core::text::is_registered(name) || self.register_system_face(name) {
            Ok(())
        } else {
            Err(format!("the font {name} could not be read. Choose another."))
        }
    }

    fn job(&self, ask: &Ask) -> Result<Job, String> {
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        Ok(Job {
            pages: parse_range(&ask.mark.range, doc.page_count)?,
            mark: ask.mark.clone(),
            brought: ask.brought.clone(),
            file: name_of(&doc.session.path()),
            date: written(today(), ask.mark.date_style),
            taken: 0,
            shown: None,
        })
    }

    /// Put the mark on the document, or with `off` take what is there off it.
    pub(crate) fn apply_page_mark(&mut self, ask: &Ask, off: bool) -> Result<(), String> {
        let kind = kind_of(ask.on);
        let job = if off {
            None
        } else {
            self.use_face(&ask.mark.face)?;
            Some(Box::new(self.job(ask)?))
        };
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        let clear = off || ask.change;
        let on = job.as_ref().map(|j| j.wanted());
        let pages = if clear { (0..doc.page_count).collect() } else { on.clone().unwrap_or_default() };
        doc.session.execute(Command::SetPageMark { kind, clear, job, pages }).map_err(|e| e.to_string())?;
        self.after_page_change(match on {
            None => format!("{} taken off. `undo` brings it back.", called(kind)),
            Some(on) => format!("{} on {} page{}. `undo` takes it off.", called(kind), on.len(), if on.len() == 1 { "" } else { "s" }),
        });
        Ok(())
    }

    /// Name the pages as asked; `None` for the plain numbers again.
    pub(crate) fn apply_page_labels(&mut self, ask: Option<&Ask>) -> Result<(), String> {
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        let count = doc.page_count;
        let labels = match ask {
            None => BTreeMap::new(),
            Some(ask) => {
                let pages = parse_range(&ask.label_range, count)?;
                let bytes = doc.session.plain_bytes().map_err(|e| e.to_string())?;
                let mut labels = labels::read(&File::parse(&bytes).map_err(|e| e.to_string())?);
                let mut said = 0;
                // Pages apart from each other are counted on as if they were not.
                for run in pages.chunk_by(|a, b| a + 1 == *b) {
                    let label = Label { first: ask.label.first + said, ..ask.label.clone() };
                    labels = labels::with(&labels, count, run[0], run[run.len() - 1], (!ask.go_on).then_some(label));
                    said += run.len() as i64;
                }
                labels
            }
        };
        doc.session.execute(Command::SetPageLabels { labels }).map_err(|e| e.to_string())?;
        self.after_page_change("pages named. The page list shows it, and so do other readers.".into());
        Ok(())
    }

    /// One page as it would be, drawn again when something it shows has changed.
    fn refresh_preview(&mut self, ctx: &egui::Context, ask: &mut Ask) {
        if ask.preview.off || ask.on == On::Labels {
            return;
        }
        let file = if ask.several { ask.files.first().cloned() } else { None };
        let (count, name) = match (&file, &self.tab().doc) {
            (Some((path, count)), _) => (*count, name_of(path)),
            (None, Some(doc)) if !ask.several => (doc.page_count, name_of(&doc.session.path())),
            _ => return ask.preview.picture = Ok(None),
        };
        let generation = self.tab().doc.as_ref().map_or(0, |d| d.session.undo_generation());
        let of = format!(
            "{:?} {:?} {} {} {} {:?} {:?} {:?}",
            ask.mark, file, ask.change, generation, self.tab().view_state.page, ask.art_file, ask.brought.as_ref().map(std::mem::discriminant), ask.on
        );
        if ask.preview.of == of {
            return;
        }
        // A page that takes long is not drawn again while something is being dragged.
        if ask.preview.took.as_millis() > 150 && ctx.input(|i| i.pointer.any_down()) {
            return ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        ask.preview.of = of;
        let started = std::time::Instant::now();
        ask.preview.picture = self.preview(ctx, ask, file.map(|(path, _)| path), count, name).map(Some);
        ask.preview.took = started.elapsed();
    }

    fn preview(&mut self, ctx: &egui::Context, ask: &mut Ask, file: Option<PathBuf>, count: usize, name: String) -> Result<egui::TextureHandle, String> {
        self.use_face(&ask.mark.face)?;
        let range = parse_range(&ask.mark.range, count)?;
        let whole = Job { pages: range.clone(), mark: ask.mark.clone(), brought: None, file: name, date: written(today(), ask.mark.date_style), taken: 0, shown: None };
        let wanted = whole.wanted();
        let here = self.tab().view_state.page;
        let nth = if file.is_none() { wanted.iter().position(|p| *p == here).unwrap_or(0) } else { 0 };
        let page = *wanted.get(nth).ok_or("none of those pages is one it goes on.")?;
        let generation = self.tab().doc.as_ref().map_or(0, |d| d.session.undo_generation());
        let key = format!("{file:?} {page} {generation}");
        if ask.preview.base.as_ref().is_none_or(|(k, _)| *k != key) {
            let bytes = match &file {
                Some(path) => self.read_from(path)?.session()?.page_alone(page),
                None => self.tab().doc.as_ref().ok_or("nothing open.")?.session.page_alone(page),
            };
            ask.preview.base = Some((key, bytes.map_err(|e| e.to_string())?));
        }
        let bytes = ask.preview.base.as_ref().map(|(_, b)| b.clone()).unwrap_or_default();
        let session = Session::of_bytes(bytes, PathBuf::new()).map_err(|e| e.to_string())?;
        let (start, end) = (range.iter().min().copied().unwrap_or(0), range.iter().max().copied().unwrap_or(0));
        let number = |p: usize| ask.mark.first + (p - start) as i64;
        let job = Job {
            pages: vec![0],
            mark: PageMark { which: Which::All, ..ask.mark.clone() },
            brought: ask.brought.clone(),
            taken: nth,
            shown: Some((number(page), number(end))),
            ..whole
        };
        let command = Command::SetPageMark { kind: ask.mark.kind, clear: ask.change, job: Some(Box::new(job)), pages: vec![] };
        session.execute(command).map_err(|e| e.to_string())?;
        let size = session.page_sizes().map_err(|e| e.to_string())?;
        let size = size.first().ok_or("that page has no size.")?;
        let scale = (270.0 / size.width_pt).min(380.0 / size.height_pt) * ctx.pixels_per_point();
        let raster = session.render_page(0, scale).map_err(|e| e.to_string())?;
        Ok(ctx.load_texture("page-marks-preview", crate::page_to_image(&raster), egui::TextureOptions::LINEAR))
    }

    /// Bring the picture or page at `path`.
    pub(crate) fn bring(&mut self, ask: &mut Ask, path: &Path, page: usize) -> Result<(), String> {
        let is_pdf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        if is_pdf {
            let session = self.read_from(path)?.session()?;
            let count = session.page_count().map_err(|e| e.to_string())?;
            let page = page.min(count.saturating_sub(1));
            ask.brought = Some(Brought::Page(session.page_alone(page).map_err(|e| e.to_string())?));
            ask.art_file = Some((path.to_path_buf(), count, page));
        } else {
            ask.brought = Some(picture(path)?);
            ask.art_file = None;
        }
        ask.mark.art = Art::Placed(name_of(path));
        ask.preview.of.clear();
        Ok(())
    }

    pub(crate) fn draw_page_marks(&mut self, ctx: &egui::Context) {
        if self.ui_state.aside.is_some() {
            return;
        }
        let Some(mut ask) = self.ui_state.page_marks.take() else { return };
        self.refresh_preview(ctx, &mut ask);
        let count = self.tab().doc.as_ref().map(|d| d.page_count);
        let mut act = Act::None;
        let mut add = Vec::new();
        let mut to = ask.on;
        egui::Modal::new(egui::Id::new("page-marks")).show(ctx, |ui| {
            ui.set_width(760.0);
            ui.heading("Page Marks");
            ui.horizontal(|ui| {
                for (on, name) in TABS {
                    ui.selectable_value(&mut to, on, name);
                }
            });
            ui.separator();
            let height = (ctx.content_rect().height() - 230.0).clamp(200.0, 530.0);
            if ask.on == On::Labels {
                labels_rows(ui, &mut ask, count, &mut act);
            } else {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(460.0);
                        egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                            ui.set_width(445.0);
                            if count.is_some() {
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut ask.several, false, "This document");
                                    ui.selectable_value(&mut ask.several, true, "Several files");
                                });
                            }
                            if ask.several {
                                add = files_rows(ui, &mut ask, count.is_some().then(|| self.open_paths()));
                            } else {
                                found_rows(ui, &mut ask, &mut act);
                            }
                            ui.add_space(6.0);
                            match ask.on {
                                On::HeaderFooter | On::Bates => words_rows(ui, &mut ask),
                                _ => art_rows(ui, &mut ask, &mut act),
                            }
                            ui.add_space(6.0);
                            pages_row(ui, &mut ask.mark);
                            saved_row(ui, &mut ask);
                        });
                    });
                    ui.vertical(|ui| {
                        let mut on = !ask.preview.off;
                        ui.checkbox(&mut on, "Preview");
                        ask.preview.off = !on;
                        if on {
                            match &ask.preview.picture {
                                Ok(Some(picture)) => {
                                    let size = picture.size_vec2() / ctx.pixels_per_point();
                                    egui::Frame::NONE.stroke(ui.visuals().widgets.noninteractive.bg_stroke).show(ui, |ui| ui.image((picture.id(), size)));
                                }
                                Ok(None) => drop(ui.weak("Add a file to see its first page.")),
                                Err(e) => drop(ui.add(egui::Label::new(egui::RichText::new(e).weak()).wrap())),
                            }
                        }
                    });
                });
            }
            if let Some(problem) = &ask.problem {
                ui.add_space(6.0);
                ui.colored_label(theme::danger(), problem);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let ready = !ask.several || !ask.files.is_empty() || ask.on == On::Labels;
                if ui.add_enabled(ready, egui::Button::new(if ask.several && ask.on != On::Labels { "Write the files\u{2026}" } else { "Apply" })).clicked() {
                    act = Act::Go;
                }
                if ui.button("Close").clicked() {
                    act = Act::Close;
                }
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            act = Act::Close;
        }
        if to != ask.on {
            ask.on = to;
            ask.look(self.marked_bytes().as_deref());
            ask.field = if to == On::Bates { 5 } else { 4 };
        }
        let done = match act {
            Act::None => Ok(false),
            Act::Close => Ok(true),
            Act::Go if ask.on == On::Labels => self.apply_page_labels(Some(&ask)).map(|()| true),
            Act::PlainNumbers => self.apply_page_labels(None).map(|()| true),
            Act::Go | Act::Off if ask.several => self.write_marked(&mut ask, matches!(act, Act::Off)).map(|()| false),
            Act::Go => self.apply_page_mark(&ask, false).map(|()| true),
            Act::Off => self.apply_page_mark(&ask, true).map(|()| true),
            Act::Choose => {
                let chosen = rfd::FileDialog::new().add_filter("Picture or PDF", &["png", "jpg", "jpeg", "pdf"]).pick_file();
                chosen.map_or(Ok(()), |path| self.bring(&mut ask, &path, 0)).map(|()| false)
            }
            Act::Page(page) => match ask.art_file.clone() {
                Some((path, ..)) => self.bring(&mut ask, &path, page).map(|()| false),
                None => Ok(false),
            },
        };
        match done {
            Ok(true) => return,
            Ok(false) => {
                if !matches!(act, Act::None) {
                    ask.problem = None;
                }
            }
            Err(e) => ask.problem = Some(e),
        }
        self.ui_state.page_marks = Some(ask);
        if !add.is_empty() {
            self.add_to_page_marks(&add);
        }
    }

    /// The mark on copies of the files listed, once there is a folder for them.
    fn write_marked(&mut self, ask: &mut Ask, off: bool) -> Result<(), String> {
        if matches!(ask.brought, Some(Brought::Kept)) && !off {
            return Err("choose the picture or page for these files.".into());
        }
        if !off {
            self.use_face(&ask.mark.face)?;
        }
        let Some(folder) = rfd::FileDialog::new().set_title("Folder for the new files").pick_folder() else { return Ok(()) };
        ask.folder = Some(folder.clone());
        let files = ask.files.iter().map(|(path, _)| Ok((self.read_from(path)?, path.clone()))).collect::<Result<Vec<_>, String>>()?;
        let mark = (!off).then(|| (ask.mark.clone(), ask.brought.clone()));
        let (kind, clear) = (kind_of(ask.on), off || ask.change);
        self.go_aside("Writing the files\u{2026}", move || mark_files(files, &folder, kind, clear, mark).map(Outcome::Say));
        Ok(())
    }
}

enum Act {
    None,
    Go,
    Off,
    Close,
    Choose,
    Page(usize),
    PlainNumbers,
}

fn found_rows(ui: &mut egui::Ui, ask: &mut Ask, act: &mut Act) {
    let (ours, theirs) = (ask.found.0.len(), ask.found.1);
    if ours + theirs == 0 {
        return;
    }
    let what = called(kind_of(ask.on));
    ui.group(|ui| {
        ui.label(match (ours, theirs) {
            (0, _) => format!("This document has a {what} another program put on."),
            (1, 0) => format!("This document has a {what} already. Its settings are below."),
            _ => format!("This document has more than one {what}. The last one's settings are below."),
        });
        ui.horizontal(|ui| {
            ui.radio_value(&mut ask.change, true, if ours + theirs == 1 { "Change it" } else { "Put one in place of them all" });
            ui.radio_value(&mut ask.change, false, "Add another");
            if ui.button(if ours + theirs == 1 { "Take it off" } else { "Take them all off" }).clicked() {
                *act = Act::Off;
            }
        });
    });
}

fn files_rows(ui: &mut egui::Ui, ask: &mut Ask, open: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    let mut add = Vec::new();
    ui.group(|ui| {
        ui.horizontal(|ui| add = file_buttons(ui, open));
        let (mut up, mut out) = (None, None);
        egui::ScrollArea::vertical().id_salt("page-marks-files").max_height(110.0).show(ui, |ui| {
            for (i, (path, pages)) in ask.files.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.add_enabled(i > 0, egui::Button::new("Up").small()).clicked() {
                        up = Some(i);
                    }
                    if ui.small_button("Remove").clicked() {
                        out = Some(i);
                    }
                    ui.add(egui::Label::new(format!("{} ({pages} pages)", name_of(path))).truncate());
                });
            }
        });
        if let Some(i) = up {
            ask.files.swap(i, i - 1);
        }
        if let Some(i) = out {
            ask.files.remove(i);
        }
        ui.checkbox(&mut ask.change, format!("In place of any {} they have", called(kind_of(ask.on))));
        ui.weak("New files are written to a folder you choose. These do not change.");
    });
    add
}

fn face_row(ui: &mut egui::Ui, ask: &mut Ask) {
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("page-marks-face").width(170.0).selected_text(&ask.mark.face).show_ui(ui, |ui| {
            for face in &ask.faces {
                ui.selectable_value(&mut ask.mark.face, face.clone(), face);
            }
        });
        ui.add(egui::DragValue::new(&mut ask.mark.size).range(1.0..=500.0).speed(0.5).suffix(" pt"));
        ui.color_edit_button_srgb(&mut ask.mark.color);
    });
}

fn words_rows(ui: &mut egui::Ui, ask: &mut Ask) {
    egui::Grid::new("page-marks-words").num_columns(4).show(ui, |ui| {
        for title in ["", "Left", "Middle", "Right"] {
            ui.label(title);
        }
        ui.end_row();
        for (row, title) in ["Header", "Footer"].into_iter().enumerate() {
            ui.label(title);
            for column in 0..3 {
                let place = row * 3 + column;
                let field = ui.add_sized([118.0, 20.0], egui::TextEdit::singleline(&mut ask.mark.words[place]));
                if field.has_focus() {
                    ask.field = place;
                }
                field.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, format!("{title} {}", ["left", "middle", "right"][column])));
            }
            ui.end_row();
        }
    });
    let mut insert = None;
    ui.horizontal(|ui| {
        ui.menu_button("Insert", |ui| {
            if ask.on == On::Bates && ui.button("Bates number").clicked() {
                insert = Some("<<bates>>");
            }
            for (shown, token) in [
                ("Page number: 1", "<<page>>"),
                ("Page 1 of 9", "Page <<page>> of <<pages>>"),
                ("1 / 9", "<<page>> / <<pages>>"),
                ("Page number: i", "<<page i>>"),
                ("Page number: I", "<<page I>>"),
                ("Date", "<<date>>"),
                ("File name", "<<file>>"),
            ] {
                if ui.button(shown).clicked() {
                    insert = Some(token);
                }
            }
        });
        let place = ["the header, left", "the header, middle", "the header, right", "the footer, left", "the footer, middle", "the footer, right"];
        ui.weak(format!("goes into {}", place[ask.field.min(5)]));
    });
    if let Some(token) = insert {
        ask.mark.words[ask.field.min(5)].push_str(token);
        ui.close();
    }
    ui.horizontal(|ui| {
        ui.label("Date as");
        let now = today();
        egui::ComboBox::from_id_salt("page-marks-date").selected_text(written(now, ask.mark.date_style)).show_ui(ui, |ui| {
            for style in 0..6 {
                ui.selectable_value(&mut ask.mark.date_style, style, written(now, style));
            }
        });
        ui.label("First page is number");
        ui.add(egui::DragValue::new(&mut ask.mark.first).range(0..=999_999));
    });
    if ask.on == On::Bates {
        let bates = &mut ask.mark.bates;
        egui::Grid::new("page-marks-bates").num_columns(6).show(ui, |ui| {
            ui.label("Digits");
            ui.add(egui::DragValue::new(&mut bates.digits).range(3..=15));
            ui.label("Start at");
            ui.add(egui::DragValue::new(&mut bates.start).range(0..=999_999_999_999_999i64));
            ui.label("Step");
            ui.add(egui::DragValue::new(&mut bates.step).range(-1000..=1000));
            ui.end_row();
            ui.label("Before");
            ui.add_sized([70.0, 20.0], egui::TextEdit::singleline(&mut bates.prefix));
            ui.label("After");
            ui.add_sized([70.0, 20.0], egui::TextEdit::singleline(&mut bates.suffix));
            ui.end_row();
        });
        ui.weak(format!("The first is {}", bates.at(0).unwrap_or_default()));
    }
    face_row(ui, ask);
    ui.label("Space from the edge of the page");
    egui::Grid::new("page-marks-margins").num_columns(4).show(ui, |ui| {
        for (i, side) in ["Left", "Top", "Right", "Bottom"].into_iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(side);
                millimetres(ui, &mut ask.mark.margins[i]);
            });
            if i == 1 {
                ui.end_row();
            }
        }
    });
}

fn millimetres(ui: &mut egui::Ui, points: &mut f32) {
    let mut mm = *points * MM;
    if ui.add(egui::DragValue::new(&mut mm).range(-2000.0..=2000.0).speed(0.5).max_decimals(1).suffix(" mm")).changed() {
        *points = mm / MM;
    }
}

fn art_rows(ui: &mut egui::Ui, ask: &mut Ask, act: &mut Act) {
    let placed = matches!(ask.mark.art, Art::Placed(_));
    let background = ask.on == On::Background;
    ui.horizontal(|ui| {
        if ui.selectable_label(!placed, if background { "Colour" } else { "Words" }).clicked() && placed {
            ask.mark.art = if background { Art::Colour } else { Art::Words("DRAFT".into()) };
        }
        if ui.selectable_label(placed, "Picture or PDF page").clicked() {
            *act = Act::Choose;
        }
    });
    match &mut ask.mark.art {
        Art::Colour => {
            ui.horizontal(|ui| {
                ui.label("Colour");
                ui.color_edit_button_srgb(&mut ask.mark.color);
            });
        }
        Art::Words(words) => {
            ui.add(egui::TextEdit::multiline(words).desired_rows(2).desired_width(420.0));
            face_row(ui, ask);
        }
        Art::Placed(name) => {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(name.as_str()).truncate());
                if ui.small_button("Change\u{2026}").clicked() {
                    *act = Act::Choose;
                }
                if let Some((_, count, page)) = ask.art_file.as_ref().filter(|(_, count, _)| *count > 1) {
                    let mut shown = page + 1;
                    ui.label("Page");
                    if ui.add(egui::DragValue::new(&mut shown).range(1..=*count)).changed() {
                        *act = Act::Page(shown - 1);
                    }
                    ui.weak(format!("of {count}"));
                }
            });
        }
    }
    let mark = &mut ask.mark;
    ui.horizontal(|ui| {
        ui.label("Opacity");
        let mut share = mark.opacity * 100.0;
        if ui.add(egui::Slider::new(&mut share, 0.0..=100.0).suffix("%").fixed_decimals(0)).changed() {
            mark.opacity = share / 100.0;
        }
    });
    if mark.art == Art::Colour {
        return;
    }
    ui.horizontal(|ui| {
        ui.label("Turned");
        ui.add(egui::DragValue::new(&mut mark.turn).range(-360.0..=360.0).speed(1.0).suffix("\u{b0}"));
        for turn in [0.0, 45.0, 90.0] {
            ui.selectable_value(&mut mark.turn, turn, format!("{turn}\u{b0}"));
        }
        ui.separator();
        ui.label("Size");
        let mut share = mark.scale * 100.0;
        if ui.add(egui::DragValue::new(&mut share).range(1.0..=1000.0).speed(1.0).suffix("%")).changed() {
            mark.scale = share / 100.0;
        }
        ui.checkbox(&mut mark.to_page, "of the page");
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut mark.behind, false, "Over the page");
        ui.selectable_value(&mut mark.behind, true, "Behind it");
        ui.separator();
        ui.checkbox(&mut mark.tile, "All over the page");
    });
    ui.horizontal(|ui| {
        for (side, name) in [(-1, "Left"), (0, "Middle"), (1, "Right")] {
            ui.selectable_value(&mut mark.across, side, name);
        }
        millimetres(ui, &mut mark.offset[0]);
    });
    ui.horizontal(|ui| {
        for (side, name) in [(1, "Top"), (0, "Middle"), (-1, "Bottom")] {
            ui.selectable_value(&mut mark.up, side, name);
        }
        millimetres(ui, &mut mark.offset[1]);
    });
}

fn pages_row(ui: &mut egui::Ui, mark: &mut PageMark) {
    ui.horizontal(|ui| {
        let label = ui.label("Pages");
        ui.add(egui::TextEdit::singleline(&mut mark.range).desired_width(110.0).hint_text("e.g. 2-9")).labelled_by(label.id);
        for (which, name) in [(Which::All, "All of them"), (Which::Odd, "Odd"), (Which::Even, "Even")] {
            ui.selectable_value(&mut mark.which, which, name);
        }
    });
}

fn saved_row(ui: &mut egui::Ui, ask: &mut Ask) {
    ui.horizontal(|ui| {
        ui.menu_button("Saved settings", |ui| {
            let mut all = saved();
            let kind = kind_of(ask.on);
            let names: Vec<String> = all.iter().filter(|(_, m)| m.kind == kind).map(|(n, _)| n.clone()).collect();
            if names.is_empty() {
                ui.weak("None saved yet.");
            }
            for name in names {
                ui.horizontal(|ui| {
                    if ui.button(&name).clicked() {
                        ask.mark = all[&name].clone();
                        if let Art::Placed(_) = ask.mark.art {
                            // Only its name was kept.
                            ask.brought = None;
                            ask.problem = Some("Choose the picture or page again. Everything else is set.".into());
                        }
                        ui.close();
                    }
                    if ui.small_button("Delete").clicked() {
                        all.remove(&name);
                        ask.problem = keep(&all).err();
                    }
                });
            }
        });
        ui.add(egui::TextEdit::singleline(&mut ask.save_as).desired_width(130.0).hint_text("Name for these"));
        if ui.add_enabled(!ask.save_as.trim().is_empty(), egui::Button::new("Save settings")).clicked() {
            let mut all = saved();
            all.insert(ask.save_as.trim().to_owned(), ask.mark.clone());
            ask.problem = keep(&all).err();
            ask.save_as.clear();
        }
    });
}

fn labels_rows(ui: &mut egui::Ui, ask: &mut Ask, count: Option<usize>, act: &mut Act) {
    let Some(count) = count else {
        ui.label("Open the document whose pages are to be named.");
        return;
    };
    ui.label("What the page list and other readers call each page. Nothing is printed on the pages.");
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let label = ui.label("Pages");
        ui.add(egui::TextEdit::singleline(&mut ask.label_range).desired_width(110.0).hint_text("e.g. 1-4")).labelled_by(label.id);
        ui.weak(format!("of {count}"));
    });
    ui.checkbox(&mut ask.go_on, "Go on from the pages before them");
    ui.add_enabled_ui(!ask.go_on, |ui| {
        ui.horizontal(|ui| {
            ui.label("Style");
            let now = STYLES.iter().find(|(s, _)| *s == ask.label.style).map_or("", |(_, n)| n);
            egui::ComboBox::from_id_salt("page-label-style").selected_text(now).show_ui(ui, |ui| {
                for (style, name) in STYLES {
                    ui.selectable_value(&mut ask.label.style, style, name);
                }
            });
            ui.label("Before it");
            ui.add(egui::TextEdit::singleline(&mut ask.label.prefix).desired_width(80.0));
            ui.label("Start at");
            ui.add(egui::DragValue::new(&mut ask.label.first).range(1..=99_999));
        });
        ui.weak(format!("Such as {}, {}, {}", ask.label.at(0), ask.label.at(1), ask.label.at(2)));
    });
    ui.add_space(6.0);
    if ui.button("Back to plain numbers").clicked() {
        *act = Act::PlainNumbers;
    }
}

#[cfg(test)]
#[path = "page_marks_tests.rs"]
mod tests;
