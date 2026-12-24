//! Pages turned in the file itself, held to what PDFium does to the same pages.
//! What it costs on heavy drawings:
//! `PAGIFY_BENCH_PDFS="<a.pdf>;<b.pdf>" cargo test --release --test turning_pages -- --ignored --nocapture`
mod harness;
use harness::{hand_built_pdf_with, serial, skip_without_pdfium, HandPage};
use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Annotation, Color, Document, DocumentMut, Rect};
use std::time::Instant;

#[test]
#[ignore = "a measurement"]
fn turning_heavy_pages() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let Some(list) = std::env::var_os("PAGIFY_BENCH_PDFS") else { return };
    for path in list.to_string_lossy().split(';') {
        let mut doc = PdfiumDocument::open_path(path, None).expect("open");
        macro_rules! t { ($n:expr, $e:expr) => {{ let t = Instant::now(); let r = $e; println!("{:6} ms {}", t.elapsed().as_millis(), $n); r }} }
        println!("{path}");
        t!("page_size", doc.page_size(0).expect("size"));
        t!("page_rotation", doc.page_rotation(0).expect("turn"));
        let bytes = t!("readable_bytes", doc.readable_bytes_for_probe().expect("bytes"));
        t!("parse", drop(pdf_core::pdf::File::parse(&bytes).expect("parse")));
        t!("open_bytes", PdfiumDocument::open_bytes(bytes.clone(), None).expect("again"));
        let all: Vec<usize> = (0..doc.page_count()).collect();
        t!("every page turned", doc.turn_pages(&all, 1).expect("turned"));
        t!("page_rotation after", doc.page_rotation(0).expect("turn"));
        t!("turned back", doc.turn_pages(&all, -1).expect("turned"));
    }
}

/// A document opened by path is turned in the file; the same one opened from
/// bytes has no file to look in, and is turned by PDFium.
#[test]
fn the_file_and_pdfium_agree_on_how_every_page_of_every_fixture_is_turned() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let mut compared = 0;
    for entry in std::fs::read_dir(harness::fixture_path("")).expect("fixtures") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|e| e != "pdf") {
            continue;
        }
        let Ok(ours) = PdfiumDocument::open_path(path.to_str().expect("path"), None) else { continue };
        let theirs = PdfiumDocument::open_bytes(std::fs::read(&path).expect("read"), None).expect("open");
        for page in 0..theirs.page_count() {
            let (a, b) = (ours.page_rotation(page).expect("ours"), theirs.page_rotation(page).expect("theirs"));
            assert_eq!(a, b, "{} page {page}", path.display());
            compared += 1;
        }
    }
    assert!(compared > 20, "only {compared} pages");
}

#[test]
fn pages_turned_together_keep_their_differences_and_their_marks_and_come_back_in_one_undo() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let page = |extra| HandPage { content: "0 0 1 rg 10 20 300 40 re f 10 90 30 40 re f 60 90 30 40 re f", resources: "", extra };
    // Inherited; its own; anticlockwise; and more than once round.
    let pages = [page(""), page("/Rotate 0"), page("/Rotate -90"), page("/Rotate 450")];
    let bytes = hand_built_pdf_with(&pages, &[], "/Rotate 180");
    let path = std::env::temp_dir().join(format!("pagify-turning-{}.pdf", std::process::id()));
    std::fs::write(&path, &bytes).expect("write");

    let mark = Annotation::Highlight {
        rects: vec![Rect { left: 20.0, top: 20.0, right: 90.0, bottom: 40.0 }],
        color: Color { r: 255, g: 255, b: 0, a: 128 },
    };
    let turns = |doc: &PdfiumDocument| (0..4).map(|p| doc.page_rotation(p).expect("turn")).collect::<Vec<_>>();
    let sizes = |doc: &PdfiumDocument| (0..4).map(|p| doc.page_size(p).expect("size").width_pt).collect::<Vec<_>>();
    let by_path = PdfiumDocument::open_path(path.to_str().expect("path"), None).expect("open");
    let by_bytes = PdfiumDocument::open_bytes(bytes, None).expect("open");
    for mut doc in [by_path, by_bytes] {
        assert_eq!(turns(&doc), [2, 0, 3, 1]);
        doc.add_annotation(1, &mark).expect("mark");
        let mut history = CommandHistory::default();
        history.execute(Command::TurnPages { pages: vec![0, 1, 3], quarters: -1 }, &mut doc).expect("turn");
        assert_eq!(turns(&doc), [1, 3, 3, 0]);
        assert_eq!(sizes(&doc), [792.0, 792.0, 792.0, 612.0]);
        assert_eq!(doc.annotation_count(1).expect("marks"), 1);

        // What PDFium says of what was written, not what was remembered.
        let written = PdfiumDocument::open_bytes(doc.readable_bytes_for_probe().expect("bytes"), None).expect("again");
        assert_eq!(turns(&written), [1, 3, 3, 0]);
        // A turn PDFium itself makes is not answered from what was known before it.
        doc.set_page_rotation(2, 2).expect("one page");
        assert_eq!(turns(&doc), [1, 3, 2, 0]);
        doc.set_page_rotation(2, 3).expect("one page");

        history.undo(&mut doc).expect("undo");
        assert_eq!(turns(&doc), [2, 0, 3, 1]);
        assert_eq!(doc.annotation_count(1).expect("marks"), 1);
    }
    std::fs::remove_file(path).ok();
}
