//! Headers, page numbers, Bates numbers, watermarks and backgrounds, through
//! PDFium and back: seen on the page, found again, changed, taken off.

mod harness;
use harness::{check_with_qpdf, serial, skip_without_pdfium};

use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Document, DocumentMut, RenderRequest};
use pdf_core::pdf::page_marks::{read, Art, Bates, Brought, Job, MarkKind, PageMark, Which};
use pdf_core::pdf::File;
use pdf_core::render::bitmap::PixelOrder;

const FACE: &str = "page-marks-montserrat";

fn open(name: &str) -> PdfiumDocument {
    if !pdf_core::text::is_registered(FACE) {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/third_party/fonts/Montserrat-Regular.ttf");
        pdf_core::text::register(FACE, std::fs::read(path).expect("the bundled Montserrat")).expect("registered");
    }
    PdfiumDocument::open_path(harness::fixture_path(name).to_str().expect("path"), None).expect("open")
}

fn job(mark: PageMark, pages: &[usize]) -> Job {
    let mark = PageMark { face: FACE.into(), ..mark };
    Job { mark, pages: pages.to_vec(), brought: None, file: "plan.pdf".into(), date: "1 May 2027".into(), taken: 0, shown: None }
}

fn put(job: Job, clear: bool) -> Command {
    Command::SetPageMark { kind: job.mark.kind, clear, pages: job.pages.clone(), job: Some(Box::new(job)) }
}

fn words(doc: &PdfiumDocument, page: usize) -> String {
    // Not `text()`, which misses what is past the short side of a turned page.
    let segments = doc.page(page).expect("page").text_segments().expect("text");
    segments.iter().map(|s| s.text.trim()).collect::<Vec<_>>().join("|")
}

/// The page's pixels, as RGB, and its width. With `PAGIFY_LOOK` set to a folder,
/// also written there for somebody to look at.
fn seen(doc: &PdfiumDocument, page: usize, label: &str) -> (Vec<[u8; 3]>, usize) {
    let bitmap = doc
        .render_page_to_bitmap(page, &RenderRequest { scale: 1.0, ..Default::default() })
        .expect("render");
    let (w, h) = (bitmap.width as usize, bitmap.height as usize);
    let pixels: Vec<[u8; 3]> = (0..h)
        .flat_map(|y| bitmap.data[y * bitmap.stride..][..w * 4].chunks_exact(4))
        .map(|p| if bitmap.order == PixelOrder::Bgra { [p[2], p[1], p[0]] } else { [p[0], p[1], p[2]] })
        .collect();
    if let Ok(dir) = std::env::var("PAGIFY_LOOK") {
        let flat = pixels.iter().flatten().copied().collect();
        image::RgbImage::from_raw(w as u32, h as u32, flat).unwrap().save(format!("{dir}/{label}.png")).unwrap();
    }
    (pixels, w)
}

fn marks(doc: &PdfiumDocument, kind: MarkKind) -> Vec<PageMark> {
    let bytes = doc.plain_bytes().expect("bytes");
    read(&File::parse(&bytes).expect("a file"), kind).expect("read").0
}

fn saved(doc: &mut PdfiumDocument, label: &str) -> PdfiumDocument {
    let mut bytes = Vec::new();
    doc.save_full_copy(&mut bytes).expect("save");
    check_with_qpdf(&bytes, label);
    PdfiumDocument::open_bytes(bytes, None).expect("reopen")
}

