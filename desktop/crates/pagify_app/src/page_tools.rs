//! The one window the page tools ask in: Insert, Delete, Move, Swap, Crop, Resize,
//! Replace, Split and the exports. Which pages, what that tool needs, and the button that does it.

use std::path::PathBuf;
use std::sync::Arc;

use pagify_shell::page_space::AppPoint;
use pagify_shell::office::For;
use pagify_shell::organize::parse_range;
use pagify_shell::verbs::{PageTool, PAGE_SIDE_PT, PAPERS};
use pagify_shell::Session;

use crate::blank_paper::BlankPaper;
use crate::page_export::{copy_as_drawn, Export};
use crate::{compact_page_spec, theme, DocTab, PagifyApp, Tool};

const MM: f32 = 25.4 / 72.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum SplitBy {
    Every,
    Ranges,
    Bookmarks,
}

/// A PDF open in Pagify, as the window lists it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OpenPdf {
    /// [`crate::Doc::id`].
    pub id: u64,
    pub path: PathBuf,
    pub count: usize,
}

impl OpenPdf {
    pub(crate) fn of(tab: &DocTab) -> Option<Self> {
        tab.doc.as_ref().map(|d| OpenPdf { id: d.id, path: d.session.path(), count: d.page_count })
    }
}

/// A document pages are taken from, and which of its pages.
#[derive(Clone)]
pub(crate) struct Source {
    pub session: Arc<Session>,
    pub count: usize,
    pub pages: String,
    /// Which open document it is a copy of; `None` for a file.
    pub open: Option<u64>,
}

impl Source {
    fn new(session: Session, open: Option<u64>) -> Result<Self, String> {
        let count = session.page_count().map_err(|e| e.to_string())?;
        Ok(Source { session: Arc::new(session), count, pages: "all".into(), open })
    }

    /// An open document as it is now, with what has not been saved yet.
    pub(crate) fn of_tab(tab: &DocTab) -> Result<Self, String> {
        Self::new(copy_as_drawn(tab)?, OpenPdf::of(tab).map(|open| open.id))
            .map_err(|e| format!("That PDF could not be read: {e}"))
    }

    fn name(&self) -> String {
        name_of(&self.session.path())
    }

    /// Its pages that were asked for.
    fn chosen(&self) -> Result<Vec<usize>, String> {
        parse_range(&self.pages, self.count).map_err(|e| format!("In {}: {e}", self.name()))
    }
}

fn name_of(path: &std::path::Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn pages_in_words(count: usize) -> String {
    format!("{count} page{}", if count == 1 { "" } else { "s" })
}

/// What the window has been told so far.
#[derive(Clone)]
pub(crate) struct PageAsk {
    pub tool: PageTool,
    pub pages: String,
    pub problem: Option<String>,
    /// Crop: off the left, top, right and bottom, in millimetres.
    pub margins_mm: [f32; 4],
    pub paper: BlankPaper,
    /// Replace and Insert: where the new pages come from. Insert takes several,
    /// in this order.
    pub sources: Vec<Source>,
    pub split_by: SplitBy,
    pub every: usize,
    pub ranges: String,
    pub dpi: u32,
    pub jpeg: bool,
    pub smallest: u32,
    /// Move and Insert: the page they go beside, and which side of it. Swap: the
    /// two pages. Counted from one.
    pub one: usize,
    pub other: usize,
    pub after: bool,
    /// Insert: empty pages rather than another file's, and how many.
    pub blank: bool,
    pub how_many: usize,
    /// To MS Office: which file, and whether scans are read.
    pub office: For,
    pub read_scans: bool,
}

impl PageAsk {
    pub(crate) fn new(tool: PageTool, pages: String) -> Self {
        PageAsk {
            tool,
            pages,
            problem: None,
            margins_mm: [0.0; 4],
            paper: BlankPaper::default(),
            sources: Vec::new(),
            split_by: SplitBy::Every,
            every: 1,
            ranges: String::new(),
            dpi: 150,
            jpeg: false,
            smallest: 32,
            one: 1,
            other: 1,
            after: true,
            blank: true,
            how_many: 1,
            office: For::Word,
            read_scans: true,
        }
    }

    fn heading(&self) -> &'static str {
        match self.tool {
            PageTool::Crop => "Crop pages",
            PageTool::Resize => "Resize pages",
            PageTool::Replace => "Replace pages",
            PageTool::Split => "Split document",
            PageTool::ExportImages => "Export all images",
            PageTool::ToImage => "Pages to pictures",
            PageTool::ToHtml => "Pages to a web page",
            PageTool::ToText => "Pages to plain text",
            PageTool::ToOffice => "Pages to Microsoft Office",
            PageTool::Delete => "Delete pages",
            PageTool::Move => "Move pages",
            PageTool::Swap => "Swap two pages",
            PageTool::Insert => "Insert pages",
        }
    }

    fn does(&self) -> &'static str {
        match self.tool {
            PageTool::Crop => "Crop",
            PageTool::Resize => "Resize",
            PageTool::Replace => "Replace",
            PageTool::Split => "Split\u{2026}",
            PageTool::Delete => "Delete",
            PageTool::Move => "Move",
            PageTool::Swap => "Swap",
            PageTool::Insert => "Insert",
            _ => "Export\u{2026}",
        }
    }

    /// Where Move and Insert put pages: how many stay in front of them.
    fn place(&self, count: usize) -> Result<usize, String> {
        if self.other == 0 || self.other > count {
            return Err(format!("there is no page {} — the document has {count}.", self.other));
        }
        Ok(if self.after { self.other } else { self.other - 1 })
    }
}

