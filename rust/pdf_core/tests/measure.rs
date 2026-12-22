//! The scale a page is measured at, kept in the file.
//!
//! ```text
//! PAGIFY_PDFIUM_LIB=<pdfium> cargo test --release --test measure
//! ```

mod harness;
use harness::{serial, skip_without_pdfium};

use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Annotation, Color, CommentKind, Document, DocumentMut, Glyph, MeasureKind, Point, Rect, TextPart};

/// A factor no 32-bit float can hold.
const FACTOR: f64 = 5.0 / 141.732_283_464_566_93;

fn open(name: &str) -> PdfiumDocument {
    PdfiumDocument::open_path(harness::fixture_path(name).to_str().expect("path"), None).expect("open")
}

fn set(pages: &[usize], factor: f64, unit: &str) -> Command {
    Command::SetPageScale { pages: pages.to_vec(), units_per_point: factor, unit: unit.into() }
}

fn saved(doc: &mut PdfiumDocument) -> PdfiumDocument {
    let mut bytes = Vec::new();
    doc.save_full_copy(&mut bytes).expect("save");
    PdfiumDocument::open_bytes(bytes, None).expect("reopen")
}

/// Each page's one scale, or `None`.
fn scales(doc: &PdfiumDocument) -> Vec<Option<(f64, String)>> {
    doc.page_scales()
        .expect("read")
        .into_iter()
        .map(|page| page.last().map(|s| (s.units_per_point, s.unit.clone())))
        .collect()
}

#[test]
fn a_scale_comes_back_to_the_last_digit_after_two_saves() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("pages-ladder.pdf");
    assert!(scales(&doc).iter().all(Option::is_none), "the fixture already has one");
    let mut history = CommandHistory::new(20);
    history.execute(set(&[1], FACTOR, "متر"), &mut doc).expect("set");

    let mut again = saved(&mut doc);
    let again = saved(&mut again);
    let found = scales(&again);
    assert_eq!(found[1], Some((FACTOR, "متر".into())), "not exact");
    assert!(found.iter().enumerate().all(|(i, s)| i == 1 || s.is_none()), "it leaked onto another page");
}

#[test]
fn a_scale_follows_its_page_and_undo_puts_the_old_one_back() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("pages-ladder.pdf");
    let mut history = CommandHistory::new(20);
    history.execute(set(&[0], 0.5, "m"), &mut doc).expect("set");
    history.execute(set(&[0], FACTOR, "ft"), &mut doc).expect("set again");
    history.execute(Command::ReorderPages { order: vec![1, 0, 2, 3, 4] }, &mut doc).expect("move");
    assert_eq!(scales(&doc)[1], Some((FACTOR, "ft".into())), "it stayed behind");
    assert_eq!(scales(&doc)[0], None);

    history.execute(Command::DeletePage { index: 1 }, &mut doc).expect("delete");
    history.undo(&mut doc).expect("undo the delete");
    assert_eq!(scales(&doc)[1], Some((FACTOR, "ft".into())), "deleting and undoing lost it");

    history.undo(&mut doc).expect("undo the move");
    history.undo(&mut doc).expect("undo the second scale");
    assert_eq!(scales(&doc)[0], Some((0.5, "m".into())));
    history.undo(&mut doc).expect("undo the first scale");
    assert_eq!(scales(&doc)[0], None);
    history.redo(&mut doc).expect("redo");
    assert_eq!(scales(&doc)[0], Some((0.5, "m".into())));
}

/// Setting a scale on a signed document adds to it; it does not break it.
#[test]
fn a_scale_on_a_signed_document_leaves_the_signature_good() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("rsa-signed.pdf");
    let original = harness::fixture_bytes("rsa-signed.pdf");
    CommandHistory::new(20).execute(set(&[0], FACTOR, "m"), &mut doc).expect("set");
    let mut bytes = Vec::new();
    doc.save_incremental(&mut bytes).expect("save");
    assert!(bytes.starts_with(&original), "the signed bytes moved");
    let again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
    assert_eq!(scales(&again)[0], Some((FACTOR, "m".into())));
}

