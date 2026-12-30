//! The Review tab: every comment of the document in one list beside the page, whoever
//! made it, to find, answer, check off and take away. Read by `pdf_core::pdf::review` from the
//! file as it stands, so what other programs write is listed too.

use crate::{enter_applies, PagifyApp, NEW_LINE};
use pagify_shell::verbs::{PageTarget, Review};
use pdf_core::command::Command;
use pdf_core::pdf::review::{Answer, Comment, Status};
use std::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Sort {
    #[default]
    Page,
    Kind,
    Author,
    Date,
    Status,
    Checked,
    Colour,
}

const SORTS: [(Sort, &str); 7] = [
    (Sort::Page, "Page"),
    (Sort::Kind, "Type"),
    (Sort::Author, "Author"),
    (Sort::Date, "Newest"),
    (Sort::Status, "Status"),
    (Sort::Checked, "Check mark"),
    (Sort::Colour, "Colour"),
];

/// How tall a button and a drop-down are.
const TALL: f32 = 27.0;

/// Words being typed for the comment picked.
#[derive(Debug, Clone)]
pub(crate) struct Typing {
    /// Where the mark that is answered or reworded is.
    page: usize,
    index: usize,
    /// New words for it, not an answer to it.
    edits: bool,
    pub(crate) words: String,
    focused: bool,
}

type Reading = mpsc::Receiver<Result<Vec<Comment>, String>>;

#[derive(Default)]
pub(crate) struct CommentsPanel {
    pub(crate) list: Vec<Comment>,
    /// The document's own count when `list` was read.
    read_at: Option<u64>,
    reading: Option<(u64, Reading)>,
    problem: Option<String>,
    pub(crate) search: String,
    pub(crate) kind: Option<String>,
    pub(crate) author: Option<String>,
    pub(crate) status: Option<Status>,
    pub(crate) checked: Option<bool>,
    pub(crate) sort: Sort,
    /// The comment picked: its page, and its place in that page's list.
    pub(crate) picked: Option<(usize, usize)>,
    /// Picked since the list was last drawn, so it is brought into view.
    show: bool,
    pub(crate) typing: Option<Typing>,
    /// The comment to answer, once the list is read.
    reply_to: Option<(usize, usize)>,
}

impl CommentsPanel {
    /// What the filters let through, in order, as places in `list`.
    pub(crate) fn shown(&self) -> Vec<usize> {
        let needle = self.search.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&needle);
        let wanted = |c: &Comment| {
            (needle.is_empty() || has(&c.text) || has(&c.author) || c.replies.iter().any(|r| has(&r.text) || has(&r.author)))
                && self.kind.as_ref().is_none_or(|k| *k == c.kind)
                && self.author.as_ref().is_none_or(|a| *a == c.author)
                && self.status.is_none_or(|s| s == c.status())
                && self.checked.is_none_or(|on| on == c.checked)
        };
        let mut shown: Vec<usize> = (0..self.list.len()).filter(|n| wanted(&self.list[*n])).collect();
        // Down the page whatever else they go by.
        let place = |n: &usize| {
            let c = &self.list[*n];
            (c.page, c.rect[1].round() as i32, c.rect[0].round() as i32)
        };
        shown.sort_by_key(place);
        let list = &self.list;
        match self.sort {
            Sort::Page => {}
            Sort::Kind => shown.sort_by(|a, b| list[*a].kind.cmp(&list[*b].kind)),
            Sort::Author => shown.sort_by_key(|n| list[*n].author.to_lowercase()),
            Sort::Date => shown.sort_by_key(|n| std::cmp::Reverse(list[*n].when)),
            Sort::Status => shown.sort_by_key(|n| list[*n].status()),
            Sort::Checked => shown.sort_by_key(|n| list[*n].checked),
            Sort::Colour => shown.sort_by_key(|n| list[*n].color),
        }
        shown
    }

    /// Whether the list is the document's as it is now.
    fn is_fresh(&self, generation: u64) -> bool {
        self.reading.is_none() && self.read_at == Some(generation)
    }

    /// The comment after the one picked, or before it.
    fn step(&self, on: bool) -> Option<Act> {
        let shown = self.shown();
        let at = self.picked.and_then(|p| shown.iter().position(|n| (self.list[*n].page, self.list[*n].index) == p));
        let last = shown.len().checked_sub(1)?;
        let to = match (at, on) {
            (Some(n), true) => (n + 1).min(last),
            (Some(n), false) => n.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        let c = &self.list[shown[to]];
        Some(Act::Pick(c.page, c.index))
    }

    fn type_for(&mut self, page: usize, index: usize, edits: bool, words: &str) {
        self.typing = Some(Typing { page, index, edits, words: words.into(), focused: false });
    }

    fn at(&self, picked: (usize, usize)) -> Option<&Comment> {
        self.list.iter().find(|c| (c.page, c.index) == picked)
    }
}

