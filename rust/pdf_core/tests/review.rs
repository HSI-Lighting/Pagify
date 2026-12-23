//! The list of comments: answers, statuses, check marks, shapes and attached files,
//! before a save, after one, and to another reader.

mod harness;
use harness::{serial, skip_without_pdfium};

use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Annotation, Color, CommentKind, Document, DocumentMut, Point, Rect};
use pdf_core::pdf::review::{self, Answer, Comment, Status};

const RED: Color = Color { r: 214, g: 48, b: 49, a: 255 };

fn open(name: &str) -> PdfiumDocument {
    PdfiumDocument::open_path(harness::fixture_path(name).to_str().expect("path"), None).expect("open")
}

fn saved(doc: &mut PdfiumDocument, signed: bool) -> (PdfiumDocument, Vec<u8>) {
    let mut bytes = Vec::new();
    if signed {
        doc.save_incremental(&mut bytes).expect("save");
    } else {
        doc.save_full_copy(&mut bytes).expect("save");
    }
    (PdfiumDocument::open_bytes(bytes.clone(), None).expect("reopen"), bytes)
}

fn listed(doc: &PdfiumDocument) -> Vec<Comment> {
    review::read(doc.plain_bytes().expect("bytes")).expect("read")
}

fn has(bytes: &[u8], what: &str) -> bool {
    bytes.windows(what.len()).any(|w| w == what.as_bytes())
}

fn note(left: f32, says: &str) -> Annotation {
    Annotation::Note { rect: Rect { left, top: 40.0, right: left + 20.0, bottom: 60.0 }, contents: says.into(), color: RED }
}

fn add(annotation: Annotation) -> Command {
    Command::AddAnnotation { page_index: 0, annotation }
}

fn answer(index: usize, answer: Answer) -> Command {
    Command::AnswerComment { page_index: 0, index, answer }
}

#[test]
fn answers_statuses_and_check_marks_are_kept_and_undone() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    review::set_author("Ana");
    for signed in [false, true] {
        let mut doc = open(if signed { "rsa-signed.pdf" } else { "single-page.pdf" });
        let mut history = CommandHistory::new(50);
        let before = listed(&doc).len();
        let mut run = |command: Command, doc: &mut PdfiumDocument| history.execute(command, doc).expect("run");
        run(add(note(40.0, "First")), &mut doc);
        run(add(note(80.0, "Second")), &mut doc);
        let at = |doc: &PdfiumDocument, says: &str| listed(doc).into_iter().find(|c| c.text == says).expect("listed");
        let first = at(&doc, "First").index;
        run(answer(first, Answer::Words("Why?".into())), &mut doc);
        let why = at(&doc, "First").replies[0].index;
        run(answer(why, Answer::Words("Because".into())), &mut doc);
        run(answer(first, Answer::Status(Status::Accepted)), &mut doc);
        run(answer(first, Answer::Status(Status::Completed)), &mut doc);
        run(answer(first, Answer::Checked(true)), &mut doc);

        let check = |doc: &PdfiumDocument, when: &str| {
            let list = listed(doc);
            assert_eq!(list.len(), before + 2, "{when}: an answer is listed as a comment");
            let one = at(doc, "First");
            assert_eq!((one.author.as_str(), one.kind.as_str()), ("Ana", "Note"), "{when}");
            assert!(one.when.is_some_and(|w| w > 1_700_000_000), "{when}: no date");
            let said: Vec<(&str, usize)> = one.replies.iter().map(|r| (r.text.as_str(), r.depth)).collect();
            assert_eq!(said, [("Why?", 0), ("Because", 1)], "{when}");
            assert_eq!(one.status(), Status::Completed, "{when}");
            assert_eq!(one.history.iter().map(|h| h.0).collect::<Vec<_>>(), [Status::Accepted, Status::Completed]);
            assert!(one.checked, "{when}: not checked");
            let two = at(doc, "Second");
            assert!(two.replies.is_empty() && !two.checked && two.status() == Status::None, "{when}");
            // Only the two notes can be clicked.
            let notes = doc.annotations(0).expect("marks").into_iter().filter(|m| matches!(m.annotation, Annotation::Note { .. }));
            assert_eq!(notes.filter(|n| matches!(&n.annotation, Annotation::Note { contents, .. } if contents != "First" && contents != "Second")).count(), 0, "{when}");
        };
        check(&doc, "before a save");
        let (mut again, bytes) = saved(&mut doc, signed);
        assert!(has(&bytes, "/IRT") && has(&bytes, "/StateModel"), "signed {signed}: not tied");
        check(&again, "after a save");
        let (third, _) = saved(&mut again, signed);
        check(&third, "after two saves");

        for _ in 0..5 {
            history.undo(&mut doc).expect("undo");
        }
        let one = at(&doc, "First");
        assert!(one.replies.is_empty() && one.history.is_empty() && !one.checked, "undo left an answer");

        // Taken off with all that was said to it, and all of it back.
        if !signed {
            let mut history = CommandHistory::new(5);
            let index = at(&again, "First").index;
            history.execute(Command::DropComment { page_index: 0, index }, &mut again).expect("drop");
            let left = listed(&again);
            assert_eq!(left.len(), before + 1);
            assert_eq!(again.annotations(0).expect("marks").len(), doc.annotations(0).expect("marks").len() - 1);
            history.undo(&mut again).expect("undo");
            check(&again, "after undoing a deletion");
        }
    }
}

