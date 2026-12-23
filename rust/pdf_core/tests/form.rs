//! Filling in a form, and taking its answers in and out.
//!
//! ```text
//! PAGIFY_PDFIUM_LIB=<pdfium> cargo test --release --test form
//! ```

mod harness;
use harness::{check_with_qpdf, fixture_bytes, serial, skip_without_pdfium};

use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Document, DocumentMut, RenderRequest};
use pdf_core::pdf::form::{self, Field, FieldKind, Press};
use pdf_core::pdf::form_data::{self, DataKind};
use pdf_core::pdf::form_script::Format;
use pdf_core::pdf::File;
use pdf_core::render::bitmap::Bitmap;

fn open(name: &str) -> PdfiumDocument {
    PdfiumDocument::open_bytes(fixture_bytes(name), None).expect("open")
}

fn fields(doc: &PdfiumDocument) -> Vec<Field> {
    let bytes = doc.plain_bytes().expect("bytes");
    form::read(&File::parse(&bytes).expect("parse")).expect("read")
}

fn field<'a>(fields: &'a [Field], name: &str) -> &'a Field {
    fields.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}"))
}

fn held(doc: &PdfiumDocument, name: &str) -> Vec<String> {
    field(&fields(doc), name).value.clone()
}

fn owned(values: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    values.iter().map(|(n, v)| (n.to_string(), v.iter().map(|v| v.to_string()).collect())).collect()
}

fn fill(values: &[(&str, &[&str])]) -> Command {
    Command::FillForm { values: owned(values), faces: vec!["form-arabic".into()] }
}

fn saved(doc: &mut PdfiumDocument) -> Vec<u8> {
    let mut bytes = Vec::new();
    doc.save_full_copy(&mut bytes).expect("save");
    bytes
}

/// What of a box on the page is not paper, as a share of it.
fn ink(doc: &PdfiumDocument, f: &Field, place: usize) -> f64 {
    let w = &f.widgets[place];
    let map = page(doc, w.page);
    let [l, t, r, b] = w.rect.map(|v| (v * 2.0) as usize);
    let (mut dark, mut all) = (0usize, 0usize);
    for y in t + 4..b - 4 {
        for x in l + 4..r - 4 {
            let p = &map.data[y * map.stride + x * 4..][..3];
            all += 1;
            dark += usize::from(p.iter().map(|c| u32::from(*c)).sum::<u32>() < 450);
        }
    }
    dark as f64 / all as f64
}

/// Twice the size of the page.
fn page(doc: &PdfiumDocument, page: usize) -> Bitmap {
    doc.render_page_to_bitmap(page, &RenderRequest { scale: 2.0, ..Default::default() }).expect("render")
}

/// Everything that can be filled in, in the form that has one of each.
fn answers() -> Command {
    fill(&[
        ("Name", &["Test person"]),
        ("Notes", &["The first line is long enough to need a second one.\nThen another."]),
        ("Code", &["AB12"]),
        ("Day", &["23/12/2026"]),
        ("row.qty", &["3"]),
        ("row.price", &["1250.5"]),
        ("Secret", &["hidden"]),
        ("Agree", &["Yes"]),
        ("Bare", &["Yes"]),
        ("Size", &["mid size"]),
        ("Colour", &["g"]),
        ("Town", &["Tabriz"]),
        ("Fruit", &["Plum", "Lime"]),
        ("Turned", &["Sideways"]),
        ("Both", &["Two places"]),
    ])
}

#[test]
fn a_form_is_read_field_by_field() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let doc = open("form-full.pdf");
    let all = fields(&doc);
    let f = |n: &str| field(&all, n);
    assert_eq!((f("Name").hint.as_str(), f("Name").required, f("Notes").lines, f("Code").longest), ("Your full name", true, true, Some(8)));
    assert_eq!((f("Day").format.clone(), f("total").read_only, f("Fixed").can_fill()), (Format::Date("dd/mm/yyyy".into()), true, false));
    assert_eq!((f("Size").kind, f("Size").keeps_one, f("Size").value.len()), (FieldKind::Radio, true, 0));
    assert_eq!(f("Size").widgets.iter().map(|w| w.on.as_deref().unwrap()).collect::<Vec<_>>(), ["small", "mid size", "large"]);
    assert_eq!((f("Colour").value.clone(), f("Colour").choices[1].clone()), (vec!["r".to_string()], ("g".into(), "Green".into())));
    assert!(f("Town").editable && !f("Colour").editable && f("Fruit").several && f("Secret").password && f("Odd").programmed);
    assert_eq!(f("Clear").press, Some(Press::Reset { names: vec!["Name".into(), "row".into()], all_but: false }));
    assert_eq!(f("Site").press, Some(Press::Link("https://example.com/".into())));
    assert_eq!(f("Both").widgets.iter().map(|w| w.page).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(f("Name").widgets[0].rect, [150.0, 82.0, 350.0, 102.0]);
}