/// A mark placed after signing is not in the signed bytes, which is what an
/// edit to a signed document starts from.
#[test]
fn a_scale_on_a_signed_document_keeps_marks_not_saved_yet() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("rsa-signed.pdf");
    let original = harness::fixture_bytes("rsa-signed.pdf");
    let before = doc.annotations(0).expect("read").len();
    let rect = Rect { left: 20.0, top: 20.0, right: 90.0, bottom: 40.0 };
    let color = Color { r: 255, g: 235, b: 0, a: 255 };
    doc.add_annotation(0, &Annotation::Highlight { rects: vec![rect], color }).expect("highlight");
    CommandHistory::new(20).execute(set(&[0], FACTOR, "m"), &mut doc).expect("set");
    assert_eq!(doc.annotations(0).expect("read").len(), before + 1, "the highlight was lost");

    let mut bytes = Vec::new();
    doc.save_incremental(&mut bytes).expect("save");
    assert!(bytes.starts_with(&original), "the signed bytes moved");
    let again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
    assert_eq!(again.annotations(0).expect("read").len(), before + 1, "the highlight was not saved");
    assert_eq!(scales(&again)[0], Some((FACTOR, "m".into())));
}

#[test]
fn nonsense_scales_are_refused_and_change_nothing() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("pages-ladder.pdf");
    let mut history = CommandHistory::new(20);
    for bad in [set(&[0], 0.0, "m"), set(&[0], f64::NAN, "m"), set(&[0], 1.0, " "), set(&[99], 1.0, "m")] {
        assert!(history.execute(bad.clone(), &mut doc).is_err(), "{bad:?}");
    }
    assert!(scales(&doc).iter().all(Option::is_none));
}

fn highlight(doc: &mut PdfiumDocument) {
    let rect = Rect { left: 20.0, top: 20.0, right: 90.0, bottom: 40.0 };
    let color = Color { r: 255, g: 235, b: 0, a: 255 };
    doc.add_annotation(0, &Annotation::Highlight { rects: vec![rect], color }).expect("highlight");
}

/// Any edit, not only a scale: it started from bytes the mark was not in.
#[test]
fn editing_a_signed_document_keeps_marks_not_saved_yet() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("rsa-signed.pdf");
    let original = harness::fixture_bytes("rsa-signed.pdf");
    let before = doc.annotations(0).expect("read").len();
    highlight(&mut doc);
    let area = Rect { left: 200.0, top: 200.0, right: 220.0, bottom: 220.0 };
    doc.whiteout(0, area, Color { r: 255, g: 255, b: 255, a: 255 }).expect("whiteout");
    assert_eq!(doc.annotations(0).expect("read").len(), before + 1, "the highlight was lost");
    let mut bytes = Vec::new();
    doc.save_incremental(&mut bytes).expect("save");
    assert!(bytes.starts_with(&original), "the signed bytes moved");
}

/// Signing keeps its bytes to be written verbatim. A mark made before that
/// save was left out of the file, and the document said it was saved.
#[test]
fn a_mark_made_between_signing_and_saving_is_saved() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("single-page.pdf");
    let p12 = harness::fixture_bytes("test-signer-sm2.p12");
    doc.sign_document(&p12, "pagify", &pdf_core::pdf::sign::Reason::default()).expect("sign");
    let before = doc.annotations(0).expect("read").len();
    highlight(&mut doc);
    let mut bytes = Vec::new();
    doc.save_incremental(&mut bytes).expect("save");
    let file = pdf_core::pdf::File::parse(&bytes).expect("parse");
    let checked = pdf_core::pdf::validate::check(&file, &bytes).expect("check");
    // Good over what was signed, with something added since.
    assert_eq!(checked.len(), 1);
    assert!(
        matches!(checked[0].verdict, pdf_core::pdf::validate::Verdict::Incomplete { .. }),
        "{:?}",
        checked[0]
    );
    let again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
    assert_eq!(again.annotations(0).expect("read").len(), before + 1, "the highlight was not saved");
}

