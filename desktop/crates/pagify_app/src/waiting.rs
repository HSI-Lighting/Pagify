//! Work that needs the PDF engine while it is busy: kept in a queue and done on the first
//! frame it is free, so the window never stands still for it.
//!
//! **Reported from use on AutoCAD prints of a million and a half shapes a page
//! (2026-12-24): "the app shows not responding".** PDFium draws such a page for 10 to 19 s
//! with the one lock over it held, and opening a file, or copying or pasting pages, waited
//! that out on the UI thread for work that itself takes a tenth of a second. Here it waits
//! without holding a frame, and [`pdf_core::registry::Turn`] has the render under way give up
//! and the other threads hold back meanwhile.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::time::Duration;

use pdf_core::registry;

use crate::{PagifyApp, TextLayer};

/// What to do with the pages picked in the rail or the Organize grid.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PageDeed {
    Copy,
    Cut,
    Paste,
}

enum Job {
    Open(String),
    /// A command line that is about the files opened before it.
    Command(String),
    /// `picked` in the document `doc`, as they were when it was asked, and the document's
    /// undo generation then: with an edit since, the numbers may be other pages'.
    Pages { deed: PageDeed, doc: u64, picked: Vec<usize>, generation: u64 },
}

/// The queue, and the text checks of files just opened.
#[derive(Default)]
pub(crate) struct Waiting {
    /// Whether anything waits here at all. On everywhere but in the tests, which look at what a
    /// call did straight after it; the tests that are about this turn it on.
    pub(crate) on: bool,
    jobs: VecDeque<Job>,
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
        self.waiting.on && (!self.waiting.jobs.is_empty() || !registry::is_free())
    }

    fn wait_with(&mut self, job: Job) {
        self.waiting.turn.get_or_insert_with(registry::Turn::ask);
        self.waiting.jobs.push_back(job);
    }

    pub(crate) fn open(&mut self, path: &str) {
        if !self.must_wait() {
            return self.open_with(path, None);
        }
        // Double-clicked again while it waits.
        if !self.waiting.jobs.iter().any(|j| matches!(j, Job::Open(p) if p == path)) {
            self.wait_with(Job::Open(path.to_owned()));
        }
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
        if deed == PageDeed::Cut {
            // As once they are cut, so that a paste asked for next lands where it would have.
            self.tab_mut().organize.organize_selected.clear();
        }
        if deed != PageDeed::Paste {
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
        }
    }

    /// The next thing that waits, if the engine is free: one a frame.
    pub(crate) fn do_what_waits(&mut self, ctx: &egui::Context) {
        if self.waiting.on {
            registry::hurry_this_thread();
        }
        self.collect_text_layers(ctx);
        if self.waiting.jobs.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(15));
        if !registry::is_free() {
            return;
        }
        match self.waiting.jobs.pop_front() {
            Some(Job::Open(path)) => {
                // "Close this document?" is drawn for the active tab alone, so it stays that.
                let asking = self.tab().closing.is_some();
                self.open_with(&path, None);
                if let (true, Some(tab)) = (asking, self.tabs.iter().position(|t| t.closing.is_some())) {
                    self.active_tab = tab;
                }
            }
            Some(Job::Command(command)) => self.submit(&command),
            Some(Job::Pages { deed, doc, picked, generation }) => self.pages_of(deed, doc, picked, generation),
            None => {}
        }
        if self.waiting.jobs.is_empty() {
            self.waiting.turn = None;
        }
    }

    /// [`Self::pages_now`] on the document it was asked of, whatever tab is up by now.
    fn pages_of(&mut self, deed: PageDeed, doc: u64, picked: Vec<usize>, generation: u64) {
        let holds = |t: &crate::DocTab| t.doc.as_ref().is_some_and(|d| d.id == doc);
        // Closed since: nothing to do it to.
        let Some(tab) = self.tabs.iter().position(holds) else { return };
        if self.tabs[tab].doc.as_ref().map(|d| d.session.undo_generation()) != Some(generation) {
            return self.say_error("the document changed before the pages could be copied or pasted. Pick the pages and try again.");
        }
        let up = std::mem::replace(&mut self.active_tab, tab);
        let since = std::mem::replace(&mut self.tab_mut().organize.organize_selected, picked);
        self.pages_now(deed);
        self.tab_mut().organize.organize_selected = since;
        let now = self.tab().doc.as_ref().map_or(generation, |d| d.session.undo_generation());
        self.active_tab = up;
        // What this did is no reason to refuse what was asked for after it.
        for job in &mut self.waiting.jobs {
            if let Job::Pages { doc: of, generation, .. } = job {
                if *of == doc {
                    *generation = now;
                }
            }
        }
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
            if h.state().waiting.jobs.is_empty() {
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