/// A plain erase keeps no answers, but who and when come back with it.
#[test]
fn an_erased_comment_comes_back_as_its_makers() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    review::set_author("Ana");
    let mut doc = open("single-page.pdf");
    let mut history = CommandHistory::new(5);
    let highlight =
        Annotation::Highlight { rects: vec![Rect { left: 40.0, top: 40.0, right: 90.0, bottom: 52.0 }], color: RED };
    let index = match history.execute(add(highlight), &mut doc) {
        Ok(_) => listed(&doc)[0].index,
        Err(e) => panic!("{e}"),
    };
    history.execute(Command::RewordComment { page_index: 0, index, text: "look here".into() }, &mut doc).expect("reword");
    let was = listed(&doc);
    review::set_author("Ben");
    history.execute(Command::RemoveAnnotation { page_index: 0, index }, &mut doc).expect("erase");
    assert!(listed(&doc).is_empty());
    history.undo(&mut doc).expect("undo");
    assert_eq!(listed(&doc), was);
    review::set_author("Ana");
}

#[test]
fn shapes_are_the_standard_kinds_and_change_where_they_are() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let p = |x: f32, y: f32| Point { x, y };
    let ring = [p(60.0, 300.0), p(160.0, 300.0), p(160.0, 380.0), p(60.0, 380.0)];
    let all = [
        (CommentKind::Rectangle, vec![p(20.0, 20.0), p(80.0, 60.0)], "Rectangle", "/Square"),
        (CommentKind::Oval, vec![p(100.0, 20.0), p(180.0, 60.0)], "Oval", "/Circle"),
        (CommentKind::Polygon, vec![p(20.0, 80.0), p(80.0, 80.0), p(50.0, 120.0)], "Polygon", "/Vertices"),
        (CommentKind::Cloud, ring.to_vec(), "Cloud", "/PolygonCloud"),
        (CommentKind::Arrow, vec![p(100.0, 80.0), p(180.0, 120.0)], "Arrow", "/ClosedArrow"),
        (CommentKind::Line, vec![p(100.0, 130.0), p(180.0, 130.0)], "Line", "/L["),
        (CommentKind::PolyLine, vec![p(20.0, 200.0), p(60.0, 240.0), p(100.0, 200.0)], "PolyLine", "/PolyLine"),
    ];
    for signed in [false, true] {
        let mut doc = open(if signed { "rsa-signed.pdf" } else { "single-page.pdf" });
        let mut history = CommandHistory::new(50);
        let before = listed(&doc).len();
        let first = doc.annotations(0).expect("marks").len();
        for (what, at, ..) in &all {
            let shape = Annotation::shape(*what, at, RED, 2.0).expect("a shape");
            history.execute(add(shape), &mut doc).expect("draw");
        }
        let kinds = |doc: &PdfiumDocument| -> Vec<String> { listed(doc).into_iter().skip(before).map(|c| c.kind).collect() };
        let wanted: Vec<&str> = all.iter().map(|a| a.2).collect();
        assert_eq!(kinds(&doc), wanted);
        let made: Vec<Annotation> = doc.annotations(0).expect("marks").into_iter().skip(first).map(|m| m.annotation).collect();

        let (mut again, bytes) = saved(&mut doc, signed);
        for (.., tag) in &all {
            assert!(has(&bytes, tag) || has(&bytes, &tag.replace('[', " [")), "signed {signed}: no {tag}");
        }
        if let Some(dir) = std::env::var_os("PAGIFY_KEEP_MEASURED") {
            std::fs::write(std::path::Path::new(&dir).join(format!("shapes-{signed}.pdf")), &bytes).expect("keep");
        }
        assert_eq!(kinds(&again), wanted, "after a save");
        let read: Vec<Annotation> = again.annotations(0).expect("marks").into_iter().skip(first).map(|m| m.annotation).collect();
        assert_eq!(read, made, "not read back as drawn");

        // Moved with an answer to it: the answer stays with it, and the file says the new place.
        let line = listed(&again).into_iter().find(|c| c.kind == "Line").expect("line");
        let mut history = CommandHistory::new(5);
        history.execute(answer(line.index, Answer::Words("mine".into())), &mut again).expect("answer");
        let moved = Annotation::shape(CommentKind::Line, &[p(111.0, 150.0), p(191.0, 150.0)], RED, 4.0).expect("a line");
        let redraw = Command::RedrawComment { page_index: 0, index: line.index, annotation: moved };
        history.execute(redraw, &mut again).expect("redraw");
        let (third, bytes) = saved(&mut again, signed);
        let now = listed(&third).into_iter().find(|c| c.kind == "Line").expect("line");
        assert_eq!((now.index, now.replies.len(), now.author.as_str()), (line.index, 1, line.author.as_str()));
        assert!((now.rect[0] - line.rect[0] - 10.0).abs() < 0.1, "it did not move: {:?} {:?}", now.rect, line.rect);
        assert!(has(&bytes, "111 ") && has(&bytes, "191 "), "its ends are where they were");
        history.undo(&mut again).expect("undo");
        let back = again.annotations(0).expect("marks").into_iter().find(|m| m.index == line.index).expect("there");
        assert!(made.contains(&back.annotation), "undo did not put it back");
    }
}

