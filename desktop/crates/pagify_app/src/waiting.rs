//! Work that needs the PDF engine while it is busy: kept in a queue and done on the first
//! frame it is free, so the window never stands still for it.
//!
//! **Reported from use on AutoCAD prints of a million and a half shapes a page
//! (2026-12-24): "the app shows not responding".** PDFium draws such a page for 10 to 19 s
//! with the one lock over it held, and opening a file, or copying or pasting pages, waited
//! that out on the UI thread for work that itself takes a tenth of a second. Here it waits
//! without holding a frame, and [`pdf_core::registry::Turn`] has the render under way give up
//! and the other threads hold back meanwhile.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use pdf_core::registry;

use crate::{PagifyApp, Session, TextLayer};

/// What to do with the pages picked in the rail or the Organize grid.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PageDeed {
    Copy,
    Cut,
    Paste,
    Delete,
}

/// What is left to do at the window once something done aside is over.
pub(crate) type After = Box<dyn FnOnce(&mut PagifyApp) + Send>;

/// Something the engine takes seconds over, on a thread of its own while the window goes on
/// drawing: a save, a page of a heavy drawing turned.
struct Aside {
    /// What the busy sign says: "Saving plan.pdf".
    what: String,
    since: Instant,
    /// The document it is done to.
    doc: u64,
    over: mpsc::Receiver<After>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Aside {
    /// The program may be ending: a save is seen through first.
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum Job {
    Open(String),
    /// A command line that is about the files opened before it.
    Command(String),
    /// `picked` in the document `doc`, as they were when it was asked, and the document's
    /// undo generation then: with an edit since, the numbers may be other pages'.
    Pages { deed: PageDeed, doc: u64, picked: Vec<usize>, generation: u64 },
    /// Anything else, on the document it was asked of.
    Later { doc: Option<u64>, run: Box<dyn FnOnce(&mut PagifyApp)> },
}

impl Job {
    /// What the busy sign says while this waits.
    fn says(&self) -> String {
        match self {
            Job::Open(path) => {
                let name = std::path::Path::new(path).file_name().map_or(path.as_str().into(), |n| n.to_string_lossy());
                format!("Opening {name}")
            }
            Job::Pages { deed: PageDeed::Copy, .. } => "Copying pages".into(),
            Job::Pages { deed: PageDeed::Cut, .. } => "Cutting pages".into(),
            Job::Pages { deed: PageDeed::Paste, .. } => "Pasting pages".into(),
            Job::Pages { deed: PageDeed::Delete, .. } => "Deleting pages".into(),
            Job::Command(_) | Job::Later { .. } => "Working".into(),
        }
    }
}

/// The queue, and the text checks of files just opened.
#[derive(Default)]
pub(crate) struct Waiting {
    /// Whether anything waits here at all. On everywhere but in the tests, which look at what a
    /// call did straight after it; the tests that are about this turn it on.
    pub(crate) on: bool,
    jobs: VecDeque<Job>,
    /// Since when there have been jobs.
    since: Option<Instant>,
    aside: Option<Aside>,
    /// Files that need a password, to be asked for one after the other.
    locked: VecDeque<String>,
    /// The pages being drawn, as `(document, page)`, since when; and how long each took the
    /// last time it was long enough to notice.
    drawing: HashMap<(u64, usize), Instant>,
    took: HashMap<(u64, usize), Duration>,
    /// To wake the window with, once it has drawn.
    ctx: Option<egui::Context>,
    /// Held for as long as there are jobs.
    turn: Option<registry::Turn>,
    text_layers: Vec<(u64, mpsc::Receiver<Option<TextLayer>>)>,
}

impl Waiting {
    pub(crate) fn new(on: bool) -> Self {
        Waiting { on, ..Default::default() }
    }
}

impl PagifyApp {
    fn must_wait(&self) -> bool {
        self.waiting.on && (self.waiting.aside.is_some() || !self.waiting.jobs.is_empty() || !registry::is_free())
    }

    fn wait_with(&mut self, job: Job) {
        self.waiting.turn.get_or_insert_with(registry::Turn::ask);
        self.waiting.since.get_or_insert_with(Instant::now);
        self.waiting.jobs.push_back(job);
    }

    /// `run` now, or on the document now looked at as soon as the engine is free.
    pub(crate) fn when_free(&mut self, run: impl FnOnce(&mut PagifyApp) + 'static) {
        if self.must_wait() {
            let doc = self.tab().doc.as_ref().map(|d| d.id);
            self.wait_with(Job::Later { doc, run: Box::new(run) });
        } else {
            run(self);
        }
    }

    /// `work` on a thread of its own, `what` it is on show meanwhile, and what it gives back
    /// done to the same document at the window. Here and now where nothing waits (the tests).
    pub(crate) fn aside(&mut self, what: String, work: impl FnOnce(&Session) -> After + Send + 'static) {
        let Some((doc, session)) = self.tab().doc.as_ref().map(|d| (d.id, d.session.clone())) else { return };
        if !self.waiting.on {
            return work(&session)(self);
        }
        self.finish_aside();
        let (tx, over) = mpsc::channel();
        let ctx = self.waiting.ctx.clone();
        let thread = std::thread::spawn(move || {
            // Somebody at the window waits for this: a page being drawn gives way to it.
            registry::hurry_this_thread();
            let _ = tx.send(work(&session));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        self.waiting.aside = Some(Aside { what, since: Instant::now(), doc, over, thread: Some(thread) });
    }

    /// Wait for what is being done aside, and finish it at the window.
    fn finish_aside(&mut self) {
        let Some(aside) = self.waiting.aside.take() else { return };
        let after = aside.over.recv();
        self.end_aside(aside.doc, after.ok());
    }

    fn end_aside(&mut self, doc: u64, after: Option<After>) {
        match after {
            Some(after) => {
                self.on_the_tab_of(doc, after);
            }
            // It panicked, which the engine's own calls do not.
            None => self.say_error("that could not be finished."),
        }
    }

    /// Everything asked for so far, done before this returns: whatever closes is about to ask
    /// what would be lost.
    pub(crate) fn finish_what_waits(&mut self) {
        self.finish_aside();
        while let Some(job) = self.waiting.jobs.pop_front() {
            self.do_job(job);
            self.finish_aside();
        }
        self.nothing_waits();
    }

    fn nothing_waits(&mut self) {
        self.waiting.turn = None;
        self.waiting.since = None;
    }

    /// `run` with the tab holding `doc` up, whatever tab is up by now. `false`: it was closed.
    fn on_the_tab_of(&mut self, doc: u64, run: impl FnOnce(&mut PagifyApp)) -> bool {
        let holds = |t: &crate::DocTab| t.doc.as_ref().is_some_and(|d| d.id == doc);
        let Some(tab) = self.tabs.iter().position(holds) else { return false };
        let up = std::mem::replace(&mut self.active_tab, tab);
        run(self);
        let now = self.tab().doc.as_ref().map(|d| d.session.undo_generation());
        self.active_tab = up;
        // What this did is no reason to refuse what was asked for after it.
        for job in &mut self.waiting.jobs {
            if let (Job::Pages { doc: of, generation, .. }, Some(now)) = (job, now) {
                if *of == doc {
                    *generation = now;
                }
            }
        }
        true
    }

    pub(crate) fn open(&mut self, path: &str) {
        if !self.must_wait() {
            return self.open_with(path, None);
        }
        self.wait_to_open(path);
    }

    fn wait_to_open(&mut self, path: &str) {
        // Double-clicked again while it waits.
        if !self.waiting.jobs.iter().any(|j| matches!(j, Job::Open(p) if p == path)) {
            self.wait_with(Job::Open(path.to_owned()));
        }
    }

    /// Open several files, each in a tab of its own, the first of them leftmost and looked at.
    /// One a frame, so that the window goes on drawing.
    pub(crate) fn open_all(&mut self, paths: Vec<std::path::PathBuf>) {
        // The newest tab is the leftmost, so the last goes first.
        for path in paths.iter().rev() {
            let path = path.to_string_lossy();
            if paths.len() > 1 && self.waiting.on {
                self.wait_to_open(&path);
            } else {
                self.open(&path);
            }
        }
    }

    /// Whether a file that turns out to need a password must wait to ask for it: other files
    /// are still to open, whose tabs would cover the question, or one is asking already.
    /// Asked for later, by [`Self::do_what_waits`].
    pub(crate) fn asks_for_its_password_later(&mut self, path: &str) -> bool {
        let later = self.asking_for_a_password() || self.waiting.jobs.iter().any(|j| matches!(j, Job::Open(_)));
        if later {
            self.waiting.locked.push_back(path.to_owned());
        }
        later
    }

    fn asking_for_a_password(&self) -> bool {
        self.tabs.iter().any(|t| matches!(t.secure_state.awaiting_password, Some(crate::Awaiting::Open(_))))
    }

    /// Run a command line, after the files that are still to open.
    pub(crate) fn submit_after_opening(&mut self, command: &str) {
        if self.waiting.jobs.is_empty() {
            self.submit(command);
        } else {
            self.wait_with(Job::Command(command.to_owned()));
        }
    }

    /// Copy, cut or paste pages, now or as soon as the engine is free. `false` when no page
    /// is picked to copy or cut.
    pub(crate) fn pages(&mut self, deed: PageDeed) -> bool {
        if deed != PageDeed::Paste && self.tab().organize.organize_selected.is_empty() {
            return false;
        }
        let Some((doc, generation)) = self.tab().doc.as_ref().map(|d| (d.id, d.session.undo_generation())) else {
            return self.pages_now(deed);
        };
        if !self.must_wait() {
            return self.pages_now(deed);
        }
        let picked = self.tab().organize.organize_selected.clone();
        if matches!(deed, PageDeed::Cut | PageDeed::Delete) {
            // As once they are cut, so that a paste asked for next lands where it would have.
            self.tab_mut().organize.organize_selected.clear();
        }
        if matches!(deed, PageDeed::Copy | PageDeed::Cut) {
            // Now, not once copied: a paste asked for next goes by what the system's clipboard says.
            self.clipboard_state.clipboard_mirror_wanted = true;
        }
        self.wait_with(Job::Pages { deed, doc, picked, generation });
        true
    }

    /// Whether there are copied pages to paste, or will be by the time a paste asked for now is done.
    pub(crate) fn pages_to_paste(&self) -> bool {
        self.waiting.jobs.iter().any(|j| matches!(j, Job::Pages { deed: PageDeed::Copy | PageDeed::Cut, .. }))
            || self.current_page_clipboard().is_some()
    }

    fn pages_now(&mut self, deed: PageDeed) -> bool {
        match deed {
            PageDeed::Copy => self.copy_organize_selection(),
            // Copied, then removed — so a paste puts them back anywhere.
            PageDeed::Cut => {
                let copied = self.copy_organize_selection();
                if copied {
                    self.delete_organize_selection();
                }
                copied
            }
            PageDeed::Paste => {
                self.paste_organize_selection();
                true
            }
            PageDeed::Delete => {
                self.delete_organize_selection();
                true
            }
        }
    }

    /// The next thing that waits, if the engine is free: one a frame.
    pub(crate) fn do_what_waits(&mut self, ctx: &egui::Context) {
        if self.waiting.on {
            registry::hurry_this_thread();
        }
        self.waiting.ctx.get_or_insert_with(|| ctx.clone());
        self.collect_text_layers(ctx);
        if let Some(aside) = &self.waiting.aside {
            let after = match aside.over.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                over => over.ok(),
            };
            let doc = aside.doc;
            self.waiting.aside = None;
            self.end_aside(doc, after);
        }
        if self.waiting.jobs.is_empty() && !self.asking_for_a_password() {
            if let Some(path) = self.waiting.locked.pop_front() {
                self.open(&path);
            }
        }
        if self.waiting.jobs.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(15));
        if !registry::is_free() {
            return;
        }
        if let Some(job) = self.waiting.jobs.pop_front() {
            self.do_job(job);
        }
        if self.waiting.jobs.is_empty() {
            self.nothing_waits();
        }
    }

    fn do_job(&mut self, job: Job) {
        match job {
            Job::Open(path) => {
                // "Close this document?" is drawn for the active tab alone, so it stays that.
                let asking = self.tab().closing.is_some();
                self.open_with(&path, None);
                if let (true, Some(tab)) = (asking, self.tabs.iter().position(|t| t.closing.is_some())) {
                    self.active_tab = tab;
                }
            }
            Job::Command(command) => {
                self.submit(&command);
            }
            Job::Pages { deed, doc, picked, generation } => self.pages_of(deed, doc, picked, generation),
            Job::Later { doc: Some(doc), run } => {
                self.on_the_tab_of(doc, run);
            }
            Job::Later { doc: None, run } => run(self),
        }
    }

    /// [`Self::pages_now`] on the document it was asked of, whatever tab is up by now.
    fn pages_of(&mut self, deed: PageDeed, doc: u64, picked: Vec<usize>, generation: u64) {
        // Closed since: nothing to do it to.
        self.on_the_tab_of(doc, |app| {
            if app.tab().doc.as_ref().map(|d| d.session.undo_generation()) != Some(generation) {
                return app.say_error("the document changed before that could be done to its pages. Pick the pages and try again.");
            }
            let since = std::mem::replace(&mut app.tab_mut().organize.organize_selected, picked);
            app.pages_now(deed);
            app.tab_mut().organize.organize_selected = since;
        });
    }

    /// A sign over the page while something takes more than a moment: what it is, how long it
    /// has been, and a bar that keeps moving. **Asked for from use: "it would help user
    /// understand that the app is working on loading it and not stuck".**
    pub(crate) fn draw_busy(&mut self, ctx: &egui::Context) {
        /// Shorter than this is not worth a sign that flashes past.
        const A_MOMENT: Duration = Duration::from_millis(400);
        if !self.waiting.on {
            return;
        }
        let pages = self.pages_being_drawn();
        let Waiting { drawing, took, .. } = &mut self.waiting;
        drawing.retain(|page, since| {
            let still = pages.contains(page);
            if !still && since.elapsed() >= A_MOMENT {
                took.insert(*page, since.elapsed());
            }
            still
        });
        for page in &pages {
            drawing.entry(*page).or_insert_with(Instant::now);
        }

        let (what, since, usual) = if let Some(aside) = &self.waiting.aside {
            (aside.what.clone(), aside.since, None)
        } else if let (Some(job), Some(since)) = (self.waiting.jobs.front(), self.waiting.since) {
            (job.says(), since, None)
        } else {
            // The page being read before one being drawn ahead.
            let here = self.tab().view_state.page;
            let Some((key, since)) = self.waiting.drawing.iter().min_by_key(|((_, page), _)| page.abs_diff(here)) else { return };
            (format!("Drawing page {}", key.1 + 1), *since, self.waiting.took.get(key).copied())
        };
        let gone = since.elapsed();
        if gone < A_MOMENT {
            return ctx.request_repaint_after(A_MOMENT - gone);
        }
        ctx.request_repaint_after(Duration::from_millis(33));
        // Time left only from the last time this page was drawn, and only until that is up:
        // a wrong countdown is worse than none.
        let left = usual.and_then(|usual| usual.checked_sub(gone));
        let words = match left {
            Some(left) => format!("{what}, about {} s left", left.as_secs() + 1),
            None => format!("{what}, {} s", gone.as_secs()),
        };
        egui::Area::new(self.panel_id("busy"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -64.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(240.0);
                    ui.label(words);
                    let (bar, _) = ui.allocate_exact_size(egui::vec2(240.0, 5.0), egui::Sense::hover());
                    ui.painter().rect_filled(bar, 2.5, ui.visuals().extreme_bg_color);
                    let filled = match (left, usual) {
                        (Some(_), Some(usual)) => 0.0..=gone.as_secs_f32() / usual.as_secs_f32().max(0.001),
                        // Not known how far: a piece that runs along it.
                        _ => {
                            let at = gone.as_secs_f32() / 1.6 % 1.0 * 1.3;
                            (at - 0.3).max(0.0)..=at.min(1.0)
                        }
                    };
                    let x = |part: f32| egui::lerp(bar.x_range(), part);
                    let piece = egui::Rect::from_x_y_ranges(x(*filled.start())..=x(*filled.end()), bar.y_range());
                    ui.painter().rect_filled(piece, 2.5, ui.visuals().selection.bg_fill);
                });
            });
    }

