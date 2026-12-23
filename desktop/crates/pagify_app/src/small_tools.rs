//! Tools that ask one small question: Search & Highlight, Word Count,
//! Interleaving and From Clipboard.

use std::ops::Range;
use std::path::{Path, PathBuf};

use pagify_shell::verbs::SmallTool;
use pagify_shell::Session;
use pdf_core::command::Command;
use pdf_core::document::{Annotation, Color, Rect};
use pdf_core::pdf::sheets::{Item, Sheet};

use crate::os_clipboard::Outside;
use crate::{theme, PagifyApp};

/// Search & Highlight, while it is open.
#[derive(Debug, Clone, Default)]
pub(crate) struct HighlightSearch {
    pub needle: String,
    /// What the results are for.
    searched: String,
    pub hits: Vec<Hit>,
    focused: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Hit {
    page: usize,
    range: Range<usize>,
    word: String,
    /// The match with what stands round it.
    line: String,
    pub on: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Counted {
    pub pages: usize,
    pub words: usize,
    pub characters: usize,
    pub without_spaces: usize,
    pub lines: usize,
}

/// Interleaving's two files, each with its page count, and whether it runs backwards.
#[derive(Debug, Clone, Default)]
pub(crate) struct Interleave {
    pub files: [Option<(PathBuf, usize)>; 2],
    pub reversed: [bool; 2],
    problem: Option<String>,
}

/// Which page of the two files put end to end comes next, `a` pages then `b`:
/// one of each in turn, and what is left of the longer one after that.
fn turns(a: usize, b: usize, reversed: [bool; 2]) -> Vec<usize> {
    let at = |i: usize, count: usize, back: bool| if back { count - 1 - i } else { i };
    (0..a.max(b))
        .flat_map(|i| [(i < a).then(|| at(i, a, reversed[0])), (i < b).then(|| a + at(i, b, reversed[1]))])
        .flatten()
        .collect()
}

/// `text` in lines no wider than `width`; its own line breaks are kept.
fn wrap(text: &str, width: f32, wide: impl Fn(&str) -> f32) -> Vec<String> {
    let space = wide(" ");
    let mut lines = Vec::new();
    for own in text.lines() {
        let own = own.replace('\t', "    ");
        let indent = own.len() - own.trim_start().len();
        let (mut line, mut used) = (own[..indent].to_owned(), indent as f32 * space);
        let mut empty = true;
        for word in own.split_whitespace() {
            let mut word = word.to_owned();
            let mut size = wide(&word);
            if !empty && used + space + size > width {
                lines.push(std::mem::take(&mut line));
                (used, empty) = (0.0, true);
            }
            // Longer than a whole line: cut where the line ends.
            while size > width {
                let mut cut = 0;
                let mut so_far = 0.0;
                for (at, c) in word.char_indices() {
                    so_far += wide(c.encode_utf8(&mut [0; 4]));
                    if so_far > width && at > 0 {
                        break;
                    }
                    cut = at + c.len_utf8();
                }
                if cut >= word.len() {
                    break;
                }
                let rest = word.split_off(cut);
                lines.push(std::mem::replace(&mut word, rest));
                size = wide(&word);
            }
            if !empty {
                line.push(' ');
                used += space;
            }
            line.push_str(&word);
            used += size;
            empty = false;
        }
        lines.push(line);
    }
    lines
}

/// What new pages are set in: the first that has all the letters of a line.
#[derive(Debug, Clone)]
pub(crate) struct Faces(Vec<String>);

impl Faces {
    /// The face for `words`, and `words` with what nothing here can draw as `?`.
    pub(crate) fn set(&self, words: &str) -> (String, String) {
        let words: String = words.chars().filter(|c| !c.is_control()).collect();
        let covers = |face: &String| pdf_core::text::covers(face, &words);
        if let Some(face) = self.0.iter().find(|f| covers(f)) {
            return (face.clone(), words);
        }
        let face = self.0[0].clone();
        let drawn = words.chars().map(|c| if pdf_core::text::covers(&face, c.encode_utf8(&mut [0; 4])) { c } else { '?' }).collect();
        (face, drawn)
    }

    pub(crate) fn width(&self, words: &str, size: f32) -> f32 {
        let (face, words) = self.set(words);
        pdf_core::text::shape(&face, &words).map_or(words.chars().count() as f32 * 0.6, |shaped| shaped.width()) * size
    }

    /// `words` standing on `y`, from `x`.
    pub(crate) fn line(&self, x: f32, y: f32, size: f32, words: &str, color: [u8; 3]) -> Item {
        let (face, words) = self.set(words);
        Item::Words { x, y, size, face, words, color }
    }

    pub(crate) fn wrap(&self, text: &str, size: f32, width: f32) -> Vec<String> {
        // The same words come back again and again.
        let known = std::cell::RefCell::new(std::collections::HashMap::new());
        wrap(text, width, |word| *known.borrow_mut().entry(word.to_owned()).or_insert_with(|| self.width(word, size)))
    }
}

/// `text` in 12 point on pages of the usual paper, as a new file.
pub(crate) fn words_pdf(text: &str, faces: &Faces) -> Result<Vec<u8>, String> {
    const SIZE: f32 = 12.0;
    const LEADING: f32 = 16.0;
    const MARGIN: f32 = 56.0;
    let (width, height) = crate::blank_paper::BlankPaper::default().size_pt();
    let lines = faces.wrap(text, SIZE, width - 2.0 * MARGIN);
    let per_page = ((height - 2.0 * MARGIN) / LEADING) as usize;
    let sheet = |lines: &[String]| {
        let words = lines.iter().enumerate().filter(|(_, line)| !line.trim().is_empty());
        let items = words.map(|(i, line)| {
            let x = if from_the_right(line) { width - MARGIN - faces.width(line, SIZE) } else { MARGIN };
            faces.line(x, MARGIN + SIZE + i as f32 * LEADING, SIZE, line, [0; 3])
        });
        Sheet { width, height, items: items.collect() }
    };
    let mut sheets: Vec<Sheet> = lines.chunks(per_page).map(sheet).collect();
    if sheets.is_empty() {
        sheets.push(sheet(&[]));
    }
    pdf_core::pdf::sheets::write(&[], &sheets).map_err(|e| e.to_string())
}

/// Whether a line reads from the right: its first letter does.
fn from_the_right(line: &str) -> bool {
    line.chars().find(|c| c.is_alphabetic()).is_some_and(|c| matches!(c, '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FEFC}'))
}

impl PagifyApp {
    pub(crate) fn small_tool(&mut self, tool: SmallTool) {
        if tool == SmallTool::KeepTool {
            self.prefs_state.keep_tool = !self.prefs_state.keep_tool;
            return self.say_info(if self.prefs_state.keep_tool {
                "keep tool: on — notes, text boxes, callouts and inserted text stay in hand after each one. Escape puts them down."
            } else {
                "keep tool: off — those are put down after each one."
            });
        }
        if self.view_tool(tool) {
            return;
        }
        match tool {
            SmallTool::Interleave => return self.ui_state.interleave = Some(Interleave::default()),
            SmallTool::FromClipboard => return self.from_clipboard(),
            SmallTool::Combine => return self.open_combine(),
            SmallTool::FromFiles => return self.from_files(),
            SmallTool::Compare => return self.open_compare(),
            SmallTool::PageMarks(on) => return self.open_page_marks(on),
            SmallTool::Form(tool) => return self.form_tool(tool),
            _ => {}
        }
        if self.tab().doc.is_none() {
            return self.say_error("nothing open.");
        }
        match tool {
            SmallTool::SearchHighlight => self.tab_mut().panels.highlight_search = Some(HighlightSearch::default()),
            _ => {
                let counted = (self.count_words(false), self.count_words(true));
                self.tab_mut().panels.word_count = counted.0.map(|whole| (whole, counted.1));
            }
        }
    }

    /// Brings back the comment tool that Keep Tool Selected holds on to, once what
    /// it opened has been answered.
    pub(crate) fn keep_tool_in_hand(&mut self) {
        let tab = self.tab();
        if tab.panels.kept_tool.is_none() || tab.panels.pending_comment.is_some() || tab.edit.new_text_box.is_some() {
            return;
        }
        let free = tab.tool.is_none() && tab.doc.is_some();
        let kept = self.tab_mut().panels.kept_tool.take();
        if let Some(kind) = kept.filter(|_| free) {
            let page = self.tab().view_state.page;
            self.arm_tool_without_saying(kind, page);
        }
    }

    // ponytail: reads every page on the spot, as Find does; move to the worker if a
    // document is met where that is felt.
    pub(crate) fn count_words(&self, selected: bool) -> Option<Counted> {
        let tab = self.tab();
        let doc = tab.doc.as_ref()?;
        let one = selected.then(|| tab.selection.text_selection.clone().map(|range| (tab.organize.selection_page, range)));
        let one = match one {
            Some(None) => return None,
            Some(Some(range)) => Some(range),
            None => None,
        };
        let pages = one.as_ref().map_or(0..doc.page_count, |(page, _)| *page..page + 1);
        let mut counted = Counted { pages: pages.len(), ..Default::default() };
        for page in pages {
            let Ok(chars) = doc.session.characters(page) else { continue };
            let range = one.as_ref().map_or(0..chars.len(), |(_, range)| range.clone());
            let text = chars.text_of(range.clone());
            counted.words += text.split_whitespace().count();
            counted.characters += text.chars().filter(|c| !c.is_control()).count();
            counted.without_spaces += text.chars().filter(|c| !c.is_control() && !c.is_whitespace()).count();
            if !text.trim().is_empty() {
                counted.lines += chars.line_rects(range).len();
            }
        }
        Some(counted)
    }

    pub(crate) fn draw_word_count(&mut self, ctx: &egui::Context) {
        let Some((whole, chosen)) = self.tab().panels.word_count else { return };
        let mut close = false;
        egui::Modal::new(self.panel_id("word-count")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading("Word Count");
            ui.add_space(8.0);
            egui::Grid::new("word-count-rows").num_columns(3).striped(true).min_col_width(90.0).show(ui, |ui| {
                ui.label("");
                ui.strong("Document");
                if chosen.is_some() {
                    ui.strong("Selection");
                }
                ui.end_row();
                let rows: [(&str, fn(&Counted) -> usize); 5] = [
                    ("Pages", |c| c.pages),
                    ("Words", |c| c.words),
                    ("Characters", |c| c.characters),
                    ("Without spaces", |c| c.without_spaces),
                    ("Lines", |c| c.lines),
                ];
                for (name, of) in rows {
                    ui.label(name);
                    ui.label(of(&whole).to_string());
                    if let Some(chosen) = &chosen {
                        ui.label(of(chosen).to_string());
                    }
                    ui.end_row();
                }
            });
            if whole.words == 0 {
                ui.weak("No text was found. A scan is a picture of its words.");
            }
            ui.add_space(12.0);
            close = ui.button("Close").clicked();
        });
        if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.tab_mut().panels.word_count = None;
        }
    }

