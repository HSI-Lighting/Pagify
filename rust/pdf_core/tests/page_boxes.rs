//! Cropping and resizing: what is on the page stays where it was on it.
//!
//! ```text
//! PAGIFY_PDFIUM_LIB=<pdfium> cargo test --release --test page_boxes
//! ```

mod harness;
use harness::{serial, skip_without_pdfium};

use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Annotation, Color, Document, Rect};

fn open(name: &str) -> PdfiumDocument {
    PdfiumDocument::open_path(harness::fixture_path(name).to_str().expect("path"), None).expect("open")
}

/// The first run of words, as the visible page places it.
fn words(doc: &PdfiumDocument) -> Rect {
    doc.text_runs(0).expect("runs").first().expect("a run").rect
}

fn near(a: Rect, b: Rect, what: &str) {
    let off = [a.left - b.left, a.top - b.top, a.right - b.right, a.bottom - b.bottom];
    assert!(off.iter().all(|d| d.abs() < 0.6), "{what}: {a:?} is not {b:?}");
}

fn crop(l: f32, t: f32, r: f32, b: f32) -> Command {
    Command::SetPageCrop { index: 0, crop: Rect { left: l, top: t, right: r, bottom: b } }
}

#[test]
fn undoing_a_crop_puts_the_words_back_where_they_were() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("two-column.pdf");
    let mut history = CommandHistory::new(20);
    let (before, size) = (words(&doc), doc.page_size(0).expect("size"));
    history.execute(crop(20.0, 30.0, size.width_pt - 5.0, size.height_pt - 15.0), &mut doc).expect("crop");
    let cropped = Rect { left: before.left - 20.0, top: before.top - 30.0, right: before.right - 20.0, bottom: before.bottom - 30.0 };
    near(words(&doc), cropped, "cropped");
    history.undo(&mut doc).expect("undo");
    near(words(&doc), before, "undone");
    history.redo(&mut doc).expect("redo");
    near(words(&doc), cropped, "redone");
}

#[test]
fn a_cropped_page_is_resized_as_it_is_seen_with_its_marks_and_undone_exactly() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("two-column.pdf");
    let mut history = CommandHistory::new(20);
    let (whole, size) = (words(&doc), doc.page_size(0).expect("size"));
    history.execute(crop(20.0, 30.0, size.width_pt, size.height_pt), &mut doc).expect("crop");
    let before = words(&doc);
    let color = Color { r: 255, g: 224, b: 102, a: 128 };
    history
        .execute(Command::AddAnnotation { page_index: 0, annotation: Annotation::Highlight { rects: vec![before], color } }, &mut doc)
        .expect("mark");
    let mark = |doc: &PdfiumDocument| match &doc.annotations(0).expect("marks")[..] {
        [one] => match &one.annotation {
            Annotation::Highlight { rects, .. } => rects[0],
            other => panic!("{other:?}"),
        },
        other => panic!("{} marks", other.len()),
    };
    let marked = mark(&doc);

    // Twice the size, exactly: everything lands at twice its place.
    let (w, h) = (size.width_pt - 20.0, size.height_pt - 30.0);
    history.execute(Command::SetPageSize { index: 0, width_pt: 2.0 * w, height_pt: 2.0 * h }, &mut doc).expect("resize");
    let twice = |r: Rect| Rect { left: r.left * 2.0, top: r.top * 2.0, right: r.right * 2.0, bottom: r.bottom * 2.0 };
    near(words(&doc), twice(before), "resized words");
    near(mark(&doc), twice(marked), "resized mark");

    history.undo(&mut doc).expect("undo the resize");
    near(words(&doc), before, "undone words");
    near(mark(&doc), marked, "undone mark");
    history.undo(&mut doc).expect("undo the mark");
    history.undo(&mut doc).expect("undo the crop");
    near(words(&doc), whole, "all undone");
}