    /// The pages of the document looked at whose picture has been asked for and not come;
    /// thumbnails and the editor's own pictures are not worth a word.
    fn pages_being_drawn(&self) -> std::collections::HashSet<(u64, usize)> {
        let Some(doc) = self.tab().doc.as_ref().map(|d| d.id) else { return Default::default() };
        let state = &self.render_state;
        let previews = state.previews.iter().flat_map(|w| w.in_flight.keys());
        let renders = state.renders.iter().flat_map(|w| w.in_flight.keys());
        previews
            .chain(renders)
            .filter(|(of, _, slot)| *of == doc && !matches!(*slot, crate::SLOT_THUMB | crate::SLOT_TEXTLESS))
            .map(|(of, page, _)| (*of, *page))
            .collect()
    }

    /// Say what is wrong with the text of the page just opened, if anything: read on a thread
    /// of its own, because on a CAD page it takes seconds.
    pub(crate) fn check_text_layer(&mut self) {
        if !self.waiting.on {
            return self.report_text_layer(false);
        }
        let page = self.tab().view_state.page;
        let Some((doc, session)) = self.tab().doc.as_ref().map(|d| (d.id, d.session.clone())) else { return };
        let (tx, read) = mpsc::channel();
        std::thread::spawn(move || {
            // ponytail: a moment for the page's first picture, which needs the engine only to
            // hand over the file; ask for this once that has come if it is ever still late.
            std::thread::sleep(Duration::from_millis(300));
            registry::give_way();
            let _ = tx.send(TextLayer::read(&session, page, false));
        });
        self.waiting.text_layers.push((doc, read));
    }