/// A paper by name, or its two sides.
fn paper_row(ui: &mut egui::Ui, paper: &mut BlankPaper) {
    ui.horizontal(|ui| {
        let name = paper.paper.map_or("Custom", |i| PAPERS[i].0);
        egui::ComboBox::from_id_salt("page-tool-paper").selected_text(name).show_ui(ui, |ui| {
            for (i, (name, ..)) in PAPERS.iter().enumerate() {
                ui.selectable_value(&mut paper.paper, Some(i), *name);
            }
            ui.selectable_value(&mut paper.paper, None, "Custom");
        });
        if paper.paper.is_some() {
            ui.selectable_value(&mut paper.landscape, false, "Portrait");
            ui.selectable_value(&mut paper.landscape, true, "Landscape");
        } else {
            let sides = PAGE_SIDE_PT.start() * MM..=PAGE_SIDE_PT.end() * MM;
            ui.add(egui::DragValue::new(&mut paper.custom_mm.0).range(sides.clone()).suffix(" mm"));
            ui.label("×");
            ui.add(egui::DragValue::new(&mut paper.custom_mm.1).range(sides).suffix(" mm"));
        }
    });
}

/// Before or after which page.
fn place_row(ui: &mut egui::Ui, ask: &mut PageAsk, count: usize) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut ask.after, false, "Before");
        ui.selectable_value(&mut ask.after, true, "After");
        ui.label("page");
        ui.add(egui::DragValue::new(&mut ask.other).range(1..=count));
        ui.weak(format!("of {count}"));
    });
}

/// What was clicked where the window asks for other PDFs.
enum Pick {
    Files,
    Open(u64),
}