/// Everything else that has a place: a comment, a measurement, the scale it was
/// read at, a gradient, and a page that is shown on its side.
#[test]
fn a_resize_carries_comments_measurements_and_the_scale() {
    use pdf_core::document::{CommentKind, Glyph, MeasureKind, Point, TextPart};
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("two-column.pdf");
    let mut history = CommandHistory::new(20);
    let size = doc.page_size(0).expect("size");
    let color = Color { r: 200, g: 0, b: 0, a: 255 };
    let at = Rect { left: 100.0, top: 200.0, right: 180.0, bottom: 230.0 };
    let word = TextPart {
        font: "Helvetica".into(),
        font_asset: None,
        size: 10.0,
        color,
        glyphs: vec![Glyph { ch: "A".into(), id: 0, x: 104.0, y: 215.0, radians: 0.0 }],
        scale_x: 1.0,
    };
    let comment = Annotation::Comment {
        what: CommentKind::Textbox,
        rect: at,
        points: vec![],
        text: "A".into(),
        color,
        words: vec![word],
        rules: vec![],
        look: String::new(),
    };
    let measured = Annotation::Measure {
        what: MeasureKind::Distance,
        points: vec![Point { x: 50.0, y: 60.0 }, Point { x: 150.0, y: 60.0 }],
        label: "50 m".into(),
        color,
        width: 1.0,
        units_per_point: 0.5,
        unit: "m".into(),
        turns: 0,
    };
    history.execute(Command::SetPageScale { pages: vec![0], units_per_point: 0.5, unit: "m".into() }, &mut doc).expect("scale");
    for annotation in [comment, measured] {
        history.execute(Command::AddAnnotation { page_index: 0, annotation }, &mut doc).expect("mark");
    }
    // Before a save and after one, when they are kept as standard annotations.
    for saved in [false, true] {
        if saved {
            let mut bytes = Vec::new();
            pdf_core::document::DocumentMut::save_full_copy(&mut doc, &mut bytes).expect("save");
            doc = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
            history = CommandHistory::new(20);
        }
        // Cropped first, so nothing about the corner is taken for granted.
        history.execute(crop(10.0, 20.0, size.width_pt, size.height_pt), &mut doc).expect("crop");
        let look = |doc: &PdfiumDocument, s: f32| {
            for m in doc.annotations(0).expect("marks") {
                match m.annotation {
                    Annotation::Comment { rect, words, .. } => {
                        near(rect, Rect { left: 90.0 * s, top: 180.0 * s, right: 170.0 * s, bottom: 210.0 * s }, "comment");
                        assert!((words[0].size - 10.0 * s).abs() < 0.01 && (words[0].glyphs[0].x - 94.0 * s).abs() < 0.1);
                    }
                    Annotation::Measure { points, units_per_point, .. } => {
                        let x = (points[0].x - 40.0 * s).abs() + (points[1].x - 140.0 * s).abs();
                        assert!(x < 0.5 && (points[0].y - 40.0 * s).abs() < 0.5, "saved {saved}: {points:?}");
                        assert!((units_per_point - 0.5 / f64::from(s)).abs() < 1e-9, "{units_per_point}");
                    }
                    other => panic!("{other:?}"),
                }
            }
            let scale = &doc.page_scales().expect("scales")[0][0];
            assert!((scale.units_per_point - 0.5 / f64::from(s)).abs() < 1e-9, "the page's scale: {scale:?}");
        };
        assert_eq!(doc.annotations(0).expect("marks").len(), 2);
        look(&doc, 1.0);
        let (w, h) = (size.width_pt - 10.0, size.height_pt - 20.0);
        history.execute(Command::ResizePages { pages: vec![0], width_pt: w * 3.0, height_pt: h * 3.0 }, &mut doc).expect("resize");
        look(&doc, 3.0);
        history.undo(&mut doc).expect("undo");
        look(&doc, 1.0);
        history.undo(&mut doc).expect("undo the crop");
    }
}

