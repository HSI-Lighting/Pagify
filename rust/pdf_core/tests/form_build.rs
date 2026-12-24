//! Building a form: fields put on, changed, moved and taken off.

mod harness;
use harness::{check_with_qpdf, fixture_bytes, serial, skip_without_pdfium};

use pdf_core::command::{Command, CommandHistory};
use pdf_core::document::pdfium_doc::PdfiumDocument;
use pdf_core::document::{Document, DocumentMut, RenderRequest};
use pdf_core::pdf::form::{self, Field, FieldKind, FormEdit, Press, Setup};
use pdf_core::pdf::form_script::{Format, Number, Sum, Total};
use pdf_core::pdf::File;

struct Built {
    doc: PdfiumDocument,
    history: CommandHistory,
}

impl Built {
    fn on(name: &str) -> Built {
        Built { doc: PdfiumDocument::open_bytes(fixture_bytes(name), None).expect("open"), history: CommandHistory::new(50) }
    }

    fn try_do(&mut self, edit: FormEdit) -> Result<(), String> {
        let edit = Command::EditForm { edit: Box::new(edit), faces: vec![] };
        self.history.execute(edit, &mut self.doc).map(|_| ()).map_err(|e| e.to_string())
    }

    fn go(&mut self, edit: FormEdit) {
        self.try_do(edit).expect("edit");
    }

    fn add(&mut self, setup: Setup, rect: [f32; 4]) {
        self.go(FormEdit::Add { setup, places: vec![(0, rect)] });
    }

    fn fill(&mut self, values: &[(&str, &str)]) {
        let values = values.iter().map(|(n, v)| (n.to_string(), vec![v.to_string()])).collect();
        self.history.execute(Command::FillForm { values, faces: vec![] }, &mut self.doc).expect("fill");
    }

    fn fields(&self) -> Vec<Field> {
        let bytes = self.doc.plain_bytes().expect("bytes");
        form::read(&File::parse(&bytes).expect("parse")).expect("read")
    }

    fn field(&self, name: &str) -> Field {
        self.fields().into_iter().find(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}"))
    }

    fn setup(&self, name: &str, place: usize) -> (form::Spot, Setup) {
        let bytes = self.doc.plain_bytes().expect("bytes");
        let all = form::setups(&File::parse(&bytes).expect("parse")).expect("setups");
        all.into_iter().filter(|(_, s)| s.name == name).nth(place).unwrap_or_else(|| panic!("no field {name}"))
    }

    fn saved(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.doc.save_full_copy(&mut bytes).expect("save");
        bytes
    }

    /// The colours in a box on the first page, darkest first.
    fn dark(&self, [l, t, r, b]: [f32; 4]) -> f64 {
        let map = self.doc.render_page_to_bitmap(0, &RenderRequest { scale: 2.0, ..Default::default() }).expect("render");
        let (mut dark, mut all) = (0usize, 0usize);
        for y in (t * 2.0) as usize + 4..(b * 2.0) as usize - 4 {
            for x in (l * 2.0) as usize + 4..(r * 2.0) as usize - 4 {
                let p = &map.data[y * map.stride + x * 4..][..3];
                all += 1;
                dark += usize::from(p.iter().map(|c| u32::from(*c)).sum::<u32>() < 450);
            }
        }
        dark as f64 / all as f64
    }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| w.to_string()).collect()
}

fn text(name: &str) -> Setup {
    Setup::new(FieldKind::Text, name)
}