#[test]
fn page_numbers_go_on_are_changed_after_saving_and_come_off() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let mut doc = open("mixed-sizes.pdf");
    let mut history = CommandHistory::default();
    let count = doc.page_count();
    assert!(count >= 3);
    history.execute(Command::SetPageRotation { index: 1, quarter_turns: 1 }, &mut doc).expect("turned");
    let before: Vec<_> = (0..count).map(|p| seen(&doc, p, &format!("before-{p}"))).collect();
    let text_before: Vec<String> = (0..count).map(|p| words(&doc, p)).collect();

    let mut mark = PageMark::default();
    mark.words = ["<<file>>".into(), String::new(), "<<date>>".into(), String::new(), "Page <<page>> of <<pages>>".into(), String::new()];
    let all: Vec<usize> = (0..count).collect();
    history.execute(put(job(mark.clone(), &all), false), &mut doc).expect("put on");
    for page in 0..count {
        let said = words(&doc, page);
        assert!(said.contains(&format!("Page {} of {count}", page + 1)), "page {page} says {said:?}");
        assert!(said.contains("plan.pdf") && said.contains("1 May 2027"), "page {page} says {said:?}");
        let (pixels, w) = seen(&doc, page, &format!("numbered-{page}"));
        // Upright on the turned page too: the number is in the bottom strip's middle.
        let h = pixels.len() / w;
        let inked = |rows: std::ops::Range<usize>, cols: std::ops::Range<usize>| {
            rows.flat_map(|y| cols.clone().map(move |x| (x, y))).any(|(x, y)| pixels[y * w + x] != before[page].0[y * w + x])
        };
        assert!(inked(h - 50..h - 34, w / 2 - 30..w / 2 + 30), "page {page}: nothing at the foot");
        assert!(inked(34..50, 34..80), "page {page}: nothing at the head");
        assert!(!inked(60..h - 60, 0..w), "page {page}: the middle changed");
    }

    let mut doc = saved(&mut doc, "page-marks-on");
    assert_eq!(marks(&doc, MarkKind::HeaderFooter), [PageMark { face: FACE.into(), ..mark.clone() }], "what was asked for is in the file, once");
    assert!(marks(&doc, MarkKind::Bates).is_empty());

    // Changed: the old ones go, on the pages left out as well.
    let mut history = CommandHistory::default();
    let other = PageMark { words: [String::new(), "<<page i>>".into(), String::new(), String::new(), String::new(), String::new()], first: 4, ..mark };
    let command = Command::SetPageMark { kind: MarkKind::HeaderFooter, clear: true, pages: all.clone(), job: Some(Box::new(job(other, &[1, 2]))) };
    history.execute(command, &mut doc).expect("changed");
    assert_eq!(words(&doc, 0), text_before[0]);
    assert!(words(&doc, 1).contains("iv") && !words(&doc, 1).contains("Page 2"), "{}", words(&doc, 1));
    assert!(words(&doc, 2).contains('v'));

    let off = Command::SetPageMark { kind: MarkKind::HeaderFooter, clear: true, job: None, pages: all.clone() };
    history.execute(off, &mut doc).expect("off");
    let doc_off = saved(&mut doc, "page-marks-off");
    for page in 0..count {
        assert_eq!(words(&doc_off, page), text_before[page]);
        assert!(seen(&doc_off, page, "off") == before[page], "page {page} is not as it was");
    }
    let bytes = doc_off.plain_bytes().unwrap();
    assert!(!bytes.windows(14).any(|w| w == b"PagifyPageMark"), "an old mark is still in the file");

    history.undo(&mut doc).expect("undo");
    assert!(words(&doc, 1).contains("iv"));
}

#[test]
fn bates_numbers_count_the_pages_they_are_on() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let mut doc = open("mixed-sizes.pdf");
    let bates = Bates { digits: 6, start: 10, prefix: "HSI".into(), ..Default::default() };
    let mut mark = PageMark { kind: MarkKind::Bates, which: Which::Odd, bates, ..Default::default() };
    mark.words[5] = "<<bates>>".into();
    let asked = Job { taken: 5, ..job(mark, &[0, 1, 2]) };
    put(asked, false).execute(&mut doc).expect("put on");
    assert!(words(&doc, 0).contains("HSI000015"));
    assert!(!words(&doc, 1).contains("HSI"));
    assert!(words(&doc, 2).contains("HSI000016"));
}

#[test]
fn a_watermark_goes_over_or_under_and_keeps_its_picture_when_changed() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let mut doc = open("two-column.pdf");
    let (before, w) = seen(&doc, 0, "watermark-before");
    let h = before.len() / w;
    let middle = h / 2 * w + w / 2;

    // Half-clear red over the whole page, by a picture stretched to fit it.
    let mark = PageMark {
        kind: MarkKind::Watermark,
        art: Art::Placed("red.png".into()),
        opacity: 0.5,
        to_page: true,
        ..Default::default()
    };
    let rgba = [255u8, 0, 0, 255].repeat(w * h / 16);
    let picture = Brought::Picture { width: (w / 4) as u32, height: (rgba.len() / 4 / (w / 4)) as u32, rgba: rgba[..rgba.len() / (w / 4 * 4) * (w / 4 * 4)].to_vec() };
    put(Job { brought: Some(picture), ..job(mark.clone(), &[0]) }, false).execute(&mut doc).expect("put on");
    let over = seen(&doc, 0, "watermark-over").0;
    let pink = |p: [u8; 3]| p[0] > 245 && (118..138).contains(&p[1]);
    assert!(over.iter().filter(|p| pink(**p)).count() > w * h / 2, "half red over white is pink: {:?}", over[middle]);

    // Changed to small and in a corner, without the picture being given again.
    let small = PageMark { to_page: false, scale: 0.2, across: -1, up: -1, opacity: 1.0, behind: true, ..mark };
    put(Job { brought: Some(Brought::Kept), ..job(small, &[0]) }, true).execute(&mut doc).expect("changed");
    let doc2 = saved(&mut doc, "page-marks-picture");
    let corner = seen(&doc2, 0, "watermark-corner").0;
    let red = |p: [u8; 3]| p[0] > 245 && p[1] < 10;
    assert!(red(corner[(h - 2) * w + 2]), "{:?}", corner[(h - 2) * w + 2]);
    assert_eq!(corner[middle], before[middle]);

    // Words, slanted and all over.
    let words_all_over = PageMark {
        kind: MarkKind::Watermark,
        art: Art::Words("DRAFT\nnot for building".into()),
        turn: 45.0,
        tile: true,
        size: 40.0,
        opacity: 0.3,
        color: [200, 0, 0],
        ..Default::default()
    };
    put(job(words_all_over, &[0]), true).execute(&mut doc).expect("words");
    assert!(words(&doc, 0).contains("DRAFT"));
    seen(&doc, 0, "watermark-words");
}

