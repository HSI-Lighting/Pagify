//! The scale a page is measured at, kept in the file.
//!
//! ```text
//! PAGIFY_PDFIUM_LIB=<pdfium> cargo test --release --test measure
//! ```

mod harness;
use harness::{serial, skip_without_pdfium};

use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Annotation, Color, Document, DocumentMut, Rect};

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
