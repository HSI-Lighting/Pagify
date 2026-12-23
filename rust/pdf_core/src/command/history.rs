//! Bounded undo/redo stacks.
//!
//! The undo side stores `(Command, UndoRecord)` pairs; the redo side stores bare
//! commands. That asymmetry is the design: an undo record belongs to one
//! execution and is spent when it is used, while the command that produced it can
//! simply be run again to make a fresh one.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::command::{Command, UndoRecord};
use crate::document::DocumentMut;
use crate::error::Result;

/// How many edits can be taken back.
///
/// 64 ran out within a working session — reported from use as "undo only works
/// a certain number of times" — and an entry is cheap: a move or a style change
/// records a few numbers. Only the snapshot kind (deleting objects, redaction)
/// keeps a page's bytes, and those are rare next to moves.
pub const DEFAULT_UNDO_DEPTH: usize = 200;

/// How many bytes of whole documents the undo steps may hold together. A step that
/// changes the file itself keeps all of it, and 200 of a large one is more than a
/// computer has.
const MOST_KEPT: usize = 600 << 20;

pub struct CommandHistory {
    /// Applied changes, each with what it takes to reverse them.
    undo_stack: Vec<(Command, UndoRecord)>,
    /// Reversed changes. Only the intent is kept — redoing re-executes it, which
    /// produces a new undo record against the document's current state.
    redo_stack: Vec<Command>,
    depth: usize,
    /// How many times this history has changed — a command applied, undone or
    /// redone. Compared against the markup layer's own [`edits`](
    /// crate's sibling counter in `pagify_shell::markup::Layer`) by a caller
    /// juggling two separate undo stacks, so the more recently touched one is
    /// the one a plain "undo" actually reverses. Bumped on every one of the
    /// three, not just `execute`, for the same reason the layer's own counter
    /// is: an undo or a redo is itself the most recent thing that happened,
    /// and has to read that way to whichever stack was not just used.
    ///
    /// **An atomic, shared out — see [`CommandHistory::generation_counter`].**
    /// It is read every frame by a UI, and everything else about this history
    /// lives behind the one lock that covers all use of PDFium, which a page
    /// render on another thread holds for its whole length.
    generation: Arc<AtomicU64>,
}

impl Default for CommandHistory {
    fn default() -> Self {
        CommandHistory::new(DEFAULT_UNDO_DEPTH)
    }
}