#[test]
fn a_background_is_a_colour_or_a_page_and_lies_under_the_words() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let mut doc = open("two-column.pdf");
    let (before, _) = seen(&doc, 0, "background-before");
    let mark = PageMark { kind: MarkKind::Background, art: Art::Colour, color: [200, 230, 255], behind: true, ..Default::default() };
    put(job(mark.clone(), &[0]), false).execute(&mut doc).expect("colour");
    let (after, _) = seen(&doc, 0, "background-colour");
    assert_eq!(after[0], [200, 230, 255]);
    let dark = |p: &[[u8; 3]]| p.iter().filter(|p| p[0] < 60 && p[1] < 60 && p[2] < 60).count();
    assert!(dark(&after) * 10 > dark(&before) * 9, "the words are still on top");

    let page = open("quadrants.pdf").plain_bytes().unwrap();
    let mark = PageMark { art: Art::Placed("quadrants.pdf".into()), to_page: true, ..mark };
    put(Job { brought: Some(Brought::Page(page)), ..job(mark, &[0]) }, true).execute(&mut doc).expect("a page");
    let doc = saved(&mut doc, "page-marks-page");
    let (after, w) = seen(&doc, 0, "background-page");
    let distinct: std::collections::BTreeSet<_> = [w / 4, 3 * w / 4].iter().map(|x| after[after.len() / w / 4 * w + x]).collect();
    assert_eq!(distinct.len(), 2, "the four quarters of the other page");
}

#[test]
fn a_font_without_the_letters_is_refused_and_nothing_changes() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let mut doc = open("single-page.pdf");
    let mut mark = PageMark::default();
    mark.words[0] = "\u{4E2D}\u{6587}".into();
    let before = doc.plain_bytes().unwrap().len();
    let said = put(job(mark, &[0]), false).execute(&mut doc).unwrap_err().to_string();
    assert!(said.contains("Choose another font"), "{said}");
    assert_eq!(doc.plain_bytes().unwrap().len(), before);
}

#[test]
fn files_are_combined_with_their_forms_and_open_as_one() {
    let Some(_) = skip_without_pdfium() else { return };
    let _lock = serial();
    let part = |name: &str, pages: &[usize]| pdf_core::pdf::combine::Part {
        bytes: open(name).plain_bytes().expect("bytes"),
        pages: pages.to_vec(),
        title: name.into(),
    };
    let bytes = pdf_core::pdf::combine::combine(&[part("mixed-sizes.pdf", &[2, 0]), part("forms.pdf", &[0]), part("two-column.pdf", &[0])]).expect("combined");
    check_with_qpdf(&bytes, "combined");
    let doc = PdfiumDocument::open_bytes(bytes, None).expect("open");
    assert_eq!(doc.page_count(), 4);
    let titles = doc.bookmarks().unwrap();
    assert_eq!(titles, [("mixed-sizes.pdf".to_string(), 0), ("forms.pdf".to_string(), 2), ("two-column.pdf".to_string(), 3)]);
    let forms = part("forms.pdf", &[0]);
    let nested = pdf_core::pdf::combine::combine(&[
        pdf_core::pdf::combine::Part { bytes: doc.plain_bytes().unwrap(), pages: vec![0, 1, 2, 3], title: "All".into() },
        forms,
    ]);
    let mut nested = PdfiumDocument::open_bytes(nested.unwrap(), None).expect("open");
    let outline: Vec<_> = nested.outline().unwrap().into_iter().map(|(depth, title, page)| (depth, page, title)).collect();
    assert_eq!(outline.iter().map(|(d, p, _)| (*d, *p)).collect::<Vec<_>>(), [(0, 0), (1, 0), (1, 2), (1, 3), (0, 4)], "{outline:?}");

    let labels = [(0, pdf_core::pdf::labels::Label { prefix: "A-".into(), ..Default::default() })].into();
    Command::SetPageLabels { labels }.execute(&mut nested).expect("named");
    assert_eq!(nested.page_label(2).as_deref(), Some("A-3"));
    assert_eq!(doc.page_label(2), None);

    for (page, (name, theirs)) in [("mixed-sizes.pdf", 2), ("mixed-sizes.pdf", 0), ("forms.pdf", 0), ("two-column.pdf", 0)].into_iter().enumerate() {
        assert!(seen(&doc, page, "combined").0 == seen(&open(name), theirs, "own").0, "{name} page {theirs} does not look the same");
    }
}