#[test]
fn answers_are_kept_drawn_totalled_and_taken_back() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("form-full.pdf");
    let before = fields(&doc);
    let mut history = CommandHistory::new(20);
    history.execute(answers(), &mut doc).expect("fill");
    let bytes = saved(&mut doc);
    check_with_qpdf(&bytes, "a filled form");
    if let Ok(to) = std::env::var("FORM_LOOK") {
        std::fs::write(to, &bytes).unwrap();
    }
    let again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
    let all = fields(&again);
    assert_eq!(held(&again, "total"), ["3751.5"]);
    assert_eq!(held(&again, "Fruit"), ["Plum", "Lime"]);
    assert_eq!(held(&again, "Size"), ["mid size"]);
    for name in ["Name", "Notes", "Code", "Day", "row.qty", "row.price", "total", "Secret", "Agree", "Bare", "Colour", "Town", "Turned"] {
        let (was, now) = (ink(&open("form-full.pdf"), field(&before, name), 0), ink(&again, field(&all, name), 0));
        assert!(now > was + 0.005, "{name} is not drawn: {was} {now}");
    }
    assert!(ink(&again, field(&all, "Both"), 0) > 0.01 && ink(&again, field(&all, "Both"), 1) > 0.01);
    assert!(ink(&again, field(&all, "Size"), 0) < ink(&again, field(&all, "Size"), 1), "one circle only");

    history.undo(&mut doc).expect("undo");
    assert_eq!(form_data::answers(&fields(&doc)), form_data::answers(&before));
    for name in ["Name", "Notes", "Turned"] {
        assert!(ink(&doc, field(&before, name), 0) < 0.001, "{name} is still drawn");
    }
    history.redo(&mut doc).expect("redo");
    assert_eq!(held(&doc, "total"), ["3751.5"]);
}

#[test]
fn letters_the_forms_font_does_not_have_are_drawn_in_another() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let Ok(font) = std::fs::read("C:/Windows/Fonts/arial.ttf") else { return };
    pdf_core::text::register("form-arabic", font).expect("font");
    let mut doc = open("form-full.pdf");
    let mut history = CommandHistory::new(20);
    history.execute(fill(&[("Name", &["علي رضا"]), ("Notes", &["یک خط بلند که باید در چند سطر نوشته شود تا جا شود و باز هم ادامه دارد"])]), &mut doc).expect("fill");
    let bytes = saved(&mut doc);
    check_with_qpdf(&bytes, "a form filled in in Arabic letters");
    if let Ok(to) = std::env::var("FORM_LOOK_2") {
        std::fs::write(to, &bytes).unwrap();
    }
    let again = PdfiumDocument::open_bytes(bytes, None).expect("reopen");
    assert_eq!(held(&again, "Name"), ["علي رضا"]);
    assert!(ink(&again, field(&fields(&again), "Name"), 0) > 0.01);
    // Without such a font it says so, and nothing changes.
    let none = Command::FillForm { values: owned(&[("Name", &["漢字"])]), faces: vec![] };
    assert!(history.execute(none, &mut doc).is_err());
    assert_eq!(held(&doc, "Name"), ["علي رضا"]);
}

#[test]
fn a_field_takes_only_what_it_can_hold() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let doc = open("form-full.pdf");
    let all = fields(&doc);
    let accept = |n: &str, v: &str| field(&all, n).accept(&[v.to_string()]);
    assert_eq!(accept("Day", "2026-12-23"), Ok(vec!["23/12/2026".into()]));
    assert_eq!(accept("Colour", "Blue"), Ok(vec!["b".into()]));
    assert_eq!(accept("Agree", "Off"), Ok(vec![]));
    assert_eq!(accept("Town", "Anywhere"), Ok(vec!["Anywhere".into()]));
    for (name, value) in [("Day", "soon"), ("row.qty", "101"), ("row.qty", "x"), ("Code", "123456789"), ("Name", "a\nb"), ("Colour", "Pink"), ("Size", "huge"), ("Fixed", "no")] {
        assert!(accept(name, value).is_err(), "{name} took {value}");
    }
}

#[test]
fn a_form_is_cleared_whole_or_as_its_button_says() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("form-full.pdf");
    let mut history = CommandHistory::new(20);
    history.execute(answers(), &mut doc).expect("fill");
    let all = fields(&doc);
    let some = form::cleared(&all, Some((&["Name".into(), "row".into()], false)));
    assert_eq!(some.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Name", "row.qty", "row.price"]);
    history.execute(Command::FillForm { values: form::cleared(&all, None), faces: vec![] }, &mut doc).expect("clear");
    let after = fields(&doc);
    assert_eq!((field(&after, "Colour").value.clone(), field(&after, "Fixed").value.clone()), (vec!["r".to_string()], vec!["As it is".to_string()]));
    assert!(field(&after, "Name").value.is_empty() && field(&after, "Agree").value.is_empty() && field(&after, "Fruit").value.is_empty());
    assert_eq!(field(&after, "total").value, ["0"]);
}