/// The sheet asked for is the one seen, and the words keep their shape on it.
#[test]
fn a_page_on_its_side_gets_the_sheet_it_was_asked_for() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("two-column.pdf");
    let mut history = CommandHistory::new(20);
    history.execute(Command::SetPageRotation { index: 0, quarter_turns: 1 }, &mut doc).expect("turn");
    history.execute(Command::SetPageSize { index: 0, width_pt: 842.0, height_pt: 595.0 }, &mut doc).expect("resize");
    let size = doc.page_size(0).expect("size");
    assert!((size.width_pt - 842.0).abs() < 0.1 && (size.height_pt - 595.0).abs() < 0.1, "{size:?}");
}

fn pixel(doc: &PdfiumDocument, x: f32, y: f32) -> [u8; 3] {
    let size = doc.page_size(0).expect("size");
    let (width, height) = (size.width_pt as u32, size.height_pt as u32);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let mut target = pdf_core::render::RenderTarget {
        width,
        height,
        stride: (width * 4) as usize,
        order: pdf_core::render::PixelOrder::Rgba,
        pixels: &mut pixels,
    };
    let page = doc.page(0).expect("page");
    page.render_into(&pdf_core::document::RenderRequest { scale: 1.0, ..Default::default() }, &mut target).expect("render");
    let at = ((y as u32 * width + x as u32) * 4) as usize;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

/// A gradient is placed on the page itself, not by the drawing it fills.
#[test]
fn a_gradient_goes_with_the_shape_it_fills() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    // Red to x = 150, blue after it, over a square from 100 to 200.
    let bytes = harness::helvetica_page_with(
        b"/Pattern cs /P1 scn 100 100 100 100 re f",
        "/Pattern << /P1 << /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [149 0 151 0] \
         /Extend [true true] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >> >>",
        &[],
    );
    let mut doc = PdfiumDocument::open_bytes(bytes, None).expect("open");
    let size = doc.page_size(0).expect("size");
    let y = size.height_pt - 150.0;
    let red_then_blue = |doc: &PdfiumDocument, k: f32| {
        let (a, b) = (pixel(doc, 130.0 * k, y * k), pixel(doc, 170.0 * k, y * k));
        assert!(a[0] > 250 && a[2] < 5 && b[0] < 5 && b[2] > 250, "at {k}: {a:?} {b:?}");
    };
    red_then_blue(&doc, 1.0);
    let mut history = CommandHistory::new(20);
    history
        .execute(Command::SetPageSize { index: 0, width_pt: size.width_pt * 2.0, height_pt: size.height_pt * 2.0 }, &mut doc)
        .expect("resize");
    red_then_blue(&doc, 2.0);
}

#[test]
fn pictures_come_out_of_a_page_and_small_ones_can_be_left() {
    use pdf_core::document::Picture;
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let picture = |extra: &str, data: &[u8]| {
        let mut out = format!("<< /Type /XObject {extra} /Length {} >>\nstream\n", data.len()).into_bytes();
        out.extend_from_slice(data);
        out.extend_from_slice(b"\nendstream");
        out
    };
    let image = "/Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    // One on the page, and the same again inside a group.
    let first = 6;
    let bytes = harness::helvetica_page_with(
        b"q 100 0 0 50 100 100 cm /Im Do Q /Fm Do",
        &format!("/XObject << /Im {first} 0 R /Fm {} 0 R >>", first + 1),
        &[
            picture(image, &[255, 0, 0, 0, 0, 255]),
            picture(
                &format!("/Subtype /Form /BBox [0 0 600 600] /Resources << /XObject << /Im {first} 0 R >> >>"),
                b"q 50 0 0 50 300 300 cm /Im Do Q",
            ),
        ],
    );
    let doc = PdfiumDocument::open_bytes(bytes, None).expect("open");
    let want = Picture::Pixels { rgba: vec![255, 0, 0, 255, 0, 0, 255, 255], width: 2, height: 1 };
    assert_eq!(doc.pictures_on(0, 1).expect("pictures"), [want.clone(), want]);
    assert_eq!(doc.pictures_on(0, 2).expect("pictures"), []);
}