    /// Fill `ask` with every match in the document, all ticked.
    pub(crate) fn search_to_highlight(&mut self, ask: &mut HighlightSearch) {
        ask.hits.clear();
        ask.searched = ask.needle.clone();
        if !self.search(&ask.needle) {
            return;
        }
        let Some(session) = self.tab().doc.as_ref().map(|d| d.session.clone()) else { return };
        let mut on: Option<(usize, pagify_shell::reader::Characters)> = None;
        for (page, range) in self.tab().panels.find_hits.clone() {
            if on.as_ref().is_none_or(|(held, _)| *held != page) {
                on = session.characters(page).ok().map(|chars| (page, chars));
            }
            let Some((_, chars)) = &on else { continue };
            let word = chars.text_of(range.clone());
            let round = range.start.saturating_sub(30)..(range.end + 30).min(chars.len());
            let line = chars.text_of(round).split_whitespace().collect::<Vec<_>>().join(" ");
            ask.hits.push(Hit { page, range, word, line, on: true });
        }
    }

    /// A highlight over every match ticked, as one step to undo.
    pub(crate) fn highlight_hits(&mut self, hits: &[Hit]) -> Result<usize, String> {
        let doc = self.tab_mut().doc.as_mut().ok_or("nothing open.")?;
        let mut commands = Vec::new();
        for page_hits in hits.chunk_by(|a, b| a.page == b.page) {
            let page = page_hits[0].page;
            let chars = doc.session.characters(page).map_err(|e| e.to_string())?;
            for hit in page_hits.iter().filter(|h| h.on) {
                // The page may have been edited since the search.
                if hit.range.end > chars.len() || chars.text_of(hit.range.clone()) != hit.word {
                    continue;
                }
                let rects: Vec<Rect> = chars
                    .line_rects(hit.range.clone())
                    .into_iter()
                    .map(|r| Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom })
                    .collect();
                if !rects.is_empty() {
                    let color = Color { r: 255, g: 224, b: 102, a: 128 };
                    commands.push(Command::AddAnnotation { page_index: page, annotation: Annotation::Highlight { rects, color } });
                }
            }
        }
        let count = commands.len();
        if count == 0 {
            return Err("nothing to highlight. If the page has changed, search again.".into());
        }
        doc.session.execute(Command::Batch { commands }).map_err(|e| e.to_string())?;
        doc.rendered_is_stale();
        Ok(count)
    }

    pub(crate) fn draw_highlight_search(&mut self, ctx: &egui::Context) {
        let Some(mut ask) = self.tab_mut().panels.highlight_search.take() else { return };
        let (mut open, mut look, mut mark, mut show) = (true, false, false, None);
        egui::Window::new("Search & Highlight")
            .id(self.panel_id("search-highlight"))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_pos(egui::pos2(80.0, 80.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.horizontal(|ui| {
                    let field = ui.add(egui::TextEdit::singleline(&mut ask.needle).desired_width(290.0).hint_text("Words to look for"));
                    if !std::mem::replace(&mut ask.focused, true) {
                        field.request_focus();
                    }
                    look |= field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    look |= ui.button("Search").clicked();
                });
                if ask.searched.is_empty() {
                    return;
                }
                if ask.hits.is_empty() {
                    ui.weak("No matches.");
                    return;
                }
                let on = ask.hits.iter().filter(|h| h.on).count();
                ui.horizontal(|ui| {
                    let mut all = on == ask.hits.len();
                    if ui.checkbox(&mut all, "Check all").changed() {
                        ask.hits.iter_mut().for_each(|h| h.on = all);
                    }
                    ui.weak(format!("{} found", ask.hits.len()));
                });
                ui.separator();
                let height = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show_rows(ui, height, ask.hits.len(), |ui, rows| {
                    for i in rows {
                        ui.horizontal(|ui| {
                            let hit = &mut ask.hits[i];
                            ui.checkbox(&mut hit.on, format!("p. {}", hit.page + 1));
                            let line = egui::Label::new(&hit.line).truncate().sense(egui::Sense::click());
                            if ui.add(line).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                show = Some(i);
                            }
                        });
                    }
                });
                ui.separator();
                mark = ui.add_enabled(on > 0, egui::Button::new(format!("Highlight {on}"))).clicked();
            });
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return self.clear_find_highlight();
        }
        if look && !ask.needle.trim().is_empty() {
            self.search_to_highlight(&mut ask);
        }
        if let Some(i) = show {
            // Another search may have replaced the matches since.
            if self.tab().panels.find_needle != ask.searched || self.tab().panels.find_hits.len() != ask.hits.len() {
                self.search(&ask.searched);
            }
            self.go_to_hit(i);
        }
        if mark {
            match self.highlight_hits(&ask.hits) {
                Ok(count) => {
                    self.clear_find_highlight();
                    return self.say_info(format!("{count} highlighted — `undo` takes them off together."));
                }
                Err(e) => self.say_error(e),
            }
        }
        self.tab_mut().panels.highlight_search = Some(ask);
    }

    /// The two files' pages in turn, written to `dest`.
    pub(crate) fn interleave_to(&self, ask: &Interleave, dest: &Path) -> Result<(), String> {
        let [Some((first, a)), Some((second, b))] = &ask.files else { return Err("Choose both files.".into()) };
        self.not_open(dest)?;
        // Built in a file of its own, so neither of the two is touched.
        let work = std::env::temp_dir().join(format!("pagify-interleave-{}.pdf", std::process::id()));
        let build = || -> pdf_core::error::Result<()> {
            Session::write_blank(&work, (612.0, 792.0))?;
            let session = Session::open(&work)?;
            session.import_from(first, &(0..*a).collect::<Vec<_>>(), 1)?;
            session.import_from(second, &(0..*b).collect::<Vec<_>>(), 1 + a)?;
            session.execute(Command::DeletePage { index: 0 })?;
            let mut order = vec![0; a + b];
            for (place, page) in turns(*a, *b, ask.reversed).into_iter().enumerate() {
                order[page] = place;
            }
            session.execute(Command::ReorderPages { order })?;
            session.save_to(dest, false)
        };
        let done = build().map_err(|e| e.to_string());
        let _ = std::fs::remove_file(&work);
        done
    }

    pub(crate) fn draw_interleave(&mut self, ctx: &egui::Context) {
        let Some(mut ask) = self.ui_state.interleave.take() else { return };
        let (mut go, mut cancel, mut choose) = (false, false, None);
        egui::Modal::new(egui::Id::new("interleave")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Interleaving");
            ui.label("Joins two files into a new one, taking a page from each in turn. For a stack scanned one side at a time.");
            ui.add_space(8.0);
            for (i, name) in ["Odd pages", "Even pages"].into_iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{name}:"));
                    if ui.button("Choose file\u{2026}").clicked() {
                        choose = Some(i);
                    }
                    if let Some((path, pages)) = &ask.files[i] {
                        ui.add(egui::Label::new(format!("{} ({pages} pages)", path.file_name().unwrap_or_default().to_string_lossy())).truncate());
                    }
                });
                ui.checkbox(&mut ask.reversed[i], "Last page first");
                ui.add_space(6.0);
            }
            if ui.button("Swap the two files").clicked() {
                ask.files.swap(0, 1);
                ask.reversed.swap(0, 1);
            }
            if let Some(problem) = &ask.problem {
                ui.colored_label(theme::danger(), problem);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                go = ui.add_enabled(ask.files.iter().all(Option::is_some), egui::Button::new("Save as\u{2026}")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        if let Some(i) = choose {
            if let Some(path) = rfd::FileDialog::new().set_title("Pages to interleave").add_filter("PDF", &["pdf"]).pick_file() {
                match Session::open(&path).and_then(|s| s.page_count()) {
                    Ok(count) => (ask.files[i], ask.problem) = (Some((path, count)), None),
                    Err(e) => ask.problem = Some(format!("That file could not be opened: {e}")),
                }
            }
        }
        if go {
            if let Some(dest) = self.ask_new_pdf("Save the joined file", "Interleaved.pdf") {
                match self.interleave_to(&ask, &dest) {
                    Ok(()) => return self.open(&dest.to_string_lossy()),
                    Err(e) => ask.problem = Some(e),
                }
            }
        }
        self.ui_state.interleave = Some(ask);
    }

    /// Where a new PDF goes.
    pub(crate) fn ask_new_pdf(&self, title: &str, name: &str) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new().set_title(title).add_filter("PDF", &["pdf"]);
        if let Some(dir) = self.tab().doc.as_ref().and_then(|d| d.session.path().parent().map(Path::to_path_buf)) {
            dialog = dialog.set_directory(dir);
        }
        dialog.set_file_name(name).save_file()
    }

    fn from_clipboard(&mut self) {
        let Some(what) = (self.clipboard_state.read_outside)() else {
            return self.say_error("there are no words and no picture on the clipboard. Copy some first.");
        };
        match self.ask_new_pdf("New PDF from the clipboard", "Clipboard.pdf") {
            Some(dest) => {
                if let Err(e) = self.clipboard_to(what, &dest) {
                    self.say_error(format!("from clipboard: {e}"));
                }
            }
            None => self.say_info("nothing chosen."),
        }
    }

    /// `what` as a new PDF at `dest`, open in a tab: a picture on a page its own
    /// size, words on as many pages as they need.
    pub(crate) fn clipboard_to(&mut self, what: Outside, dest: &Path) -> Result<(), String> {
        self.outside_to(what, dest)?;
        self.open(&dest.to_string_lossy());
        Ok(())
    }

    fn outside_to(&mut self, what: Outside, dest: &Path) -> Result<(), String> {
        self.not_open(dest)?;
        let p = match what {
            Outside::Text(text) => {
                let pdf = words_pdf(&text, &self.faces())?;
                return std::fs::write(dest, pdf).map_err(|e| format!("{} could not be written: {e}", dest.display()));
            }
            Outside::Picture(p) => p,
        };
        // 96 dots to the inch, within what a page can be.
        let (w, h) = (p.width as f32 * 0.75, p.height as f32 * 0.75);
        let sides = pagify_shell::verbs::PAGE_SIDE_PT;
        let k = (sides.end() / w.max(h)).min(1.0);
        let paper = ((w * k).max(*sides.start()), (h * k).max(*sides.start()));
        let rect = Rect { left: 0.0, top: 0.0, right: paper.0, bottom: paper.1 };
        let mut swapped = Vec::new();
        let middle = crate::AppPoint::new(paper.0 as f64 / 2.0, paper.1 as f64 / 2.0);
        let content = crate::ObjectClipboard::Image { rgba: p.rgba, width: p.width, height: p.height, rect };
        let commands = self.paste_commands(0, middle, content, &mut swapped)?;
        Session::write_blank(dest, paper).map_err(|e| e.to_string())?;
        // Written before it is opened, so the tab starts with nothing unsaved.
        let session = Session::open(dest).map_err(|e| e.to_string())?;
        session.execute(Command::Batch { commands }).map_err(|e| e.to_string())?;
        session.save_to(dest, false).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) fn faces(&mut self) -> Faces {
        let usual = self.default_box_face();
        Faces(std::iter::once(usual).chain(self.writing_faces()).collect())
    }
}

#[cfg(test)]
#[path = "small_tools_tests.rs"]
mod tests;