/// What was asked for in the list, done once it is drawn.
enum Act {
    Pick(usize, usize),
    Answer(usize, usize, Answer),
    Reword(usize, usize, String),
    Delete(usize, usize),
}

/// Whether what it says is words of its own, and not drawn on the page.
fn rewords(kind: &str) -> bool {
    !matches!(kind, "Text Box" | "Callout" | "Typewriter" | "Stamp") && !kind.contains("Measurement")
}

/// A moment as this person's clock shows it.
pub(crate) fn shown_date(when: i64) -> String {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
        // Tenths of a microsecond since 1601.
        let ticks = when.saturating_add(11_644_473_600).max(0) as u64 * 10_000_000;
        let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let (mut utc, mut here) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        // Safety: each only fills in what it is given.
        let read = unsafe {
            FileTimeToSystemTime(&file, &mut utc).is_ok() && SystemTimeToTzSpecificLocalTime(None, &utc, &mut here).is_ok()
        };
        if read {
            return format!("{:04}-{:02}-{:02} {:02}:{:02}", here.wYear, here.wMonth, here.wDay, here.wHour, here.wMinute);
        }
    }
    #[cfg(target_os = "linux")]
    if let Some((year, month, day, hour, minute)) = crate::linux_time::local(when) {
        return format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}");
    }
    let _ = when;
    String::new()
}

fn choice<T: PartialEq + Clone>(ui: &mut egui::Ui, id: &str, all: &str, now: &mut Option<T>, of: Vec<(T, String)>) {
    let said = now.as_ref().and_then(|n| of.iter().find(|(v, _)| v == n)).map_or(all, |(_, name)| name.as_str()).to_owned();
    egui::ComboBox::from_id_salt(id).width(96.0).selected_text(said).show_ui(ui, |ui| {
        ui.selectable_value(now, None, all);
        for (value, name) in of {
            ui.selectable_value(now, Some(value), name);
        }
    });
}

impl PagifyApp {
    fn reviewing(&self) -> bool {
        self.tab().ribbon == crate::Tab::Review && self.tab().doc.is_some()
    }

    /// A button of the Review tab, or its command from anywhere, which shows the tab.
    pub(crate) fn review(&mut self, what: Option<Review>) {
        if self.tab().doc.is_none() {
            return self.say_error("nothing open.");
        }
        self.tab_mut().ribbon = crate::Tab::Review;
        let Some(what) = what else { return };
        let mut panel = self.tab_mut().panels.comments.take().unwrap_or_default();
        let done = self.review_picked(&mut panel, what);
        self.tab_mut().panels.comments = Some(panel);
        match done {
            Err(e) => self.say_error(e),
            Ok(Some(said)) => self.say_info(said),
            Ok(None) => {}
        }
    }

    fn review_picked(&mut self, panel: &mut CommentsPanel, what: Review) -> Result<Option<String>, String> {
        if !panel.is_fresh(self.undo_generation()) {
            return Err("the comments are still being read — try again in a moment.".into());
        }
        if let Review::Next | Review::Previous = what {
            let act = panel.step(what == Review::Next).ok_or("there is no comment to show.")?;
            return self.act_on_comment(panel, act);
        }
        let c = panel.picked.and_then(|p| panel.at(p)).cloned().ok_or("pick a comment first, in the list or on the page.")?;
        let act = match what {
            Review::Reply => {
                panel.type_for(c.page, c.index, false, "");
                return Ok(None);
            }
            Review::Edit if !rewords(&c.kind) => return Err("these words are on the page — double-click them there to change them.".into()),
            Review::Edit => {
                panel.type_for(c.page, c.index, true, &c.text);
                return Ok(None);
            }
            Review::Status(s) => Act::Answer(c.page, c.index, Answer::Status(if c.status() == s { Status::None } else { s })),
            Review::Check => Act::Answer(c.page, c.index, Answer::Checked(!c.checked)),
            Review::Delete => Act::Delete(c.page, c.index),
            Review::Next | Review::Previous => return Ok(None),
        };
        self.act_on_comment(panel, act)
    }