fn measurement(kind: MeasureKind, points: &[(f32, f32)], label: &str) -> Annotation {
    Annotation::Measure {
        what: kind,
        points: points.iter().map(|&(x, y)| Point { x, y }).collect(),
        label: label.into(),
        color: Color { r: 220, g: 30, b: 30, a: 255 },
        width: 1.0,
        units_per_point: FACTOR,
        unit: "m".into(),
        turns: 0,
    }
}

fn three() -> [Annotation; 3] {
    [
        measurement(MeasureKind::Distance, &[(50.0, 100.0), (200.0, 100.0)], "5.292 m"),
        measurement(MeasureKind::Perimeter, &[(50.0, 150.0), (150.0, 150.0), (150.0, 200.0)], "5.292 m"),
        measurement(MeasureKind::Area, &[(50.0, 230.0), (150.0, 230.0), (150.0, 290.0)], "3.733 m²"),
    ]
}

/// What another program finds: the standard annotations, not stamps.
#[test]
fn measurements_are_saved_as_the_standard_dimension_comments() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    for signed in [false, true] {
        let mut doc = open(if signed { "rsa-signed.pdf" } else { "single-page.pdf" });
        let before = doc.annotations(0).expect("read").len();
        let mut history = CommandHistory::new(20);
        for mark in three() {
            history.execute(Command::AddAnnotation { page_index: 0, annotation: mark }, &mut doc).expect("place");
        }
        let read = |doc: &PdfiumDocument| -> Vec<Annotation> {
            doc.annotations(0).expect("read").into_iter().skip(before).map(|m| m.annotation).collect()
        };
        assert_eq!(read(&doc), three(), "not read back as placed (signed: {signed})");

        let mut bytes = Vec::new();
        if signed {
            doc.save_incremental(&mut bytes).expect("save");
            assert!(bytes.starts_with(&harness::fixture_bytes("rsa-signed.pdf")), "the signed bytes moved");
        } else {
            let none = |_: &str| None;
            doc.save_full_copy_with_fixups(&mut bytes, &pdf_core::document::SaveFixups { find_face: &none })
                .expect("save");
        }
        if let Ok(to) = std::env::var("PAGIFY_KEEP_MEASURED") {
            std::fs::write(format!("{to}/measured-{signed}.pdf"), &bytes).expect("keep");
        }
        for wanted in ["/LineDimension", "/PolyLineDimension", "/PolygonDimension", "/ClosedArrow"] {
            assert!(bytes.windows(wanted.len()).any(|w| w == wanted.as_bytes()), "no {wanted} (signed: {signed})");
        }
        let inline = b"/Annots[<<";
        assert!(signed || !bytes.windows(inline.len()).any(|w| w == inline), "a measurement has no object of its own");
        let again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
        assert_eq!(read(&again), three(), "not read back after the save (signed: {signed})");
        assert_eq!(again.measured_pages().expect("pages"), vec![0]);
    }
}

/// Erasing one that was saved, and undoing that, gives it back whole.
#[test]
fn a_saved_measurement_can_be_erased_and_brought_back() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("single-page.pdf");
    let [mark, ..] = three();
    doc.add_annotation(0, &mark).expect("place");
    let mut again = saved(&mut doc);
    let mut history = CommandHistory::new(20);
    history.execute(Command::RemoveAnnotation { page_index: 0, index: 0 }, &mut again).expect("erase");
    assert!(again.annotations(0).expect("read").is_empty());
    assert!(again.measured_pages().expect("pages").is_empty());
    history.undo(&mut again).expect("undo");
    let back = saved(&mut again);
    assert_eq!(back.annotations(0).expect("read")[0].annotation, mark);
}