impl CommandHistory {
    pub fn new(depth: usize) -> Self {
        CommandHistory {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            depth: depth.max(1),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// How many times this history has changed. See the field's own doc.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// The counter itself, so that something that must not wait for the lock
    /// around this history — a UI polling it every frame — can read it without.
    /// It moves at the moment the history does, so it is never behind.
    pub fn generation_counter(&self) -> Arc<AtomicU64> {
        self.generation.clone()
    }

    /// Run a command and record it, returning the pages whose cached rasters it
    /// invalidates.
    ///
    /// A command that fails is *not* recorded, and the redo stack is left alone —
    /// otherwise a failed edit would silently discard the user's redo history.
    pub fn execute(&mut self, command: Command, doc: &mut dyn DocumentMut) -> Result<Vec<usize>> {
        let undo = command.execute(doc)?;
        let affected = command.affected_pages();

        // Any new edit makes the redo branch unreachable: there is no longer a
        // history in which those changes come next.
        self.redo_stack.clear();
        self.undo_stack.push((command, undo));

        if self.undo_stack.len() > self.depth {
            self.undo_stack.remove(0);
        }
        let mut kept: usize = self.undo_stack.iter().map(|(_, undo)| undo.weight()).sum();
        while kept > MOST_KEPT && self.undo_stack.len() > 1 {
            kept -= self.undo_stack.remove(0).1.weight();
        }
        self.generation.fetch_add(1, Ordering::Relaxed);
        Ok(affected)
    }

    /// Undo the most recent command. `None` means there was nothing to undo.
    pub fn undo(&mut self, doc: &mut dyn DocumentMut) -> Result<Option<Vec<usize>>> {
        let Some((command, undo)) = self.undo_stack.pop() else {
            return Ok(None);
        };

        let affected = command.affected_pages();
        // `revert` consumes the record, so — unlike the old self-inverting
        // version — a failure here cannot put the pair back. Reversal is
        // all-or-nothing per command for that reason: a half-reverted change with
        // its record already spent would leave the document in a state nothing
        // could describe.
        undo.revert(doc)?;

        self.redo_stack.push(command);
        self.generation.fetch_add(1, Ordering::Relaxed);
        Ok(Some(affected))
    }

    pub fn redo(&mut self, doc: &mut dyn DocumentMut) -> Result<Option<Vec<usize>>> {
        let Some(command) = self.redo_stack.pop() else {
            return Ok(None);
        };

        match command.execute(doc) {
            Ok(undo) => {
                let affected = command.affected_pages();
                self.undo_stack.push((command, undo));
                self.generation.fetch_add(1, Ordering::Relaxed);
                Ok(Some(affected))
            }
            Err(e) => {
                // Nothing was consumed, so the redo can be retried.
                self.redo_stack.push(command);
                Err(e)
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_description(&self) -> Option<String> {
        self.undo_stack.last().map(|(c, _)| c.description())
    }

    pub fn redo_description(&self) -> Option<String> {
        self.redo_stack.last().map(|c| c.description())
    }

    /// The applied history as intent alone — an Action Wizard script.
    ///
    /// Undo records are deliberately left behind: a script replayed against a
    /// different document must not carry the first one's removed pages.
    pub fn as_script(&self) -> Vec<Command> {
        self.undo_stack.iter().map(|(c, _)| c.clone()).collect()
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Annotation, Color, Document, PageSize, RemovedPage};
    use crate::error::PdfError;
    use std::io::Write;

    /// A page tree and nothing else, which is all these tests are about.
    ///
    /// Pages are identified by width, so a reorder or a deletion is visible
    /// without rendering anything — the same trick the round-trip fixtures use.
    struct FakeDoc {
        widths: Vec<f32>,
        rotations: Vec<u8>,
        fail_next: bool,
    }

    impl FakeDoc {
        fn with_pages(widths: &[f32]) -> Self {
            FakeDoc {
                widths: widths.to_vec(),
                rotations: vec![0; widths.len()],
                fail_next: false,
            }
        }
    }

    impl DocumentMut for FakeDoc {
        fn text_mark_restore(&mut self, _page_index: usize, id: i32) -> Result<String> {
            Err(PdfError::InvalidArgument(format!("no text mark {id}")))
        }

        fn remove_text(&mut self, _page_index: usize, id: i32) -> Result<()> {
            Err(PdfError::InvalidArgument(format!("no text mark {id}")))
        }

        fn reorder_pages(&mut self, order: &[usize]) -> Result<()> {
            let mut moved = vec![0f32; self.widths.len()];
            let mut turned = vec![0u8; self.widths.len()];
            for (from, &to) in order.iter().enumerate() {
                moved[to] = self.widths[from];
                turned[to] = self.rotations[from];
            }
            self.widths = moved;
            self.rotations = turned;
            Ok(())
        }

        fn delete_page(&mut self, index: usize) -> Result<RemovedPage> {
            if self.fail_next {
                return Err(PdfError::Pdfium("refused".into()));
            }
            let width = self.widths.remove(index);
            self.rotations.remove(index);
            Ok(RemovedPage::new(
                PageSize {
                    width_pt: width,
                    height_pt: 100.0,
                },
                Vec::new(),
            ))
        }

        fn insert_page(&mut self, at: usize, page: RemovedPage) -> Result<()> {
            self.widths.insert(at, page.size.width_pt);
            self.rotations.insert(at, 0);
            Ok(())
        }

        fn insert_blank_page(
            &mut self,
            at: usize,
            size: PageSize,
            _fill: Option<Color>,
            _ruling: crate::document::Ruling,
        ) -> Result<()> {
            self.widths.insert(at, size.width_pt);
            self.rotations.insert(at, 0);
            Ok(())
        }

        fn set_page_rotation(&mut self, index: usize, quarter_turns: u8) -> Result<()> {
            self.rotations[index] = quarter_turns;
            Ok(())
        }

        fn page_rotation(&self, index: usize) -> Result<u8> {
            Ok(self.rotations[index])
        }

        fn page_crop(&self, _index: usize) -> Result<crate::document::Rect> {
            Ok(crate::document::Rect { left: 0.0, top: 0.0, right: 612.0, bottom: 792.0 })
        }

        fn set_text_run_styled(
            &mut self,
            _page: usize,
            _object: usize,
            _text: &str,
            _style: &crate::document::TextStyle,
        ) -> Result<(String, crate::document::TextStyle)> {
            Ok((String::new(), crate::document::TextStyle::default()))
        }

        fn set_page_crop(
            &mut self,
            _index: usize,
            _crop: crate::document::Rect,
        ) -> Result<()> {
            Ok(())
        }

        fn add_annotation(&mut self, _page: usize, _a: &Annotation) -> Result<usize> {
            Ok(0)
        }

        fn remove_annotation(&mut self, _page: usize, _index: usize) -> Result<()> {
            Ok(())
        }

        fn take_annotation(&mut self, _page: usize, _index: usize) -> Result<Annotation> {
            Err(PdfError::Unsupported("annotations in these tests"))
        }

        fn extract_pages(&self, _range: &[usize]) -> Result<Box<dyn Document>> {
            Err(PdfError::Pdfium("not needed by these tests".into()))
        }

        fn import_pages(
            &mut self,
            _source: &dyn Document,
            _indices: &[usize],
            _at: usize,
        ) -> Result<usize> {
            Ok(0)
        }

        fn save_incremental(&mut self, _dest: &mut dyn Write) -> Result<()> {
            Ok(())
        }

        fn save_full_copy(&mut self, _dest: &mut dyn Write) -> Result<()> {
            Ok(())
        }

        fn is_dirty(&self) -> bool {
            true
        }
    }

    #[test]
    fn nothing_to_undo_on_an_untouched_document() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0]);
        assert!(!history.can_undo());
        assert!(history.undo(&mut doc).unwrap().is_none());
    }

    #[test]
    fn a_deleted_page_comes_back_with_its_content() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(Command::DeletePage { index: 1 }, &mut doc)
            .unwrap();
        assert_eq!(vec![10.0, 30.0], doc.widths);

        history.undo(&mut doc).unwrap();
        assert_eq!(
            vec![10.0, 20.0, 30.0],
            doc.widths,
            "the page must return to its own position carrying its own content",
        );
    }

    #[test]
    fn redo_reapplies_and_can_be_undone_again() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(Command::DeletePage { index: 0 }, &mut doc)
            .unwrap();
        history.undo(&mut doc).unwrap();
        assert!(history.can_redo());

        history.redo(&mut doc).unwrap();
        assert_eq!(vec![20.0, 30.0], doc.widths);

        // The redo produced a *fresh* undo record; without one this would fail.
        history.undo(&mut doc).unwrap();
        assert_eq!(vec![10.0, 20.0, 30.0], doc.widths);
    }