    /// The Review tab, with the answer to this comment open to be typed.
    pub(crate) fn reply_to(&mut self, comment: (usize, usize)) {
        let tab = self.tab_mut();
        tab.ribbon = crate::Tab::Review;
        tab.panels.comments.get_or_insert_default().reply_to = Some(comment);
    }

    /// Whether the comment picked is what this button of the Review tab makes it.
    pub(crate) fn comment_is(&self, command: &str) -> bool {
        let Some(what) = command.strip_prefix("comments ") else { return false };
        let picked = self.tab().panels.comments.as_ref().and_then(|p| p.at(p.picked?));
        picked.is_some_and(|c| match what {
            "accept" => c.status() == Status::Accepted,
            "reject" => c.status() == Status::Rejected,
            "complete" => c.status() == Status::Completed,
            "check" => c.checked,
            _ => false,
        })
    }

    /// The comment picked on the page, picked in the list too.
    pub(crate) fn show_picked_in_list(&mut self) {
        if self.tab().panels.comments.is_none() {
            return;
        }
        let picked = self.selected_comment().map(|(page, marks, n)| (page, marks[n].index));
        if let Some(panel) = &mut self.tab_mut().panels.comments {
            (panel.picked, panel.show) = (picked, true);
        }
    }

    /// Read the list again once the document has changed.
    // ponytail: each change writes the whole document out in memory to be read; keep
    // the list in step by hand if the wait is ever felt on a very large file.
    fn refresh_comments(&mut self, ctx: &egui::Context, panel: &mut CommentsPanel) {
        let now = self.undo_generation();
        if let Some((of, reading)) = &panel.reading {
            let read = match reading.try_recv() {
                Ok(read) => read,
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => Err("the comments could not be read.".into()),
            };
            panel.read_at = Some(*of);
            panel.reading = None;
            match read {
                Ok(mut list) => {
                    if let Some(doc) = &self.tab().doc {
                        doc.session.place_comments(&mut list);
                    }
                    (panel.list, panel.problem) = (list, None);
                    panel.picked = panel.picked.filter(|p| panel.list.iter().any(|c| (c.page, c.index) == *p));
                    // It may have grown by an answer.
                    panel.show = true;
                }
                Err(e) => panel.problem = Some(e),
            }
        }
        if panel.read_at == Some(now) {
            if let Some((page, index)) = panel.reply_to.take() {
                if panel.at((page, index)).is_some() {
                    (panel.picked, panel.show) = (Some((page, index)), true);
                    panel.type_for(page, index, false, "");
                } else {
                    self.say_error("that comment is not in the list, so it cannot be answered.");
                }
            }
            return;
        }
        let Some(doc) = &self.tab().doc else { return };
        // Written out and read away from the window, which a large file would stop.
        let session = doc.session.clone();
        let (tx, reading) = mpsc::channel();
        let ctx = ctx.clone();
        let read = move || {
            let read = session.plain_bytes().and_then(pdf_core::pdf::review::read).map_err(|e| e.to_string());
            let _ = tx.send(read);
            ctx.request_repaint();
        };
        if cfg!(test) {
            read();
        } else {
            std::thread::spawn(read);
        }
        panel.reading = Some((now, reading));
    }