/// One of each, as somebody would lay them out.
fn one_of_each(on: &str) -> Built {
    let mut b = Built::on(on);
    let row = |n: usize| [60.0, 60.0 + 34.0 * n as f32, 260.0, 82.0 + 34.0 * n as f32];
    b.add(Setup { hint: "Your full name".into(), required: true, start: words(&["Ana"]), ..text("Name") }, row(0));
    b.add(Setup { lines: true, align: 1, start: words(&["first\nsecond"]), size: 8.0, ..text("Notes") }, row(1));
    b.add(Setup { comb: true, longest: Some(8), ..text("Code") }, row(2));
    let money = Format::Number(Number { decimals: 2, currency: "\u{20AC} ".into(), currency_first: true, ..Default::default() });
    b.add(Setup { format: money.clone(), least: Some(0.0), most: Some(5000.0), start: words(&["1200"]), ..text("Price") }, row(3));
    b.add(Setup { format: money, ..text("Post") }, row(4));
    b.add(Setup { total: Some(Total::Of(Sum::Sum, words(&["Price", "Post"]))), read_only: true, ..text("Total") }, row(5));
    b.add(Setup { format: Format::Date("dd/mm/yyyy".into()), ..text("Day") }, row(6));
    let tick = Setup { on: "agreed to it".into(), start: words(&["agreed to it"]), ..Setup::new(FieldKind::Check, "Agree") };
    b.add(tick, [300.0, 60.0, 316.0, 76.0]);
    b.add(Setup { sign: '8', ..Setup::new(FieldKind::Check, "Cross") }, [330.0, 60.0, 346.0, 76.0]);
    let radio = Setup { on: "Choice1".into(), ..Setup::new(FieldKind::Radio, "Size") };
    b.go(FormEdit::Add { setup: radio.clone(), places: vec![(0, [300.0, 94.0, 316.0, 110.0]), (0, [330.0, 94.0, 346.0, 110.0])] });
    b.add(radio, [360.0, 94.0, 376.0, 110.0]);
    let choices = vec![("r".to_string(), "Red".to_string()), ("Green".into(), "Green".into()), ("b".into(), "Blue".into())];
    b.add(Setup { choices: choices.clone(), start: words(&["b"]), ..Setup::new(FieldKind::Combo, "Colour") }, [300.0, 128.0, 420.0, 150.0]);
    b.add(Setup { choices, several: true, ..Setup::new(FieldKind::List, "Colours") }, [300.0, 162.0, 420.0, 214.0]);
    b.add(Setup { label: "Clear".into(), press: Some(Press::Reset { names: words(&["Name"]), all_but: false }), ..Setup::new(FieldKind::Button, "Clear") }, [300.0, 230.0, 360.0, 250.0]);
    b.add(Setup { label: "Go".into(), press: Some(Press::Page(0)), ..Setup::new(FieldKind::Button, "Go") }, [370.0, 230.0, 420.0, 250.0]);
    b.add(Setup { label: "Site".into(), press: Some(Press::Link("https://example.com/".into())), ..Setup::new(FieldKind::Button, "Site") }, [430.0, 230.0, 480.0, 250.0]);
    b.add(Setup { press: Some(Press::Picture), paper: None, ..Setup::new(FieldKind::Button, "Photo") }, [440.0, 60.0, 540.0, 150.0]);
    b.add(Setup::new(FieldKind::Signature, "Signed"), [300.0, 264.0, 480.0, 300.0]);
    b
}