/// The PDFs open in Pagify to pick from, the ones picked, and which pages of each.
fn source_rows(ui: &mut egui::Ui, ask: &mut PageAsk, open: &[OpenPdf]) -> Option<Pick> {
    let mut pick = None;
    let left: Vec<&OpenPdf> = open.iter().filter(|pdf| ask.sources.iter().all(|s| s.open != Some(pdf.id))).collect();
    if !left.is_empty() {
        ui.label("Open in Pagify \u{2014} click one to add it:");
        egui::ScrollArea::vertical().id_salt("page-tool-open").max_height(150.0).show(ui, |ui| {
            for pdf in left {
                let row = egui::Button::new(name_of(&pdf.path)).right_text(egui::RichText::new(pages_in_words(pdf.count)).weak()).truncate();
                let row = row.min_size(egui::vec2(ui.available_width(), 0.0));
                if ui.add(row).on_hover_text(pdf.path.display().to_string()).clicked() {
                    pick = Some(Pick::Open(pdf.id));
                }
            }
        });
        ui.add_space(6.0);
    }
    let choose = match (ask.tool, ask.sources.is_empty()) {
        (PageTool::Insert, true) => "Choose files\u{2026}",
        (PageTool::Insert, false) => "Add files\u{2026}",
        _ => "Choose file\u{2026}",
    };
    if ui.button(choose).clicked() {
        pick = Some(Pick::Files);
    }
    if ask.sources.is_empty() {
        return pick;
    }
    ui.add_space(6.0);
    ui.label(if ask.tool == PageTool::Insert { "Pages to insert, in this order:" } else { "New pages:" });
    let many = ask.sources.len() > 1;
    let (mut up, mut out) = (None, None);
    egui::ScrollArea::vertical().id_salt("page-tool-files").max_height(180.0).show(ui, |ui| {
        for (i, source) in ask.sources.iter_mut().enumerate() {
            let name = source.name();
            let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.push_id(i, |ui| {
                ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Remove").clicked() {
                        out = Some(i);
                    }
                    if many && ui.add_enabled(i > 0, egui::Button::new("Up").small()).clicked() {
                        up = Some(i);
                    }
                    ui.weak(format!("of {}", source.count));
                    let field = ui.add(egui::TextEdit::singleline(&mut source.pages).desired_width(80.0).hint_text("e.g. 1-3,7"));
                    ui.label("pages");
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let label = ui.add(egui::Label::new(&name).truncate()).on_hover_text(source.session.path().display().to_string());
                        field.labelled_by(label.id);
                    });
                });
            });
        }
    });
    if let Some(i) = up {
        ask.sources.swap(i, i - 1);
    }
    if let Some(i) = out {
        ask.sources.remove(i);
    }
    pick
}

/// Where a split cuts, as the parts' names and pages.
fn parts(ask: &PageAsk, count: usize, bookmarks: &[(String, usize)]) -> Result<Vec<(String, Vec<usize>)>, String> {
    let named = |pages: Vec<usize>| {
        let one = pages.len() == 1;
        (format!("page{} {}", if one { "" } else { "s" }, compact_page_spec(&pages)), pages)
    };
    let all: Vec<usize> = (0..count).collect();
    let parts: Vec<(String, Vec<usize>)> = match ask.split_by {
        SplitBy::Every => all.chunks(ask.every.max(1)).map(|c| named(c.to_vec())).collect(),
        SplitBy::Ranges => ask
            .ranges
            .split(';')
            .filter(|r| !r.trim().is_empty())
            .map(|r| parse_range(r, count).map(named))
            .collect::<Result<_, _>>()?,
        SplitBy::Bookmarks => {
            let mut starts: Vec<(usize, &str)> =
                bookmarks.iter().filter(|(_, page)| *page < count).map(|(title, page)| (*page, title.as_str())).collect();
            starts.sort_by_key(|(page, _)| *page);
            starts.dedup_by_key(|(page, _)| *page);
            // What comes before the first bookmark is a part too, or it would be lost.
            if starts.first().is_some_and(|(page, _)| *page > 0) {
                starts.insert(0, (0, "beginning"));
            }
            let ends = starts.iter().skip(1).map(|(page, _)| *page).chain([count]);
            starts
                .iter()
                .zip(ends)
                .enumerate()
                .map(|(i, ((from, title), to))| (format!("{} {title}", i + 1), (*from..to).collect()))
                .collect()
        }
    };
    match (parts.len(), ask.split_by) {
        (0, SplitBy::Bookmarks) => Err("this document has no bookmarks to split at.".into()),
        (0, _) => Err("which pages go in each file? For example 1-3; 4-6".into()),
        (1, SplitBy::Every | SplitBy::Bookmarks) => Err("that would be one file, the same as this one.".into()),
        _ => Ok(parts),
    }
}

impl PagifyApp {
    pub(crate) fn open_page_tool(&mut self, tool: PageTool) {
        if self.tab().doc.is_none() {
            self.say_error("nothing open.");
            return;
        }
        let here = self.tab().view_state.page + 1;
        let count = self.tab().doc.as_ref().map_or(1, |d| d.page_count);
        let selected = &self.tab().organize.organize_selected;
        let pages = if !selected.is_empty() {
            compact_page_spec(selected)
        } else if matches!(tool, PageTool::Crop | PageTool::Replace | PageTool::Delete | PageTool::Move) {
            here.to_string()
        } else {
            "all".into()
        };
        let (first, last) = (selected.iter().min().map_or(here, |p| p + 1), selected.iter().max().map_or(here, |p| p + 1));
        let mut ask = PageAsk::new(tool, pages);
        // Two pages picked are the two to swap; one is swapped with the next.
        (ask.one, ask.other) = match tool {
            PageTool::Swap if first != last => (first, last),
            PageTool::Swap => (first, if first < count { first + 1 } else { first.max(2) - 1 }),
            PageTool::Move => (first, count),
            _ => (first, last),
        };
        if let (PageTool::Insert, Some((w, h))) = (tool, self.tab().doc.as_ref().and_then(|d| d.strip.size_of(last - 1))) {
            ask.paper = BlankPaper { paper: None, custom_mm: (w * MM, h * MM), ..ask.paper };
        }
        self.tab_mut().panels.page_ask = Some(ask);
    }