/// A line's ends, a rectangle's corners, a curve's ends but not its handles, and
/// all of it where a form puts it.
#[test]
fn the_ends_of_the_lines_a_page_draws_are_found() {
    let _g = serial();
    let Some(()) = skip_without_pdfium() else { return };
    let form = "0 0 m 10 0 l S";
    let page = "10 20 m 110 20 l S 50 50 30 40 re S 10 100 m 20 199 90 199 100 100 c S q 2 0 0 2 120 60 cm /F Do Q";
    let pdf = format!(
        "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
         3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R/Resources<</XObject<</F 5 0 R>>>>>>endobj\n\
         4 0 obj<</Length {}>>stream\n{page}\nendstream endobj\n\
         5 0 obj<</Type/XObject/Subtype/Form/BBox[0 0 10 10]/Length {}>>stream\n{form}\nendstream endobj\n\
         trailer<</Root 1 0 R/Size 6>>\n%%EOF",
        page.len(),
        form.len()
    );
    let doc = PdfiumDocument::open_bytes(pdf.into_bytes(), None).expect("open");
    let mut ends: Vec<(i32, i32)> =
        doc.line_ends(0).expect("read").iter().map(|p| (p.x.round() as i32, p.y.round() as i32)).collect();
    ends.sort_unstable();
    ends.dedup();
    assert_eq!(
        ends,
        [(10, 100), (10, 180), (50, 110), (50, 150), (80, 110), (80, 150), (100, 100), (110, 180), (120, 140), (140, 140)]
    );
}

fn comment(what: CommentKind, rect: Rect, points: &[(f32, f32)], says: &str) -> Annotation {
    let ink = Color { r: 220, g: 30, b: 30, a: 255 };
    let glyphs = says
        .chars()
        .enumerate()
        .map(|(i, c)| Glyph { ch: c.into(), id: 0, x: rect.left + 4.0 + i as f32 * 7.0, y: rect.top + 14.0, radians: 0.0 })
        .collect();
    let drawn = !matches!(what, CommentKind::Insert | CommentKind::Replace | CommentKind::Article);
    let part = TextPart { font: "Helvetica".into(), font_asset: None, size: 12.0, color: ink, glyphs, scale_x: 1.0 };
    Annotation::Comment {
        what,
        rect,
        points: points.iter().map(|&(x, y)| Point { x, y }).collect(),
        text: says.into(),
        color: ink,
        words: if drawn { vec![part] } else { Vec::new() },
        rules: Vec::new(),
        look: "as set".into(),
    }
}