#[test]
fn every_kind_of_field_is_kept_and_read_back_as_it_was_made() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut b = one_of_each("mixed-sizes.pdf");
    let bytes = b.saved();
    check_with_qpdf(&bytes, "a form made here");
    if let Ok(to) = std::env::var("FORM_BUILT") {
        std::fs::write(to, &bytes).unwrap();
    }
    let mut b = Built { doc: PdfiumDocument::open_bytes(bytes, None).expect("reopen"), history: CommandHistory::new(50) };
    assert_eq!(b.fields().len(), 17);
    let name = b.field("Name");
    assert_eq!((name.value.clone(), name.hint.as_str(), name.required), (words(&["Ana"]), "Your full name", true));
    assert_eq!(name.widgets[0].rect, [60.0, 60.0, 260.0, 82.0]);
    assert_eq!((b.field("Agree").value, b.field("Cross").value), (words(&["agreed to it"]), vec![]));
    assert_eq!(b.field("Size").widgets.iter().map(|w| w.on.clone().unwrap()).collect::<Vec<_>>(), ["Choice1", "Choice2", "Choice3"]);
    assert_eq!((b.field("Colour").value, b.field("Go").press, b.field("Photo").press), (words(&["b"]), Some(Press::Page(0)), Some(Press::Picture)));
    assert_eq!(b.setup("Price", 0).1.most, Some(5000.0));
    // What is read is what would make the same again.
    for f in b.fields() {
        let (at, setup) = b.setup(&f.name, 0);
        assert_eq!(setup.clone().checked().as_ref(), Ok(&setup), "{}", f.name);
        b.go(FormEdit::Set { at, setup: setup.clone() });
        assert_eq!(b.setup(&f.name, 0).1, setup, "{}", f.name);
    }
    // And they are drawn, filled in and worked out.
    for (rect, called) in [([60.0, 60.0, 260.0, 82.0], "Name"), ([60.0, 162.0, 260.0, 184.0], "Price"), ([300.0, 60.0, 316.0, 76.0], "Agree"), ([300.0, 128.0, 420.0, 150.0], "Colour"), ([300.0, 230.0, 360.0, 250.0], "Clear")] {
        assert!(b.dark(rect) > 0.005, "{called} is not drawn");
    }
    b.fill(&[("Post", "50.5"), ("Size", "Choice2"), ("Day", "23/12/2026"), ("Code", "AB12")]);
    assert_eq!(b.field("Total").value, ["1250.5"]);
    assert!(b.dark([330.0, 94.0, 346.0, 110.0]) > b.dark([300.0, 94.0, 316.0, 110.0]) + 0.05);
    b.go(FormEdit::Picture { at: b.setup("Photo", 0).0, picture: Some((2, 1, vec![0, 0, 160, 255, 0, 0, 160, 255])) });
    let photo = [440.0, 60.0, 540.0, 150.0];
    let wide = b.dark(photo);
    assert!((0.4..0.75).contains(&wide), "a picture twice as wide as it is high: {wide}");
    b.go(FormEdit::Place { places: vec![(b.setup("Photo", 0).0, [440.0, 60.0, 540.0, 110.0])] });
    assert!(b.dark([440.0, 60.0, 540.0, 110.0]) > 0.9, "it grows into its new box");
    let bytes = b.saved();
    check_with_qpdf(&bytes, "a filled form made here");
    if let Ok(to) = std::env::var("FORM_BUILT") {
        std::fs::write(to, &bytes).unwrap();
    }
}

#[test]
fn a_field_is_changed_renamed_moved_and_taken_off_and_all_of_it_undone() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut b = one_of_each("mixed-sizes.pdf");
    let start = b.fields();
    let (at, name) = b.setup("Name", 0);
    b.go(FormEdit::Set { at, setup: Setup { name: "Full name".into(), ink: [200, 0, 0], start: words(&["Bo"]), ..name.clone() } });
    assert_eq!(b.field("Full name").value, ["Bo"], "nobody had filled it in");
    assert_eq!(b.setup("Full name", 0).1.ink, [200, 0, 0]);
    assert!(b.try_do(FormEdit::Set { at, setup: Setup { name: "Notes".into(), ..name.clone() } }).unwrap_err().contains("already"));
    assert!(b.try_do(FormEdit::Set { at, setup: Setup { name: "a.b".into(), ..name.clone() } }).is_err());
    let (at, _) = b.setup("Size", 1);
    b.go(FormEdit::Place { places: vec![(at, [400.0, 94.0, 420.0, 114.0])] });
    assert_eq!(b.field("Size").widgets[1].rect, [400.0, 94.0, 420.0, 114.0]);
    b.fill(&[("Size", "Choice2")]);
    b.go(FormEdit::Remove { spots: vec![at, b.setup("Total", 0).0, b.setup("Price", 0).0] });
    assert_eq!((b.field("Size").widgets.len(), b.field("Size").value.len(), b.fields().len()), (2, 0, 15));
    b.go(FormEdit::Hints { hints: vec![("Code".into(), "Kód".into())] });
    assert_eq!(b.field("Code").hint, "Kód");
    let bytes = b.saved();
    check_with_qpdf(&bytes, "a form with some fields taken off");
    let everything = b.fields().iter().flat_map(|f| f.widgets.iter().map(|w| (w.page, w.order))).collect();
    b.go(FormEdit::Remove { spots: everything });
    assert!(b.fields().is_empty());
    check_with_qpdf(&b.saved(), "a form with nothing left");
    for _ in 0..6 {
        b.history.undo(&mut b.doc).expect("undo");
    }
    assert_eq!(b.fields(), start);
}