    fn collect_text_layers(&mut self, ctx: &egui::Context) {
        if self.waiting.text_layers.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        for (doc, read) in std::mem::take(&mut self.waiting.text_layers) {
            match read.try_recv() {
                Err(mpsc::TryRecvError::Empty) => self.waiting.text_layers.push((doc, read)),
                // It says "this page", so only of the document looked at.
                Ok(Some(found)) if self.tab().doc.as_ref().is_some_and(|d| d.id == doc) => self.say_text_layer(found, false),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_tests::{fixture, harness_60fps_cold};

    type Harness = egui_kittest::Harness<'static, PagifyApp>;

    fn ladder() -> Harness {
        let mut h = harness_60fps_cold(&fixture("pages-ladder.pdf"), false);
        h.state_mut().waiting.on = true;
        h
    }

    /// `f` while another thread has the engine, as a long render does. **It may not wait for it.**
    fn while_the_engine_is_busy(f: impl FnOnce()) {
        let (taken, got) = mpsc::channel::<()>();
        let (done, over) = mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            registry::exclusive(|| {
                taken.send(()).ok();
                over.recv_timeout(Duration::from_secs(10)).is_ok()
            })
        });
        got.recv().expect("the holder never took the lock");
        f();
        done.send(()).ok();
        assert!(holder.join().expect("holder"), "the window waited for the engine");
    }

    fn until_nothing_waits(h: &mut Harness) {
        // A minute: every other test wants the engine too.
        let end = std::time::Instant::now() + Duration::from_secs(60);
        while std::time::Instant::now() < end {
            // A file waiting to ask for its password goes into the queue on a frame of its own.
            let to_ask = !h.state().waiting.locked.is_empty() && !h.state().asking_for_a_password();
            if h.state().waiting.jobs.is_empty() && h.state().waiting.aside.is_none() && !to_ask {
                assert!(h.state().waiting.turn.is_none(), "still holding everybody else back");
                return;
            }
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("what waited was never done");
    }

    fn pages(h: &Harness, tab: usize) -> usize {
        h.state().tabs[tab].doc.as_ref().expect("doc").page_count
    }

    /// Reported from use, on AutoCAD prints: "not responding" on opening them, and on copying a
    /// page from one to another. Asked for one after the other while a page is being drawn, all
    /// three are done once it has been, in that order.
    #[test]
    fn a_file_opened_and_a_page_copied_and_pasted_wait_for_the_engine_without_the_window_waiting() {
        let mut h = ladder();
        let before = pages(&h, 0);
        while_the_engine_is_busy(|| {
            let app = h.state_mut();
            app.tab_mut().organize.organize_selected = vec![0];
            assert!(app.pages(PageDeed::Copy));
            assert!(app.pages_to_paste(), "a paste straight after found nothing copied");
            assert!(app.pages(PageDeed::Paste));
            app.open(&fixture("two-column.pdf"));
            app.open(&fixture("two-column.pdf"));
            assert_eq!(app.tabs.len(), 1, "opened with the engine busy");
        });
        until_nothing_waits(&mut h);
        assert_eq!(h.state().tabs.len(), 2, "one file asked for twice while it waited is opened once");
        assert_eq!(pages(&h, 1), before + 1, "the copied page was not pasted into its own document");
        assert_eq!(h.state().active_tab, 0, "the file just opened is the one looked at");
    }

    #[test]
    fn a_page_cut_while_the_engine_is_busy_is_taken_out_once_and_pastes_back() {
        let mut h = ladder();
        let before = pages(&h, 0);
        while_the_engine_is_busy(|| {
            h.state_mut().tab_mut().organize.organize_selected = vec![0];
            assert!(h.state_mut().pages(PageDeed::Cut));
        });
        until_nothing_waits(&mut h);
        assert_eq!(pages(&h, 0), before - 1);
        assert!(h.state_mut().pages(PageDeed::Paste));
        until_nothing_waits(&mut h);
        assert_eq!(pages(&h, 0), before);
    }

    /// Asked for from use: several files picked in the Open window open together. A tab each,
    /// in the order picked; those that need a password ask once the others are open, one at a
    /// time, on the tab looked at.
    #[test]
    fn several_files_open_at_once_and_ask_for_their_passwords_in_turn() {
        let dir = std::env::temp_dir().join(format!("pagify-several-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let files: Vec<_> = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].iter().map(|n| dir.join(n)).collect();
        std::fs::copy(fixture("two-column.pdf"), &files[0]).expect("copy");
        std::fs::copy(fixture("pages-ladder.pdf"), &files[2]).expect("copy");
        for locked in [&files[1], &files[3]] {
            std::fs::copy(fixture("encrypted.pdf"), locked).expect("copy");
        }

        let mut h = ladder();
        h.state_mut().open_all(files.clone());
        let names = |h: &Harness| -> Vec<String> {
            let name = |t: &crate::DocTab| t.doc.as_ref().map(|d| d.session.path().file_name().unwrap().to_string_lossy().into_owned());
            h.state().tabs.iter().filter_map(name).collect()
        };
        assert_eq!(names(&h).len(), 1, "opened without a frame between");
        until_nothing_waits(&mut h);
        h.run_steps(3);
        assert_eq!(names(&h), ["a.pdf", "c.pdf", "pages-ladder.pdf"]);
        for asked in ["d.pdf", "b.pdf"] {
            let app = h.state_mut();
            assert!(app.awaiting_open().is_some_and(|p| p.ends_with(asked)), "{asked} is not asked about");
            let path = app.awaiting_open().expect("asked");
            app.answer_open_password(&path, "pagify");
            h.run_steps(5);
            until_nothing_waits(&mut h);
            h.run_steps(3);
        }
        assert_eq!(names(&h), ["b.pdf", "d.pdf", "a.pdf", "c.pdf", "pages-ladder.pdf"]);
        assert!(!h.state().asking_for_a_password());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Reported from use on AutoCAD prints: turning a page and saving stood the window still for
    /// seconds, with nothing to say it was working. Neither is done on its thread now, a sign
    /// says what is, and what is asked for meanwhile comes after it.
    #[test]
    fn a_page_turned_and_a_save_are_done_aside_with_a_sign_and_in_order() {
        let mut h = ladder();
        let dest = std::env::temp_dir().join(format!("pagify-aside-{}.pdf", std::process::id()));
        while_the_engine_is_busy(|| {
            let app = h.state_mut();
            app.when_free(|app| app.rotate_pages("1", 1));
            app.save_aside(Some(dest.clone()), true);
            assert!(app.waiting.aside.is_none() && app.waiting.jobs.len() == 2);
        });
        until_nothing_waits(&mut h);
        let session = h.state().tab().doc.as_ref().expect("doc").session.clone();
        assert_eq!(session.page_rotation(0).expect("rotation"), 1);
        assert_eq!(session.path(), dest, "Save As does not go on in the new file");
        assert!(!h.state().unsaved_edits(), "saved, and still said to be unsaved");
        let written = Session::open(dest.to_str().expect("path")).expect("the saved file opens");
        assert_eq!(written.page_rotation(0).expect("rotation"), 1, "saved before the page was turned");
        drop(written);

        h.state_mut().when_free(|app| app.undo_redo(true));
        until_nothing_waits(&mut h);
        assert_eq!(session.page_rotation(0).expect("rotation"), 0, "the turn was not undone");
        assert!(h.state().unsaved_edits());
        h.state_mut().when_free(|app| app.undo_redo(false));
        h.state_mut().save_aside(None, false);
        until_nothing_waits(&mut h);

        // Something slow, seen on the window.
        let (go, wait) = mpsc::channel::<()>();
        h.state_mut().aside("Saving plan.pdf".into(), move |_| {
            wait.recv_timeout(Duration::from_secs(30)).ok();
            Box::new(|app| app.say_info("saved."))
        });
        std::thread::sleep(Duration::from_millis(1100));
        h.run_steps(3);
        let sign = |h: &Harness| {
            use egui_kittest::kittest::Queryable;
            h.query_by_label_contains("Saving plan.pdf, 1 s").is_some()
        };
        assert!(sign(&h), "nothing says it is working");
        go.send(()).ok();
        // Whatever closes waits for it, and asks only then what would be lost.
        assert!(!h.state_mut().would_lose_work_in_tab(0));
        assert!(h.state().waiting.aside.is_none());
        h.run_steps(3);
        assert!(!sign(&h), "the sign stays after it is done");
        let _ = std::fs::remove_file(&dest);
    }

    /// The page numbers were picked in the document as it was: after an edit they may be others'.
    #[test]
    fn pages_picked_before_an_edit_are_not_cut_after_it() {
        let mut h = ladder();
        let before = pages(&h, 0);
        while_the_engine_is_busy(|| {
            h.state_mut().tab_mut().organize.organize_selected = vec![1];
            assert!(h.state_mut().pages(PageDeed::Cut));
        });
        h.state_mut().delete_pages("1");
        until_nothing_waits(&mut h);
        assert_eq!(pages(&h, 0), before - 1, "a page nobody picked was cut");
    }

    /// The page's text is checked on a thread, and still said.
    #[test]
    fn what_is_wrong_with_a_pages_text_is_said_a_moment_after_opening() {
        let path = std::env::temp_dir().join(format!("pagify-no-text-{}.pdf", std::process::id()));
        pagify_shell::Session::write_blank(&path, (300.0, 300.0)).expect("a blank page");
        let mut h = ladder();
        h.state_mut().open(&path.to_string_lossy());
        until_nothing_waits(&mut h);
        let said = |h: &Harness| h.state().cmd.history().iter().any(|l| l.text.contains("nothing on it to select"));
        for _ in 0..1000 {
            if said(&h) {
                break;
            }
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(said(&h), "never said");
        let _ = std::fs::remove_file(&path);
    }
}