    /// **The whole point of `Command::Batch`.** Two independent changes, run
    /// through one `execute`, come back with one undo — not two — and that
    /// one undo reverses both.
    #[test]
    fn a_batch_of_two_commands_undoes_together_in_one_step() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(
                Command::Batch {
                    commands: vec![
                        Command::SetPageRotation { index: 0, quarter_turns: 1 },
                        Command::SetPageRotation { index: 2, quarter_turns: 3 },
                    ],
                },
                &mut doc,
            )
            .unwrap();
        assert_eq!(doc.rotations, vec![1, 0, 3], "both rotations should have taken");

        history.undo(&mut doc).unwrap();
        assert_eq!(
            doc.rotations,
            vec![0, 0, 0],
            "one undo should have reversed both rotations together"
        );
        assert!(!history.can_undo(), "a batch is one undo entry, not two");
    }

    /// Undoing a batch reverses its commands in the opposite order they ran
    /// in — the same reasoning a multi-page removal already relies on.
    #[test]
    fn a_batch_undoes_its_commands_in_reverse_order() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(
                Command::Batch {
                    commands: vec![
                        Command::DeletePage { index: 0 },
                        // Deleting index 0 first shifts every later index down
                        // by one — deleting "index 0" a second time here is
                        // really the page that was originally at index 1.
                        Command::DeletePage { index: 0 },
                    ],
                },
                &mut doc,
            )
            .unwrap();
        assert_eq!(doc.widths, vec![30.0]);

        history.undo(&mut doc).unwrap();
        assert_eq!(
            doc.widths,
            vec![10.0, 20.0, 30.0],
            "reversing in the wrong order would restore the pages out of place"
        );
    }

    /// **All or nothing.** `CommandHistory::execute` only records a command
    /// that returns `Ok` — so a batch that fails partway through, without
    /// undoing what it already did, leaves that partial mutation sitting in
    /// the document with no undo record pointing back to it: applied, but
    /// permanent. Reported from use: on a page with one run whose text
    /// `SetTextRun`'s fast path refuses to touch, one Apply covering several
    /// other, unrelated paragraphs left every one of them changed with no
    /// way to undo any of it, and still reported the Apply as failed.
    #[test]
    fn a_batch_that_fails_partway_through_leaves_nothing_applied() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        doc.fail_next = true;
        let err = history.execute(
            Command::Batch {
                commands: vec![
                    Command::SetPageRotation { index: 0, quarter_turns: 1 },
                    Command::SetPageRotation { index: 2, quarter_turns: 3 },
                    Command::DeletePage { index: 1 },
                ],
            },
            &mut doc,
        );

        assert!(err.is_err(), "the batch should report the failing command's error");
        assert_eq!(
            doc.rotations,
            vec![0, 0, 0],
            "the two rotations that ran before the failure must be rolled back, not left applied"
        );
        assert_eq!(doc.widths, vec![10.0, 20.0, 30.0], "no page should have been touched");
        assert!(!history.can_undo(), "a failed batch is not a change and has nothing to undo");
    }

    /// A rotation is not its own inverse, so this catches an undo that merely
    /// replays the command it was meant to reverse.
    #[test]
    fn undoing_a_reorder_restores_the_original_order() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(
                Command::ReorderPages {
                    order: vec![1, 2, 0],
                },
                &mut doc,
            )
            .unwrap();
        assert_eq!(vec![30.0, 10.0, 20.0], doc.widths);

        history.undo(&mut doc).unwrap();
        assert_eq!(vec![10.0, 20.0, 30.0], doc.widths);
    }

    #[test]
    fn an_inserted_page_is_removed_again_by_undo() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0]);

        history
            .execute(
                Command::InsertBlankPage {
                    at: 1,
                    width_pt: 99.0,
                    height_pt: 100.0,
                                    fill: None,
                                    ruling: 0,
                },
                &mut doc,
            )
            .unwrap();
        assert_eq!(vec![10.0, 99.0, 20.0], doc.widths);

        history.undo(&mut doc).unwrap();
        assert_eq!(vec![10.0, 20.0], doc.widths);
    }

    #[test]
    fn a_new_edit_abandons_the_redo_branch() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(Command::DeletePage { index: 0 }, &mut doc)
            .unwrap();
        history.undo(&mut doc).unwrap();
        assert!(history.can_redo());

        history
            .execute(Command::DeletePage { index: 2 }, &mut doc)
            .unwrap();
        assert!(!history.can_redo());
    }

    /// **A batch is taken back as far as it can be.** Reported from use: undoing
    /// a pasted group stopped at a word that could not be found again — the
    /// picture reverted before it already gone, the words after it left on the
    /// page with nothing left to undo them by. A member that cannot be reverted
    /// is still reported; every other member is still reverted.
    #[test]
    fn a_batch_undo_reverts_every_member_it_can_and_reports_the_one_it_cannot() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);
        // `FakeDoc::remove_text` always fails: this word's undo cannot be done.
        let words = Annotation::Text {
            text: "108mm".into(),
            font: "Helvetica".into(),
            font_asset: None,
            size: 0.0,
            color: Color { r: 0, g: 0, b: 0, a: 255 },
            glyphs: Vec::new(),
            id: 7,
            restore: String::new(),
            frame: Vec::new(),
            frame_width: 0.0,
            scale_x: 1.0,
            more: Vec::new(),
            rules: Vec::new(),
        };
        history
            .execute(
                Command::Batch {
                    commands: vec![
                        Command::SetPageRotation { index: 0, quarter_turns: 1 },
                        Command::AddAnnotation { page_index: 1, annotation: words },
                        Command::SetPageRotation { index: 2, quarter_turns: 3 },
                    ],
                },
                &mut doc,
            )
            .unwrap();

        assert!(history.undo(&mut doc).is_err(), "the word that could not be taken back is still reported");
        assert_eq!(doc.rotations, vec![0, 0, 0], "both rotations are taken back, either side of the word that was not");
    }

    #[test]
    fn a_failed_command_is_not_recorded_and_keeps_the_redo_branch() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(Command::DeletePage { index: 0 }, &mut doc)
            .unwrap();
        history.undo(&mut doc).unwrap();

        doc.fail_next = true;
        assert!(history
            .execute(Command::DeletePage { index: 0 }, &mut doc)
            .is_err());

        assert!(!history.can_undo(), "a failed edit must not be undoable");
        assert!(history.can_redo(), "and must not discard the redo branch");
    }

    #[test]
    fn the_stack_is_bounded_and_drops_the_oldest() {
        let mut history = CommandHistory::new(2);
        let mut doc = FakeDoc::with_pages(&[1.0, 2.0, 3.0, 4.0, 5.0]);

        for _ in 0..4 {
            history
                .execute(Command::DeletePage { index: 0 }, &mut doc)
                .unwrap();
        }

        let mut undone = 0;
        while history.undo(&mut doc).unwrap().is_some() {
            undone += 1;
        }
        assert_eq!(2, undone);
    }

    #[test]
    fn descriptions_come_from_the_top_of_each_stack() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0]);

        history
            .execute(Command::DeletePage { index: 1 }, &mut doc)
            .unwrap();
        assert_eq!(
            Some("Delete page 2".to_string()),
            history.undo_description()
        );
        assert_eq!(None, history.redo_description());

        history.undo(&mut doc).unwrap();
        assert_eq!(None, history.undo_description());
        assert_eq!(
            Some("Delete page 2".to_string()),
            history.redo_description()
        );
    }

    /// A script is intent alone. If undo records ever leaked into one, replaying
    /// it against a second document would insert the first document's pages.
    #[test]
    fn a_script_carries_intent_and_nothing_else() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0, 30.0]);

        history
            .execute(Command::DeletePage { index: 2 }, &mut doc)
            .unwrap();
        history
            .execute(
                Command::SetPageRotation {
                    index: 0,
                    quarter_turns: 1,
                },
                &mut doc,
            )
            .unwrap();

        let script = history.as_script();
        assert_eq!(
            vec![
                Command::DeletePage { index: 2 },
                Command::SetPageRotation {
                    index: 0,
                    quarter_turns: 1
                },
            ],
            script,
        );

        // And it survives a trip through the wire, which is the point of it.
        let json = serde_json::to_string(&script).unwrap();
        let back: Vec<Command> = serde_json::from_str(&json).unwrap();
        assert_eq!(script, back);
    }

    #[test]
    fn execute_reports_the_pages_whose_rasters_are_now_stale() {
        let mut history = CommandHistory::default();
        let mut doc = FakeDoc::with_pages(&[10.0, 20.0]);

        let affected = history
            .execute(
                Command::SetPageRotation {
                    index: 1,
                    quarter_turns: 2,
                },
                &mut doc,
            )
            .unwrap();
        assert_eq!(vec![1], affected);
    }
}