#[test]
fn a_field_of_another_programs_form_gets_a_second_place_and_goes_on_working() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    for (form, called) in [("form-full.pdf", "Name"), ("foxit-form-filled.pdf", "City")] {
        let mut b = Built::on(form);
        let before = b.fields();
        let (_, setup) = b.setup(called, 0);
        b.add(setup, [60.0, 740.0, 200.0, 760.0]);
        assert_eq!((b.field(called).widgets.len(), b.fields().len()), (2, before.len()), "{form}");
        b.fill(&[(called, "Dubai")]);
        assert!(b.dark([60.0, 740.0, 200.0, 760.0]) > 0.005, "{form}: the new place is empty");
        check_with_qpdf(&b.saved(), form);
        // Every field of it can be opened and put back without changing.
        for f in b.fields().iter().filter(|f| f.name != called) {
            for place in 0..f.widgets.len() {
                let (at, setup) = b.setup(&f.name, place);
                if setup.clone().checked().is_ok() {
                    b.go(FormEdit::Set { at, setup: setup.clone() });
                    assert_eq!(b.setup(&f.name, place).1, setup, "{form} {}", f.name);
                }
            }
        }
        for f in before.iter().filter(|f| f.name != called && f.name != "total") {
            let now = b.field(&f.name);
            assert_eq!((&now.value, &now.format, &now.widgets.len()), (&f.value, &f.format, &f.widgets.len()), "{form} {}", f.name);
        }
    }
}

#[test]
fn a_name_that_cannot_be_and_settings_that_make_no_sense_are_refused() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut b = Built::on("form-full.pdf");
    let mut refused = |setup: Setup, why: &str| {
        let e = b.try_do(FormEdit::Add { setup, places: vec![(0, [60.0, 740.0, 200.0, 760.0])] }).expect_err(why);
        assert!(e.contains(why), "{e}");
    };
    refused(text(" "), "name");
    refused(text("row"), "kept under");
    refused(text("a.b"), "dot");
    refused(text("Agree"), "another kind");
    refused(Setup { comb: true, ..text("New") }, "how many letters");
    refused(Setup { least: Some(3.0), most: Some(1.0), ..text("New") }, "smallest");
    refused(Setup { format: Format::Date("dd/mm/yyyy".into()), start: words(&["soon"]), ..text("New") }, "date");
    refused(Setup { on: "Off".into(), ..Setup::new(FieldKind::Check, "New") }, "ticked");
    refused(Setup { choices: vec![("a".into(), "One".into()), ("a".into(), "Two".into())], ..Setup::new(FieldKind::List, "New") }, "value of its own");
    let tiny = FormEdit::Add { setup: text("New"), places: vec![(0, [60.0, 740.0, 60.2, 760.0])] };
    assert!(b.try_do(tiny).is_err() && b.history.undo_description().is_none());
}

#[test]
fn tab_is_put_in_the_order_the_fields_are_read_in() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut b = Built::on("mixed-sizes.pdf");
    for (name, x, y) in [("4", 60.0, 200.0), ("2", 300.0, 103.0), ("1", 60.0, 100.0), ("3", 60.0, 150.0)] {
        b.add(text(name), [x, y, x + 100.0, y + 20.0]);
    }
    b.go(FormEdit::InOrder { page: 0 });
    let mut all: Vec<(usize, String)> = b.fields().into_iter().map(|f| (f.widgets[0].order, f.name)).collect();
    all.sort();
    assert_eq!(all.into_iter().map(|(_, n)| n).collect::<String>(), "1234");
}