#[test]
fn a_signature_stays_good_when_the_form_is_filled_in_after_it() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("form-full.pdf");
    let who = pdf_core::pdf::sign::Identity::from_pkcs12(&fixture_bytes("test-signer-sm2.p12"), "pagify").expect("identity");
    let plain = saved(&mut doc);
    let signed = pdf_core::pdf::sign::sign(&File::parse(&plain).unwrap(), &who, &Default::default()).expect("sign");
    let path = std::env::temp_dir().join("pagify-signed-form.pdf");
    std::fs::write(&path, &signed).expect("write");
    let mut doc = PdfiumDocument::open_path(path.to_str().expect("path"), None).expect("open");
    let mut history = CommandHistory::new(20);
    history.execute(answers(), &mut doc).expect("fill");
    let mut bytes = Vec::new();
    doc.save_incremental(&mut bytes).expect("save");
    assert!(bytes.starts_with(&signed), "the signed bytes moved");
    assert_eq!(held(&PdfiumDocument::open_bytes(bytes, None).expect("reopen"), "Name"), ["Test person"]);
}

#[test]
fn answers_go_out_and_come_back_in_every_kind_of_file() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut doc = open("form-full.pdf");
    let mut history = CommandHistory::new(20);
    history.execute(answers(), &mut doc).expect("fill");
    history.execute(fill(&[("Name", &["O'Neil, <\"J\"> & Søn"]), ("Notes", &["one; two\nthree\t4"])]), &mut doc).expect("fill");
    let filled = fields(&doc);
    let blank = fields(&open("form-full.pdf"));
    for kind in DataKind::ALL {
        let file = form_data::write(kind, &filled, "form (1).pdf");
        let taken = form::take(&blank, form_data::read(&file, "form (1).pdf").unwrap_or_else(|e| panic!("{kind:?}: {e}")));
        assert_eq!((&taken.unknown, &taken.refused), (&vec![], &vec![]), "{kind:?}");
        for (name, value) in &taken.values {
            assert_eq!(value, &field(&filled, name).value, "{kind:?} {name}");
        }
        assert_eq!(taken.values.len(), 14, "{kind:?}: {:?}", taken.values);
    }
}

#[test]
fn foxits_own_form_and_answers_are_read_and_filled_in() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let want = owned(&[("Name", &["Test person"]), ("City", &["Dubai"]), ("Agree", &["Yes"]), ("Colour", &["Green"]), ("Size", &["Medium"])]);
    for kind in ["fdf", "xfdf", "csv"] {
        let mut read = form_data::read(&fixture_bytes(&format!("foxit-answers.{kind}")), "answers.pdf").expect(kind);
        // XFDF has them by name.
        read.sort_by_key(|(n, _)| want.iter().position(|(w, _)| w == n));
        assert_eq!(read, want, "{kind}");
    }
    let mut doc = open("foxit-form-filled.pdf");
    let all = fields(&doc);
    for (name, value) in &want {
        assert_eq!(&field(&all, name).value, value, "{name}");
    }
    assert!(matches!(field(&all, "Date Field0").format, Format::Date(_)));
    let mut history = CommandHistory::new(20);
    history.execute(Command::FillForm { values: form::cleared(&all, None), faces: vec![] }, &mut doc).expect("clear");
    history.execute(Command::FillForm { values: want.clone(), faces: vec![] }, &mut doc).expect("fill");
    let bytes = saved(&mut doc);
    check_with_qpdf(&bytes, "Foxit's form");
    if let Ok(to) = std::env::var("FORM_LOOK_3") {
        std::fs::write(to, &bytes).unwrap();
    }
    for (name, value) in &want {
        assert_eq!(&held(&doc, name), value, "{name}");
    }
}

#[test]
fn a_sheet_gets_a_row_for_each_form() {
    let first = form_data::add_rows(b"", &[("a.pdf".into(), owned(&[("Name", &["Ann"]), ("Fruit", &["Fig", "Pear"])]))]);
    let both = form_data::add_rows(&first, &[("b.pdf".into(), owned(&[("City", &["Dubai"]), ("Name", &["Bo"])]))]);
    assert_eq!(String::from_utf8(both.clone()).unwrap(), "\u{FEFF},Name,Fruit,City\r\na.pdf,Ann,\"Fig, Pear\",\r\nb.pdf,Bo,,Dubai\r\n");
    assert_eq!(form_data::read(&both, "b.pdf").unwrap()[0], ("Name".into(), vec!["Bo".to_string()]));
    let theirs = form_data::add_rows(b"Name;City\r\nCy;Oman\r\n", &[("a.pdf".into(), owned(&[("City", &["Dubai"])]))]);
    assert_eq!(String::from_utf8(theirs).unwrap(), "\u{FEFF}Name;City\r\nCy;Oman\r\n;Dubai\r\n");
}

#[test]
fn a_broken_file_of_answers_is_refused() {
    for bytes in [&b""[..], b"<xfdf><fields><field name=\"a\">", b"%FDF-1.2", b"%FDF-1.2\n1 0 obj<</FDF 1 0 R>>", b"hello", b"<html></html>"] {
        assert!(form_data::read(bytes, "a.pdf").is_err(), "{:?}", String::from_utf8_lossy(bytes));
    }
}