    /// Why these pages cannot be cropped or resized: something on them is kept by
    /// its place on the sheet, and would not go with what it covers.
    pub(crate) fn fixed_on(&self, pages: &[usize]) -> Option<String> {
        let session = &self.tab().doc.as_ref()?.session;
        let locked: Vec<usize> = pages.iter().copied().filter(|p| !session.locked_items_on(*p).is_empty()).collect();
        if locked.is_empty() {
            return self.drawn_on(pages);
        }
        Some(format!("page {} has something locked on it. Unlock it first.", compact_page_spec(&locked)))
    }

    /// Why these pages have to stay as they are, when shapes drawn since the last
    /// save are on them: those are kept by page number and place.
    pub(crate) fn drawn_on(&self, pages: &[usize]) -> Option<String> {
        let drawn: Vec<usize> = self.tab().markup.marked_pages().into_iter().filter(|p| pages.contains(p)).collect();
        (!drawn.is_empty()).then(|| {
            format!(
                "page {} has shapes drawn on it that would not move with the page. Flatten makes them part of it first.",
                compact_page_spec(&drawn)
            )
        })
    }

    /// The area dragged for a crop, back in the window as margins.
    pub(crate) fn crop_area_drawn(&mut self, page: usize, a: AppPoint, b: AppPoint) -> Result<String, String> {
        let area = crate::area_between(a, b).ok_or("crop: that area has no size.")?;
        let (w, h) = self.tab().doc.as_ref().and_then(|d| d.strip.size_of(page)).ok_or("nothing open.")?;
        let mut ask = PageAsk::new(PageTool::Crop, (page + 1).to_string());
        ask.margins_mm = [area.left, area.top, w - area.right, h - area.bottom].map(|n| n.max(0.0) * MM);
        self.tab_mut().panels.page_ask = Some(ask);
        Ok("crop: check the margins and the pages, then Crop.".into())
    }

    /// Files whose pages go in, once they are known to be PDFs.
    pub(crate) fn take_files(&mut self, paths: &[PathBuf]) {
        for path in paths {
            let source = Session::open(path).map_err(|e| e.to_string()).and_then(|s| Source::new(s, None));
            self.take_source(source.map_err(|e| format!("{} could not be opened: {e}", name_of(path))));
        }
    }

    /// A document whose pages go in. Insert adds it to those it has; Replace takes one.
    pub(crate) fn take_source(&mut self, source: Result<Source, String>) {
        let Some(ask) = &mut self.tab_mut().panels.page_ask else { return };
        match source {
            Ok(source) => {
                if ask.tool != PageTool::Insert {
                    ask.sources.clear();
                }
                ask.sources.push(source);
            }
            Err(why) => ask.problem = Some(why),
        }
    }

    /// Whether the window up now asks which PDF pages come from.
    pub(crate) fn asks_for_a_pdf(&self) -> bool {
        self.tab().panels.page_ask.as_ref().is_some_and(|ask| matches!(ask.tool, PageTool::Insert | PageTool::Replace))
    }

    /// The other PDFs open in Pagify: this window's tabs, then the other windows'.
    fn other_open_pdfs(&self) -> Vec<OpenPdf> {
        let here = self.tabs.iter().enumerate().filter(|(i, _)| *i != self.active_tab).filter_map(|(_, tab)| OpenPdf::of(tab));
        here.chain(self.hub_state.win.elsewhere.iter().cloned()).collect()
    }