    pub(crate) fn draw_comments(&mut self, ui: &mut egui::Ui) {
        if !self.reviewing() {
            return;
        }
        // Kept while another tab is up, with what was being typed.
        let mut panel = self.tab_mut().panels.comments.take().unwrap_or_default();
        self.refresh_comments(ui.ctx(), &mut panel);
        // Places in the list are the document's as it was read: nothing is done by
        // them once it has changed.
        let fresh = panel.is_fresh(self.undo_generation());
        let mut act = None;
        let mut author = self.prefs_state.comments.author.clone();
        let widest = (ui.ctx().content_rect().width() * 0.5).clamp(340.0, 720.0);
        egui::Panel::right(self.panel_id("comments-panel"))
            .resizable(true)
            .default_size(380.0)
            .size_range(340.0..=widest)
            .frame(egui::Frame::new().fill(crate::theme::paper()).inner_margin(egui::Margin::symmetric(12, 10)))
            .show(ui, |ui| {
                act = panel_rows(ui, &mut panel, &mut author, fresh);
            });
        if author != self.prefs_state.comments.author {
            self.prefs_state.comments.author = author;
            self.prefs_state.comments.keep();
        }
        let done = act.map(|act| self.act_on_comment(&mut panel, act));
        match done {
            Some(Err(e)) => self.say_error(e),
            Some(Ok(Some(said))) => self.say_info(said),
            _ => {}
        }
        self.tab_mut().panels.comments = Some(panel);
    }

    fn act_on_comment(&mut self, panel: &mut CommentsPanel, act: Act) -> Result<Option<String>, String> {
        let said = match act {
            Act::Pick(page, index) => {
                panel.typing = panel.typing.take().filter(|t| (t.page, t.index) == (page, index));
                (panel.picked, panel.show) = (Some((page, index)), true);
                self.show_comment(page, index, panel.at((page, index)).map(|c| c.rect));
                return Ok(None);
            }
            Act::Answer(page_index, index, answer) => {
                let said = match &answer {
                    Answer::Words(_) => "reply added — `undo` takes it off.".to_owned(),
                    Answer::Status(status) => format!("status set to {} — `undo` puts back what it was.", status.name()),
                    Answer::Checked(true) => "checked.".into(),
                    Answer::Checked(false) => "unchecked.".into(),
                };
                self.change_comment(Command::AnswerComment { page_index, index, answer })?;
                said
            }
            Act::Reword(page_index, index, text) => {
                self.change_comment(Command::RewordComment { page_index, index, text })?;
                "comment changed — `undo` puts the old words back.".into()
            }
            Act::Delete(page_index, index) => {
                self.delete_listed(page_index, index)?;
                panel.typing = None;
                "comment removed — `undo` puts it back.".into()
            }
        };
        Ok(Some(said))
    }

    fn change_comment(&mut self, command: Command) -> Result<(), String> {
        let doc = self.tab_mut().doc.as_mut().ok_or("nothing open.")?;
        doc.session.execute(command).map_err(|e| e.to_string())?;
        doc.rendered_is_stale();
        self.tab_mut().selection.comment_selected = None;
        Ok(())
    }

    fn delete_listed(&mut self, page: usize, index: usize) -> Result<(), String> {
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        let marks = doc.session.annotations(page).map_err(|e| e.to_string())?;
        // The light way where the engine can put the mark back itself: it works on a
        // signed document, and its undo holds only the mark.
        let commands = match marks.iter().position(|m| m.index == index) {
            Some(n) => crate::commenting::with_partner(&marks, n)
                .into_iter()
                .map(|index| Command::RemoveAnnotation { page_index: page, index })
                .collect(),
            None => vec![Command::DropComment { page_index: page, index }],
        };
        self.change_comment(Command::Batch { commands })
    }

    /// Bring a comment into view, picked if it can be.
    fn show_comment(&mut self, page: usize, index: usize, rect: Option<[f32; 4]>) {
        if self.tab().view_state.page != page {
            self.go_to(PageTarget::Number(page + 1));
        }
        if let Some([left, top, right, bottom]) = rect {
            let rect = pagify_shell::reader::Rect { left, top, right, bottom };
            self.tab_mut().view_state.reveal = Some(crate::Reveal { page, rect });
        }
        let marks = self.tab().doc.as_ref().and_then(|d| d.session.annotations(page).ok()).unwrap_or_default();
        let mark = marks.into_iter().find(|m| m.index == index).map(|m| m.annotation);
        let generation = self.undo_generation();
        self.tab_mut().selection.comment_selected = mark
            .filter(|m| !crate::commenting::grips(m).is_empty())
            .map(|mark| crate::commenting::CommentSelected { page, mark, generation, drag: None });
    }