/// Each comment is the annotation other programs know it as, reads back as it was
/// placed, and can be erased and put back, on a signed file too.
#[test]
fn comments_are_saved_as_the_standard_kinds() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    for signed in [false, true] {
        let mut doc = open(if signed { "rsa-signed.pdf" } else { "single-page.pdf" });
        let mut history = CommandHistory::new(20);
        let at = |left: f32, top: f32, w: f32, h: f32| Rect { left, top, right: left + w, bottom: top + h };
        let placed = [
            comment(CommentKind::Textbox, at(20.0, 20.0, 120.0, 30.0), &[], "Check this"),
            comment(CommentKind::Callout, at(60.0, 70.0, 100.0, 24.0), &[(20.0, 120.0), (40.0, 82.0), (60.0, 82.0)], "This one"),
            comment(CommentKind::Stamp, at(20.0, 140.0, 110.0, 24.0), &[], "Not Approved"),
            comment(CommentKind::Insert, at(20.0, 170.0, 8.0, 8.0), &[(20.0, 178.0), (24.0, 170.0), (28.0, 178.0)], "\u{633}\u{644}\u{627}\u{645}"),
            Annotation::StrikeOut { rects: vec![at(50.0, 170.0, 40.0, 10.0)], color: Color { r: 214, g: 48, b: 49, a: 255 } },
            comment(CommentKind::Replace, at(90.0, 172.0, 8.0, 8.0), &[(90.0, 180.0), (94.0, 172.0), (98.0, 180.0)], "better"),
        ];
        let before = doc.annotations(0).expect("read").len();
        for annotation in &placed {
            history.execute(Command::AddAnnotation { page_index: 0, annotation: annotation.clone() }, &mut doc).expect("place");
        }
        let read = |doc: &PdfiumDocument| -> Vec<Annotation> {
            doc.annotations(0).expect("read").into_iter().skip(before).map(|m| m.annotation).collect()
        };
        let comments = |marks: Vec<Annotation>| -> Vec<Annotation> {
            marks.into_iter().filter(|m| matches!(m, Annotation::Comment { .. })).collect()
        };
        let wanted = comments(placed.to_vec());
        assert_eq!(comments(read(&doc)), wanted, "signed {signed}: not read back before a save");

        let mut bytes = Vec::new();
        if signed {
            doc.save_incremental(&mut bytes).expect("save");
        } else {
            doc.save_full_copy(&mut bytes).expect("save");
        }
        if let Some(dir) = std::env::var_os("PAGIFY_KEEP_MEASURED") {
            std::fs::write(std::path::Path::new(&dir).join(format!("comments-{signed}.pdf")), &bytes).expect("keep");
        }
        let has = |what: &str| bytes.windows(what.len()).any(|w| w == what.as_bytes());
        for what in ["/FreeText", "/FreeTextCallout", "/NotApproved", "/Insert#20Text", "/StrikeOutTextEdit", "/IRT"] {
            assert!(has(what), "signed {signed}: no {what} in the saved file");
        }

        let mut again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
        assert_eq!(comments(read(&again)), wanted, "signed {signed}: not read back after a save");

        let mut history = CommandHistory::new(20);
        let index = again.annotations(0).expect("read")[before].index;
        history.execute(Command::RemoveAnnotation { page_index: 0, index }, &mut again).expect("erase");
        assert_eq!(comments(read(&again)).len(), wanted.len() - 1);
        history.undo(&mut again).expect("undo");
        assert_eq!(comments(read(&again)).len(), wanted.len());
    }
}

/// Moved in place, before a save and after one: the words go with the box, undo
/// brings it back, and what another program hung on it is still there.
#[test]
fn a_comment_is_moved_in_place() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("single-page.pdf");
    let mut history = CommandHistory::new(20);
    let rect = Rect { left: 20.0, top: 20.0, right: 140.0, bottom: 50.0 };
    let note = Annotation::Note { rect: Rect { left: 20.0, top: 80.0, right: 40.0, bottom: 100.0 }, contents: "n".into(), color: Color { r: 1, g: 2, b: 3, a: 255 } };
    for annotation in [comment(CommentKind::Textbox, rect, &[], "Check this"), note,
        Annotation::Highlight { rects: vec![rect], color: Color { r: 255, g: 224, b: 102, a: 128 } }] {
        history.execute(Command::AddAnnotation { page_index: 0, annotation }, &mut doc).expect("place");
    }
    let place = |doc: &PdfiumDocument, n: usize| match &doc.annotations(0).expect("read")[n].annotation {
        Annotation::Comment { rect, words, .. } => (rect.left, rect.top, words[0].glyphs[0].x - rect.left),
        Annotation::Note { rect, .. } => (rect.left, rect.top, 0.0),
        other => panic!("{other:?}"),
    };
    let near = |a: (f32, f32, f32), b: (f32, f32, f32)| assert!((a.0 - b.0).abs() < 0.05 && (a.1 - b.1).abs() < 0.05 && (a.2 - b.2).abs() < 0.05, "{a:?} {b:?}");
    let by = Point { x: 30.0, y: 12.0 };
    for saved in [false, true] {
        if saved {
            let mut bytes = Vec::new();
            doc.save_full_copy(&mut bytes).expect("save");
            doc = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
            history = CommandHistory::new(20);
        }
        for n in [0, 1] {
            let before = place(&doc, n);
            history.execute(Command::MoveComment { page_index: 0, index: n, by }, &mut doc).expect("move");
            near(place(&doc, n), (before.0 + 30.0, before.1 + 12.0, before.2));
            history.undo(&mut doc).expect("undo");
            near(place(&doc, n), before);
            history.redo(&mut doc).expect("redo");
        }
        assert!(history.execute(Command::MoveComment { page_index: 0, index: 2, by }, &mut doc).is_err(), "a highlight was moved");
    }
    let mut bytes = Vec::new();
    doc.save_full_copy(&mut bytes).expect("save");
    let again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
    near(place(&again, 0), (80.0, 44.0, 4.0));
    near(place(&again, 1), (80.0, 104.0, 0.0));
}