    /// Take the open PDF that was picked. One in another window is the hub's to hand over.
    pub(crate) fn take_open(&mut self, id: u64) {
        match self.tabs.iter().find(|tab| OpenPdf::of(tab).is_some_and(|open| open.id == id)).map(Source::of_tab) {
            Some(source) => self.take_source(source),
            None => self.hub_state.win.wanted = Some(id),
        }
    }

    /// What the button does: the change itself, or the export still to be given a place.
    pub(crate) fn run_page_tool(&mut self, ask: &PageAsk) -> Result<Option<Export>, String> {
        let session = self.tab().doc.as_ref().map(|d| d.session.clone()).ok_or("nothing open.")?;
        let count = self.tab().doc.as_ref().map_or(0, |d| d.page_count);
        if ask.tool == PageTool::Split {
            let bookmarks = session.bookmarks().unwrap_or_default();
            return parts(ask, count, &bookmarks).map(|p| Some(Export::Split(p)));
        }
        match ask.tool {
            PageTool::Swap => {
                let order = pagify_shell::organize::order_for_swap(count, ask.one, ask.other)?;
                return self.reorder(order, &format!("pages {} and {} swapped.", ask.one, ask.other)).map(|()| None);
            }
            PageTool::Insert => {
                let at = ask.place(count)?;
                if ask.blank {
                    return self.insert_blanks(at, ask.paper.size_pt(), ask.how_many).map(|()| None);
                }
                if ask.sources.is_empty() {
                    return Err("Choose the files the new pages come from.".into());
                }
                let sources = ask.sources.iter().map(|s| Ok((s.session.clone(), s.chosen()?))).collect::<Result<Vec<_>, String>>()?;
                return self.import_these(&sources, at).map(|()| None);
            }
            _ => {}
        }
        let pages = parse_range(&ask.pages, count)?;
        match ask.tool {
            PageTool::Delete => self.delete_these(&pages)?,
            PageTool::Move => {
                let order = pagify_shell::organize::order_for_move(count, &pages, ask.place(count)?)?;
                self.reorder(order, &format!("page {} moved.", compact_page_spec(&pages)))?;
            }
            PageTool::Crop => {
                if ask.margins_mm.iter().all(|m| *m <= 0.0) {
                    return Err("How much comes off each side? Or drag an area.".into());
                }
                if let Some(why) = self.fixed_on(&pages) {
                    return Err(why);
                }
                self.crop_pages(&ask.pages, ask.margins_mm.map(|m| m / MM));
            }
            PageTool::Resize => {
                if let Some(why) = self.fixed_on(&pages) {
                    return Err(why);
                }
                let (w, h) = ask.paper.size_pt();
                self.resize_pages(&ask.pages, w, h);
            }
            PageTool::Replace => {
                let source = ask.sources.first().ok_or("Choose the file the new pages come from.")?;
                let with = source.chosen()?;
                // Drawn shapes are kept by page number: those on a page that goes, or
                // on one that gets another number, would land on the wrong page.
                let from = if with.len() == pages.len() { pages.clone() } else { (pages[0]..count).collect() };
                if let Some(why) = self.drawn_on(&from) {
                    return Err(why);
                }
                let total = session.replace_from(&pages, &source.session, &with).map_err(|e| e.to_string())?;
                self.after_page_change(format!(
                    "page {} replaced with {} from {}; {total} in all.",
                    compact_page_spec(&pages),
                    with.len(),
                    source.name()
                ));
            }
            PageTool::ToImage => return Ok(Some(Export::ToImage { pages, dpi: ask.dpi, jpeg: ask.jpeg })),
            PageTool::ExportImages => return Ok(Some(Export::Images { pages, smallest: ask.smallest })),
            PageTool::ToHtml => return Ok(Some(Export::Html(pages))),
            PageTool::ToText => return Ok(Some(Export::Text(pages))),
            PageTool::ToOffice => return Ok(Some(Export::Office { pages, to: ask.office, read: ask.read_scans })),
            PageTool::Split | PageTool::Swap | PageTool::Insert => unreachable!("answered above"),
        }
        Ok(None)
    }