    /// The box round a comment picked in the list that cannot be picked on the page.
    pub(crate) fn listed_box(&self, page: usize) -> Option<[f32; 4]> {
        let panel = self.tab().panels.comments.as_ref().filter(|_| self.reviewing())?;
        let picked = panel.picked.filter(|p| p.0 == page && panel.read_at == Some(self.undo_generation()))?;
        panel.at(picked).map(|c| c.rect)
    }
}

fn panel_rows(ui: &mut egui::Ui, panel: &mut CommentsPanel, author: &mut String, fresh: bool) -> Option<Act> {
    let mut act = None;
    let shown = panel.shown();
    // Or a row of buttons and drop-downs goes down in steps.
    let low = std::mem::replace(&mut ui.spacing_mut().interact_size.y, TALL);
    ui.horizontal(|ui| {
        ui.strong(match (shown.len(), panel.list.len()) {
            (_, 1) => "1 comment".to_owned(),
            (n, all) if n == all => format!("{all} comments"),
            (n, all) => format!("{n} of {all} comments"),
        });
        if !fresh {
            ui.spinner();
        }
    });
    ui.horizontal(|ui| {
        ui.label("Your name");
        ui.add(egui::TextEdit::singleline(author).desired_width(f32::INFINITY).hint_text("Shown on what you add"));
    });
    ui.horizontal(|ui| {
        ui.label("Search");
        ui.add(egui::TextEdit::singleline(&mut panel.search).desired_width(f32::INFINITY).hint_text("Words or a name"));
    });
    let every = |of: fn(&Comment) -> &String| {
        let mut all: Vec<String> = panel.list.iter().map(|c| of(c).clone()).collect();
        all.sort();
        all.dedup();
        all.into_iter().map(|v| (v.clone(), if v.is_empty() { "No name".into() } else { v })).collect::<Vec<_>>()
    };
    let (kinds, authors) = (every(|c| &c.kind), every(|c| &c.author));
    ui.horizontal(|ui| {
        choice(ui, "comments-kind", "All types", &mut panel.kind, kinds);
        choice(ui, "comments-author", "Everyone", &mut panel.author, authors);
        choice(ui, "comments-status", "Any status", &mut panel.status, Status::ALL.map(|s| (s, s.name().into())).to_vec());
    });
    ui.horizontal(|ui| {
        choice(ui, "comments-checked", "Checked or not", &mut panel.checked, vec![(true, "Checked".into()), (false, "Not checked".into())]);
        let by = SORTS.iter().find(|(s, _)| *s == panel.sort).map_or("Page", |(_, name)| name);
        egui::ComboBox::from_id_salt("comments-sort").width(110.0).selected_text(format!("Sort: {by}")).show_ui(ui, |ui| {
            for (sort, name) in SORTS {
                ui.selectable_value(&mut panel.sort, sort, name);
            }
        });
    });
    ui.separator();
    if let Some(problem) = &panel.problem {
        ui.colored_label(crate::theme::danger(), problem);
    }
    if shown.is_empty() && fresh && panel.problem.is_none() {
        ui.weak(if panel.list.is_empty() { "This document has no comments yet." } else { "Nothing matches the search and filters." });
    }
    let show = std::mem::take(&mut panel.show);
    let mut page = None;
    // ponytail: every row is laid out each frame; draw only those on screen if a
    // document with thousands of comments is met.
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().interact_size.y = low;
        for n in shown {
            let c = panel.list[n].clone();
            if panel.sort == Sort::Page && page.replace(c.page) != Some(c.page) {
                ui.add_space(4.0);
                ui.weak(format!("Page {}", c.page + 1));
            }
            let picked = panel.picked == Some((c.page, c.index));
            let row = comment_row(ui, panel, &c, picked, fresh, &mut act);
            if picked && show {
                row.scroll_to_me(None);
            }
        }
    });
    act
}