#[test]
fn letters_helvetica_does_not_have_and_scripts_with_quotes_are_kept() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let Ok(font) = std::fs::read("C:/Windows/Fonts/arial.ttf") else { return };
    pdf_core::text::register("form-arabic", font).expect("font");
    let mut b = Built::on("mixed-sizes.pdf");
    let button = Setup { label: "پاک کردن".into(), ..Setup::new(FieldKind::Button, "دکمه") };
    let add = |setup: Setup| Command::EditForm {
        edit: Box::new(FormEdit::Add { setup, places: vec![(0, [60.0, 100.0, 200.0, 130.0])] }),
        faces: words(&["form-arabic"]),
    };
    b.history.execute(add(button), &mut b.doc).expect("add");
    assert!(b.dark([60.0, 100.0, 200.0, 130.0]) > 0.01);
    assert_eq!(b.setup("دکمه", 0).1.label, "پاک کردن");
    let odd = Setup { total: Some(Total::Of(Sum::Most, words(&["say \"hi\" \\ دکمه"]))), ..text("Odd") };
    b.add(odd.clone(), [60.0, 200.0, 200.0, 220.0]);
    assert_eq!(b.setup("Odd", 0).1.total, odd.total);
}

#[test]
fn a_place_to_sign_is_not_a_signature_until_it_is_signed() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut b = one_of_each("mixed-sizes.pdf");
    assert_eq!((b.doc.signature_count(), b.field("Signed").value.len()), (0, 0));
    let place = [300.0, 264.0, 480.0, 300.0];
    let empty = b.dark(place);
    let about = pdf_core::pdf::sign::Reason { field: "Signed".into(), ..Default::default() };
    b.doc.sign_document(&fixture_bytes("test-signer-sm2.p12"), "pagify", &about).expect("sign");
    assert_eq!((b.doc.signature_count(), b.fields().len()), (1, 17));
    assert!(!b.field("Signed").value.is_empty() && b.dark(place) > empty + 0.01, "who signed is not drawn");
    let checked = b.doc.validate_signatures().expect("check");
    assert_eq!(checked.len(), 1);
    check_with_qpdf(&b.saved(), "a form signed in its place");
    // Once signed, the form can be filled in but not built on.
    b.fill(&[("Name", "Bo")]);
    assert!(b.try_do(FormEdit::Remove { spots: vec![b.setup("Name", 0).0] }).unwrap_err().contains("signed"));
    assert!(b.doc.sign_document(&fixture_bytes("test-signer-sm2.p12"), "pagify", &about).is_err(), "signed twice");
}

#[test]
fn totals_are_worked_out_in_the_order_they_are_put_in() {
    let Some(()) = skip_without_pdfium() else { return };
    let _one = serial();
    let mut b = Built::on("mixed-sizes.pdf");
    let sum = |name: &str, of: &[&str]| Setup { total: Some(Total::Of(Sum::Sum, words(of))), ..text(name) };
    let at = |n: usize| vec![(0, [60.0, 100.0 + 30.0 * n as f32, 200.0, 120.0 + 30.0 * n as f32])];
    // The grand total was made before the one it is worked out from.
    let fields = vec![(text("A"), at(0)), (text("B"), at(1)), (sum("Grand", &["Both", "A"]), at(2)), (sum("Both", &["A", "B"]), at(3))];
    b.go(FormEdit::AddAll { fields: fields.clone() });
    let order = |b: &Built| {
        let bytes = b.doc.plain_bytes().expect("bytes");
        form::totals(&File::parse(&bytes).expect("parse")).expect("totals").into_iter().map(|(n, _)| n).collect::<Vec<_>>()
    };
    assert_eq!(order(&b), ["Grand", "Both"]);
    b.fill(&[("A", "1"), ("B", "2")]);
    assert_eq!((b.field("Both").value, b.field("Grand").value), (words(&["3"]), words(&["1"])));
    b.go(FormEdit::Totals { names: words(&["Both", "Grand"]) });
    b.fill(&[]);
    assert_eq!((order(&b), b.field("Grand").value), (words(&["Both", "Grand"]), words(&["4"])));
    // Any that is not named stays, after the others.
    b.go(FormEdit::Totals { names: words(&["Grand"]) });
    assert_eq!(order(&b), ["Grand", "Both"]);
    check_with_qpdf(&b.saved(), "a form with its totals in another order");
    // Fields put on together come off together, and no two of them can share a name.
    for _ in 0..5 {
        b.history.undo(&mut b.doc).expect("undo");
    }
    assert!(b.fields().is_empty());
    assert!(b.try_do(FormEdit::AddAll { fields: vec![fields[0].clone(), fields[0].clone()] }).unwrap_err().contains("two of the new fields"));
}