    /// Ask the system where an export goes.
    fn pick_export_place(&self, what: &Export) -> Option<PathBuf> {
        let current = self.tab().doc.as_ref()?.session.path();
        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = current.parent() {
            dialog = dialog.set_directory(dir);
        }
        if what.wants_folder() {
            return dialog.set_title("Folder to write the files to").pick_folder();
        }
        let (kind, ext) = match what {
            Export::Html(_) => ("Web page", "html"),
            Export::Office { to, .. } => (
                match to {
                    For::Word | For::WordAsPage => "Word document",
                    For::Excel => "Excel workbook",
                    For::Slides => "PowerPoint presentation",
                },
                to.extension(),
            ),
            _ => ("Text", "txt"),
        };
        let stem = current.file_stem().map_or("document".into(), |s| s.to_string_lossy().into_owned());
        let mut path = dialog.set_title("Export to").add_filter(kind, &[ext]).set_file_name(format!("{stem}.{ext}")).save_file()?;
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        Some(path)
    }

    pub(crate) fn draw_page_tool(&mut self, ctx: &egui::Context) {
        let Some(mut ask) = self.tab().panels.page_ask.clone() else { return };
        let Some(count) = self.tab().doc.as_ref().map(|d| d.page_count) else { return };
        let (mut go, mut cancel, mut drag, mut pick) = (false, false, false, None);
        let open = if self.asks_for_a_pdf() { self.other_open_pdfs() } else { Vec::new() };
        let current = self.tab().view_state.page;
        egui::Modal::new(self.panel_id("page-tool")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading(ask.heading());
            ui.add_space(8.0);
            if !matches!(ask.tool, PageTool::Split | PageTool::Swap | PageTool::Insert) {
                ui.horizontal(|ui| {
                    let label = ui.label("Pages:");
                    ui.add(egui::TextEdit::singleline(&mut ask.pages).desired_width(150.0).hint_text("e.g. 1-3,7")).labelled_by(label.id);
                    if ui.small_button("This page").clicked() {
                        ask.pages = (current + 1).to_string();
                    }
                    if ui.small_button("All pages").clicked() {
                        ask.pages = "all".into();
                    }
                    ui.weak(format!("of {count}"));
                });
                ui.add_space(8.0);
            }
            match ask.tool {
                PageTool::Crop => {
                    egui::Grid::new("crop-margins").num_columns(4).show(ui, |ui| {
                        for (i, side) in ["Left", "Top", "Right", "Bottom"].into_iter().enumerate() {
                            ui.label(side);
                            ui.add(egui::DragValue::new(&mut ask.margins_mm[i]).range(0.0..=5000.0).speed(0.5).max_decimals(1).suffix(" mm"));
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
                    drag = ui.button("Drag an area on the page").clicked();
                    ui.weak("What is cropped off is hidden, not removed from the file.");
                }
                PageTool::Resize => {
                    paper_row(ui, &mut ask.paper);
                    ui.weak("The content is scaled to fit and centred. A measuring scale is kept right.");
                }
                PageTool::Replace => pick = source_rows(ui, &mut ask, &open),
                PageTool::Delete => {
                    ui.weak("Undo brings them back.");
                }
                PageTool::Move => place_row(ui, &mut ask, count),
                PageTool::Swap => {
                    ui.horizontal(|ui| {
                        ui.label("Page");
                        ui.add(egui::DragValue::new(&mut ask.one).range(1..=count));
                        ui.label("changes places with page");
                        ui.add(egui::DragValue::new(&mut ask.other).range(1..=count));
                        ui.weak(format!("of {count}"));
                    });
                }
                PageTool::Insert => {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut ask.blank, true, "Blank pages");
                        ui.selectable_value(&mut ask.blank, false, "From other PDFs");
                    });
                    ui.add_space(6.0);
                    if ask.blank {
                        ui.horizontal(|ui| {
                            ui.label("How many:");
                            ui.add(egui::DragValue::new(&mut ask.how_many).range(1..=500));
                        });
                        paper_row(ui, &mut ask.paper);
                    } else {
                        pick = source_rows(ui, &mut ask, &open);
                    }
                    ui.add_space(6.0);
                    place_row(ui, &mut ask, count);
                }
                PageTool::Split => {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut ask.split_by, SplitBy::Every, "Every");
                        ui.add(egui::DragValue::new(&mut ask.every).range(1..=count.max(1)));
                        ui.label(if ask.every == 1 { "page" } else { "pages" });
                    });
                    ui.radio_value(&mut ask.split_by, SplitBy::Bookmarks, "At each top-level bookmark");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut ask.split_by, SplitBy::Ranges, "These pages:");
                        let field = ui.add(egui::TextEdit::singleline(&mut ask.ranges).desired_width(200.0).hint_text("1-3; 4-6; 7,9"));
                        if field.has_focus() {
                            ask.split_by = SplitBy::Ranges;
                        }
                    });
                    ui.weak("Each part becomes a file of its own. This document does not change.");
                }
                PageTool::ToImage => {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut ask.jpeg, false, "PNG");
                        ui.selectable_value(&mut ask.jpeg, true, "JPEG");
                        ui.separator();
                        for dpi in [72, 150, 300, 600] {
                            ui.selectable_value(&mut ask.dpi, dpi, dpi.to_string());
                        }
                        ui.label("dpi");
                    });
                }
                PageTool::ExportImages => {
                    ui.horizontal(|ui| {
                        ui.label("Leave out pictures smaller than");
                        ui.add(egui::DragValue::new(&mut ask.smallest).range(1..=10_000).suffix(" px"));
                    });
                }
                PageTool::ToHtml => {
                    ui.weak("One file that looks like the pages. Its words can be selected and searched.");
                }
                PageTool::ToText => {
                    ui.weak("The words only, in one .txt file.");
                }
                PageTool::ToOffice => {
                    let word = matches!(ask.office, For::Word | For::WordAsPage);
                    ui.horizontal(|ui| {
                        if ui.selectable_label(word, "Word").clicked() && !word {
                            ask.office = For::Word;
                        }
                        ui.selectable_value(&mut ask.office, For::Excel, "Excel");
                        ui.selectable_value(&mut ask.office, For::Slides, "PowerPoint");
                    });
                    ui.add_space(6.0);
                    if word {
                        ui.radio_value(&mut ask.office, For::Word, "Easy to edit: text and tables that flow");
                        ui.radio_value(&mut ask.office, For::WordAsPage, "Same look: every text where it is on the page");
                    }
                    if matches!(ask.office, For::Word | For::Excel) {
                        ui.checkbox(&mut ask.read_scans, "Read the words on scanned pages");
                    }
                    ui.add_space(6.0);
                    ui.weak(match ask.office {
                        For::Excel => "One sheet for each page, without its pictures. The PDF does not change.",
                        For::Slides => "One slide for each page. The PDF does not change.",
                        For::Word => "A page that is mostly drawing keeps its look instead. The PDF does not change.",
                        For::WordAsPage => "The PDF does not change.",
                    });
                }
            }
            if let Some(problem) = &ask.problem {
                ui.add_space(6.0);
                ui.colored_label(theme::danger(), problem);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                go = ui.button(ask.does()).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.tab_mut().panels.page_ask = None;
            return;
        }
        if drag {
            self.tab_mut().panels.page_ask = None;
            self.arm_tool(Tool::CropArea, current);
            return;
        }
        if pick.is_some() {
            ask.problem = None;
        }
        self.tab_mut().panels.page_ask = Some(ask.clone());
        if let Some(Pick::Open(id)) = pick {
            self.take_open(id);
            ctx.request_repaint();
        }
        if let Some(Pick::Files) = pick {
            let dialog = rfd::FileDialog::new().set_title("The PDF the pages come from").add_filter("PDF", &["pdf"]);
            let paths = if ask.tool == PageTool::Insert { dialog.pick_files() } else { dialog.pick_file().map(|path| vec![path]) };
            self.take_files(&paths.unwrap_or_default());
        }
        if go {
            let done = self.run_page_tool(&ask).and_then(|export| match export {
                None => Ok(true),
                // Closed without a place: the window stays, so nothing typed is lost.
                Some(what) => match self.pick_export_place(&what) {
                    None => Ok(false),
                    Some(dest) => self.start_export(what, dest).map(|()| true),
                },
            });
            match done {
                Ok(true) => {
                    self.tab_mut().panels.page_ask = None;
                    // Picked by number, and the numbers have moved on.
                    if matches!(ask.tool, PageTool::Delete | PageTool::Move | PageTool::Swap | PageTool::Insert) {
                        self.tab_mut().organize.organize_selected.clear();
                    }
                }
                Ok(false) => {}
                Err(why) => {
                    if let Some(ask) = &mut self.tab_mut().panels.page_ask {
                        ask.problem = Some(why);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "page_tools_tests.rs"]
mod tests;