fn comment_row(ui: &mut egui::Ui, panel: &mut CommentsPanel, c: &Comment, picked: bool, fresh: bool, act: &mut Option<Act>) -> egui::Response {
    let line = if picked { crate::theme::violet() } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
    let frame = egui::Frame::new().inner_margin(8.0).corner_radius(4.0).stroke(egui::Stroke::new(1.0, line));
    // The row takes a click where nothing on it does.
    let row = egui::UiBuilder::new().id_salt(("comment", c.page, c.index)).sense(egui::Sense::click());
    let drawn = ui.scope_builder(row, |ui| frame.show(ui, |ui| {
        ui.style_mut().interaction.selectable_labels = false;
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let [r, g, b] = c.color.unwrap_or([128; 3]);
            let (swatch, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(swatch, 2.0, egui::Color32::from_rgb(r, g, b));
            ui.strong(&c.kind);
            if !c.author.is_empty() {
                ui.label(&c.author);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut checked = c.checked;
                let tick = ui.add_enabled(fresh, egui::Checkbox::without_text(&mut checked));
                if tick.on_hover_text("Check mark: kept in the file, for your own use").changed() {
                    *act = Some(Act::Answer(c.page, c.index, Answer::Checked(checked)));
                }
                ui.weak(c.when.map(shown_date).unwrap_or_default());
            });
        });
        if !c.text.trim().is_empty() {
            ui.label(&c.text);
        }
        if c.status() != Status::None {
            let by = c.history.last().map(|h| h.1.as_str()).filter(|by| !by.is_empty());
            let said = c.status().name();
            ui.weak(by.map_or(said.to_owned(), |by| format!("{said} by {by}"))).on_hover_ui(|ui| {
                for (status, by, when) in &c.history {
                    ui.label(format!("{}  {by}  {}", status.name(), when.map(shown_date).unwrap_or_default()));
                }
            });
        }
        for r in &c.replies {
            ui.horizontal(|ui| {
                ui.add_space(14.0 * (r.depth.min(6) + 1) as f32);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.strong(if r.author.is_empty() { "Reply" } else { &r.author });
                        ui.weak(r.when.map(shown_date).unwrap_or_default());
                        if picked && fresh {
                            if ui.small_button("Edit reply").clicked() {
                                panel.type_for(c.page, r.index, true, &r.text);
                            }
                            if ui.small_button("Delete reply").clicked() {
                                *act = Some(Act::Delete(c.page, r.index));
                            }
                        }
                    });
                    ui.label(&r.text);
                });
            });
        }
        if picked {
            picked_row(ui, panel, c, fresh, act);
        }
    }));
    if act.is_none() && drawn.response.clicked() && fresh {
        *act = Some(Act::Pick(c.page, c.index));
    }
    drawn.response
}

/// What can be done to the comment picked.
fn picked_row(ui: &mut egui::Ui, panel: &mut CommentsPanel, c: &Comment, fresh: bool, act: &mut Option<Act>) {
    ui.add_enabled_ui(fresh, |ui| {
        ui.spacing_mut().interact_size.y = TALL;
        // The rest of what is done to it is on the ribbon, which has room for three of these.
        egui::ComboBox::from_id_salt("comment-status").width(100.0).selected_text(format!("Status: {}", c.status().name())).show_ui(ui, |ui| {
            for status in Status::ALL {
                if ui.selectable_label(status == c.status(), status.name()).clicked() && status != c.status() {
                    *act = Some(Act::Answer(c.page, c.index, Answer::Status(status)));
                }
            }
        });
        let ours = |t: &Typing| t.page == c.page && (t.index == c.index || c.replies.iter().any(|r| r.index == t.index));
        let Some(mut typing) = panel.typing.take_if(|t| ours(t)) else { return };
        let hint = if typing.edits { "What it says" } else { "Your reply" };
        let field = ui.add(
            egui::TextEdit::multiline(&mut typing.words).desired_rows(2).return_key(NEW_LINE).desired_width(f32::INFINITY).hint_text(hint),
        );
        if !std::mem::replace(&mut typing.focused, true) {
            field.request_focus();
            panel.show = true;
        }
        let mut done = enter_applies(ui, &field);
        let mut cancel = false;
        ui.horizontal(|ui| {
            done |= ui.button(if typing.edits { "Change" } else { "Add reply" }).clicked();
            cancel = ui.button("Cancel").clicked();
        });
        cancel |= field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
        let words = typing.words.trim().to_owned();
        if done && (typing.edits || !words.is_empty()) {
            *act = Some(if typing.edits {
                Act::Reword(typing.page, typing.index, words)
            } else {
                Act::Answer(typing.page, typing.index, Answer::Words(words))
            });
        } else if !cancel {
            panel.typing = Some(typing);
        }
    });
}