/// Reworded in place, before the first save and after it; undo says the old words.
#[test]
fn a_note_and_a_caret_are_reworded_in_place() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("single-page.pdf");
    let mut history = CommandHistory::new(20);
    let rect = Rect { left: 20.0, top: 80.0, right: 40.0, bottom: 100.0 };
    let color = Color { r: 1, g: 2, b: 3, a: 255 };
    let note = Annotation::Note { rect, contents: "nota".into(), color };
    let caret = comment(CommentKind::Insert, rect, &[(20.0, 100.0), (30.0, 80.0), (40.0, 100.0)], "nota");
    for annotation in [note, caret, comment(CommentKind::Textbox, rect, &[], "drawn")] {
        history.execute(Command::AddAnnotation { page_index: 0, annotation }, &mut doc).expect("place");
    }
    let says = |doc: &PdfiumDocument, n: usize| match &doc.annotations(0).expect("read")[n].annotation {
        Annotation::Note { contents, .. } => contents.clone(),
        Annotation::Comment { text, look, .. } => {
            assert_eq!(look, "as set");
            text.clone()
        }
        other => panic!("{other:?}"),
    };
    for (from, to) in [("nota", "note <1>"), ("note <1>", "یادداشت")] {
        for n in [0, 1] {
            assert_eq!(says(&doc, n), from);
            history.execute(Command::RewordComment { page_index: 0, index: n, text: to.into() }, &mut doc).expect("reword");
            assert_eq!(says(&doc, n), to);
            history.undo(&mut doc).expect("undo");
            assert_eq!(says(&doc, n), from);
            history.redo(&mut doc).expect("redo");
        }
        let drawn = Command::RewordComment { page_index: 0, index: 2, text: to.into() };
        assert!(history.execute(drawn, &mut doc).is_err(), "it would still show the old words");
        let mut bytes = Vec::new();
        doc.save_full_copy(&mut bytes).expect("save");
        doc = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
        history = CommandHistory::new(20);
        assert_eq!((says(&doc, 0), says(&doc, 1), says(&doc, 2)), (to.into(), to.into(), "drawn".into()));
    }
}

/// A lock seals what is over it, so nothing is moved onto one either.
#[test]
fn a_comment_is_not_moved_onto_a_lock() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("single-page.pdf");
    let mut history = CommandHistory::new(20);
    let area = Rect { left: 100.0, top: 100.0, right: 160.0, bottom: 140.0 };
    doc.lock_area(&pdf_core::document::Redaction::new(0, area), b"pagify", None).expect("lock");
    let rect = Rect { left: 20.0, top: 110.0, right: 40.0, bottom: 130.0 };
    let note = Annotation::Note { rect, contents: "n".into(), color: Color { r: 1, g: 2, b: 3, a: 255 } };
    let n = doc.add_annotation(0, &note).expect("note");
    let by = Point { x: 90.0, y: 0.0 };
    assert!(history.execute(Command::MoveComment { page_index: 0, index: n, by }, &mut doc).is_err(), "moved onto a lock");
    history.execute(Command::MoveComment { page_index: 0, index: n, by: Point { x: 0.0, y: 60.0 } }, &mut doc).expect("beside it");
}