/// What cannot be drawn where it is keeps its answers too.
#[test]
fn a_text_box_drawn_again_keeps_its_answers() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    review::set_author("Ana");
    let boxed = |left: f32| Annotation::Comment {
        what: CommentKind::Textbox,
        rect: Rect { left, top: 20.0, right: left + 80.0, bottom: 50.0 },
        points: Vec::new(),
        text: "Hi".into(),
        color: RED,
        words: Vec::new(),
        rules: Vec::new(),
        look: String::new(),
    };
    let mut doc = open("single-page.pdf");
    let mut history = CommandHistory::new(9);
    history.execute(add(boxed(20.0)), &mut doc).expect("place");
    let index = listed(&doc)[0].index;
    history.execute(answer(index, Answer::Status(Status::Rejected)), &mut doc).expect("answer");
    let (mut doc, _) = saved(&mut doc, false);
    let was = listed(&doc);
    assert_eq!((was.len(), was[0].status()), (1, Status::Rejected));
    review::set_author("Ben");
    let mut history = CommandHistory::new(9);
    let redraw = Command::RedrawComment { page_index: 0, index: was[0].index, annotation: boxed(60.0) };
    history.execute(redraw, &mut doc).expect("redraw");
    let check = |doc: &PdfiumDocument| {
        let now = listed(doc);
        assert_eq!((now.len(), now[0].status(), now[0].author.as_str()), (1, Status::Rejected, "Ana"));
    };
    check(&doc);
    let (again, _) = saved(&mut doc, false);
    check(&again);
    history.undo(&mut doc).expect("undo");
    check(&doc);
    review::set_author("Ana");
}

#[test]
fn an_attached_file_comes_back_whole() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let data: Vec<u8> = (0..70_000u32).map(|n| (n * 7 % 251) as u8).collect();
    for signed in [false, true] {
        let mut doc = open(if signed { "rsa-signed.pdf" } else { "single-page.pdf" });
        let mut history = CommandHistory::new(9);
        let attach = Command::AttachFile { page_index: 0, at: Point { x: 50.0, y: 50.0 }, name: "نقشه 1.dwg".into(), data: data.clone() };
        history.execute(attach, &mut doc).expect("attach");
        let find = |doc: &PdfiumDocument| listed(doc).into_iter().find(|c| c.kind == "File").expect("listed");
        assert_eq!(doc.attached_file(0, find(&doc).index).expect("read"), ("نقشه 1.dwg".to_owned(), data.clone()));
        let (mut again, bytes) = saved(&mut doc, signed);
        assert!(has(&bytes, "/PushPin") && (signed || !has(&bytes, "PagifyIcon")), "signed {signed}: no icon name");
        let index = find(&again).index;
        assert_eq!(again.attached_file(0, index).expect("read").1, data, "signed {signed}");
        if let Some(dir) = std::env::var_os("PAGIFY_KEEP_MEASURED") {
            std::fs::write(std::path::Path::new(&dir).join(format!("file-{signed}.pdf")), &bytes).expect("keep");
        }
        history.undo(&mut doc).expect("undo");
        assert!(listed(&doc).iter().all(|c| c.kind != "File"));
        if !signed {
            let mut history = CommandHistory::new(9);
            history.execute(Command::DropComment { page_index: 0, index }, &mut again).expect("drop");
            assert!(listed(&again).iter().all(|c| c.kind != "File"));
            history.undo(&mut again).expect("undo");
            assert_eq!(again.attached_file(0, find(&again).index).expect("read").1, data, "undo lost the file");
        }
    }
}