/// Each thread the file lists: its title, and the page number and left edge of
/// every bead, going round by `/N` until it is back at the first.
fn threads(bytes: &[u8]) -> Vec<(String, Vec<(u32, f64)>)> {
    use pdf_core::pdf::{Dict, File, Object};
    let file = File::parse(bytes).expect("parse");
    let get = |o: &Object| file.resolve(o).ok().and_then(|o| o.as_dict().cloned());
    let list = |d: &Dict, key: &[u8]| match d.get(key).and_then(|o| file.resolve(o).ok()) {
        Some(Object::Array(items)) => items,
        _ => Vec::new(),
    };
    let root = get(file.trailer().get(b"Root").unwrap()).unwrap();
    let mut on_pages = Vec::new();
    for page in list(&get(root.get(b"Pages").unwrap()).unwrap(), b"Kids") {
        on_pages.extend(list(&get(&page).unwrap(), b"B").iter().map(|b| b.as_reference().unwrap().0));
    }
    let mut seen = Vec::new();
    let found = list(&root, b"Threads")
        .iter()
        .map(|thread| {
            let own = thread.as_reference().unwrap().0;
            let thread = get(thread).unwrap();
            let Object::HexString(hex) = get(thread.get(b"I").unwrap()).unwrap().get(b"Title").unwrap().clone() else {
                panic!("no title")
            };
            let title = hex.chunks(2).map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap() as char).collect();
            let first = thread.get(b"F").unwrap().as_reference().unwrap().0;
            let (mut at, mut beads) = (first, Vec::new());
            loop {
                let bead = get(&Object::Reference(at, 0)).expect("a bead");
                assert_eq!(bead.get(b"T").unwrap().as_reference().unwrap().0, own);
                let Object::Array(r) = bead.get(b"R").unwrap().clone() else { panic!("no place") };
                beads.push((bead.get(b"P").unwrap().as_reference().unwrap().0, r[0].as_f64().unwrap().round()));
                seen.push(at);
                at = bead.get(b"N").unwrap().as_reference().unwrap().0;
                if at == first {
                    return (title, beads);
                }
            }
        })
        .collect();
    seen.sort();
    on_pages.sort();
    assert_eq!(seen, on_pages, "a page does not list its beads");
    found
}

#[test]
fn articles_are_saved_as_threads_and_kept_in_step() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("pages-ladder.pdf");
    let article = |left: f32, says: &str| {
        comment(CommentKind::Article, Rect { left, top: 40.0, right: left + 60.0, bottom: 120.0 }, &[], says)
    };
    // The second box of "News" is drawn before the first: they read in page order.
    for (page, mark) in [(2, article(30.0, "News")), (0, article(20.0, "News")), (1, article(50.0, "Sport"))] {
        doc.add_annotation(page, &mark).expect("add");
    }
    let bytes = |doc: &mut PdfiumDocument| {
        let mut out = Vec::new();
        doc.save_full_copy(&mut out).expect("save");
        out
    };
    let first = bytes(&mut doc);
    let found = threads(&first);
    assert_eq!(found.iter().map(|(t, b)| (t.as_str(), b.len())).collect::<Vec<_>>(), [("News", 2), ("Sport", 1)]);
    assert!(found[0].1[0].1 < found[0].1[1].1, "not in page order: {found:?}");

    // Opened again: the box is still one, and a save adds nothing.
    let mut doc = PdfiumDocument::open_bytes(first, None).expect("reopen");
    assert!(matches!(
        &doc.annotations(1).expect("read")[0].annotation,
        Annotation::Comment { what: CommentKind::Article, text, .. } if text == "Sport"
    ));
    assert_eq!(threads(&bytes(&mut doc)), found);

    // Flattening the marks into the pages leaves the guides as they were.
    assert_eq!(threads(&doc.flatten_marks().expect("flatten")), found);

    // Renamed into the other article, then taken away.
    doc.reword_comment(1, 0, "News").expect("rename");
    let one = threads(&bytes(&mut doc));
    assert_eq!(one.iter().map(|(t, b)| (t.as_str(), b.len())).collect::<Vec<_>>(), [("News", 3)]);
    for page in 0..3 {
        doc.remove_annotation(page, 0).expect("remove");
    }
    assert_eq!(threads(&bytes(&mut doc)), []);
}
