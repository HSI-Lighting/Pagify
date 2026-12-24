//! Building a form with a real mouse and keyboard.

use super::form_build::{arranged, next_name, Arrange, Copies};
use super::ui_tests::{click, fixture, harness_60fps, press_enter};
use super::*;
use pagify_shell::form_find::label_beside;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pdf_core::pdf::form::{Field, FieldKind, FormEdit, Press, Setup};
use pdf_core::pdf::form_script::{Format, Sum, Total};

type H = Harness<'static, PagifyApp>;

const NONE: egui::Modifiers = egui::Modifiers::NONE;

fn open(name: &str) -> H {
    harness_60fps(&fixture(name), false)
}

fn spot(h: &H, x: f64, y: f64) -> egui::Pos2 {
    h.state().tab().view_state.last_view.expect("the page was never drawn").to_screen(AppPoint { x, y })
}

fn click_page(h: &mut H, x: f64, y: f64) {
    let at = spot(h, x, y);
    click(h, at);
    h.run_steps(4);
}

fn button(h: &mut H, at: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) {
    h.input_mut().events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
    h.run_steps(1);
}

fn drag(h: &mut H, from: (f64, f64), to: (f64, f64)) {
    let (a, b) = (spot(h, from.0, from.1), spot(h, to.0, to.1));
    h.input_mut().events.push(egui::Event::PointerMoved(a));
    h.run_steps(1);
    button(h, a, true, NONE);
    for part in [0.3, 0.7, 1.0] {
        h.input_mut().events.push(egui::Event::PointerMoved(a + (b - a) * part));
        h.run_steps(1);
    }
    button(h, b, false, NONE);
    h.run_steps(4);
}

fn key(h: &mut H, key: egui::Key, modifiers: egui::Modifiers) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

fn run(h: &mut H, line: &str) {
    h.state_mut().submit(line);
    h.run_steps(4);
}

/// The form as the document itself has it.
fn fields(h: &H) -> Vec<Field> {
    let bytes = h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap();
    pdf_core::pdf::form::read(&pdf_core::pdf::File::parse(&bytes).unwrap()).unwrap()
}

fn setup(h: &H, name: &str) -> Setup {
    let bytes = h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap();
    let all = pdf_core::pdf::form::setups(&pdf_core::pdf::File::parse(&bytes).unwrap()).unwrap();
    all.into_iter().find(|(_, s)| s.name == name).unwrap_or_else(|| panic!("no field {name}")).1
}

fn field(h: &H, name: &str) -> Field {
    fields(h).into_iter().find(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}: {}", said(h)))
}

fn names(h: &H) -> Vec<String> {
    fields(h).into_iter().map(|f| f.name).collect()
}

fn said(h: &H) -> String {
    h.state().cmd.history().iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n")
}

fn picked(h: &H) -> usize {
    h.state().building().map_or(0, |b| b.picked.len())
}

/// Change the open window's settings as its boxes would.
fn set(h: &mut H, change: impl FnOnce(&mut Setup)) {
    change(&mut h.state_mut().building_mut().and_then(|b| b.settings.as_mut()).expect("no settings window").now);
    h.run_steps(1);
    h.get_by_label("Apply").click();
    h.run_steps(4);
}

fn near(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.5)
}

#[test]
fn a_field_is_drawn_named_filled_in_and_undone() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "fieldtext");
    drag(&mut h, (100.0, 100.0), (260.0, 124.0));
    assert!(near(field(&h, "Text1").widgets[0].rect, [100.0, 100.0, 260.0, 124.0]), "{:?}", fields(&h));
    // Its window is open with the name ready to be typed over, and Enter applies it.
    assert!(h.state().building().unwrap().settings.is_some());
    key(&mut h, egui::Key::A, egui::Modifiers::COMMAND);
    h.input_mut().events.push(egui::Event::Text("Full name".into()));
    h.run_steps(2);
    press_enter(&mut h, NONE);
    h.run_steps(4);
    assert_eq!(names(&h), ["Full name"], "{}", said(&h));
    // Escape by Escape, back to filling in.
    for _ in 0..3 {
        key(&mut h, egui::Key::Escape, NONE);
    }
    assert!(h.state().building().is_none());
    click_page(&mut h, 180.0, 112.0);
    h.input_mut().events.push(egui::Event::Text("Ada".into()));
    h.run_steps(2);
    press_enter(&mut h, NONE);
    h.run_steps(4);
    assert_eq!(field(&h, "Full name").value, ["Ada"]);
    for _ in 0..3 {
        run(&mut h, "undo");
    }
    assert!(names(&h).is_empty(), "{:?}", names(&h));
}

#[test]
fn every_tool_puts_its_kind_down_by_a_click() {
    let mut h = open("mixed-sizes.pdf");
    let tools = pagify_shell::verbs::NewField::ALL;
    for (n, tool) in tools.into_iter().enumerate() {
        run(&mut h, tool.verb());
        assert!(h.state().building_is(tool.verb()));
        click_page(&mut h, 60.0, 60.0 + 80.0 * n as f64);
        key(&mut h, egui::Key::Escape, NONE);
        assert_eq!(fields(&h).len(), n + 1, "{tool:?}: {}", said(&h));
    }
    let kinds: Vec<FieldKind> = fields(&h).iter().map(|f| f.kind).collect();
    use FieldKind::*;
    assert_eq!(kinds, [Text, Text, Check, Radio, Combo, List, Button, Button, Signature]);
    assert!(matches!(field(&h, "Date1").format, Format::Date(_)));
    assert_eq!(field(&h, "Image1").press, Some(Press::Picture));
    // The buttons of one group are put down one after the other.
    run(&mut h, "fieldradio");
    click_page(&mut h, 120.0, 300.0);
    assert_eq!(field(&h, "Group1").widgets.len(), 2);
}

#[test]
fn fields_are_moved_resized_copied_and_taken_off() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "fieldtext");
    drag(&mut h, (100.0, 100.0), (200.0, 120.0));
    key(&mut h, egui::Key::Escape, NONE);
    drag(&mut h, (150.0, 110.0), (190.0, 160.0));
    assert!(near(field(&h, "Text1").widgets[0].rect, [140.0, 150.0, 240.0, 170.0]), "{:?}", field(&h, "Text1"));
    // By its lower right corner.
    drag(&mut h, (240.0, 170.0), (300.0, 190.0));
    assert!(near(field(&h, "Text1").widgets[0].rect, [140.0, 150.0, 300.0, 190.0]), "{:?}", field(&h, "Text1"));
    // Not off the page.
    drag(&mut h, (200.0, 170.0), (-300.0, 170.0));
    assert!(field(&h, "Text1").widgets[0].rect[0].abs() < 0.6);
    h.input_mut().events.push(egui::Event::Copy);
    h.run_steps(3);
    h.input_mut().events.push(egui::Event::Paste("x".into()));
    h.run_steps(5);
    assert_eq!(names(&h), ["Text1", "Text2"], "{}", said(&h));
    assert_eq!(picked(&h), 1, "the copy is the one picked");
    key(&mut h, egui::Key::Delete, NONE);
    assert_eq!(names(&h), ["Text1"]);
    run(&mut h, "undo");
    assert_eq!(names(&h).len(), 2);
    // Both by a box round them, then moved with the arrows.
    drag(&mut h, (400.0, 60.0), (1.0, 400.0));
    assert_eq!(picked(&h), 2);
    let was = field(&h, "Text2").widgets[0].rect;
    key(&mut h, egui::Key::ArrowDown, NONE);
    h.run_steps(60);
    let now = field(&h, "Text2").widgets[0].rect;
    assert!(now[1] > was[1] + 0.5 && (now[0] - was[0]).abs() < 0.1, "{was:?} {now:?}");
}

#[test]
fn copies_go_in_rows_and_onto_other_pages() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "fieldtext");
    drag(&mut h, (50.0, 100.0), (150.0, 120.0));
    key(&mut h, egui::Key::Escape, NONE);
    assert!(h.state_mut().make_copies(&Copies::Grid { across: 2, down: 3, beside: 5.0, below: 5.0 }));
    h.run_steps(5);
    assert_eq!(names(&h), ["Text1", "Text2", "Text3", "Text4", "Text5", "Text6"]);
    assert!(!h.state_mut().make_copies(&Copies::Grid { across: 1, down: 50, beside: 5.0, below: 5.0 }));
    click_page(&mut h, 100.0, 110.0);
    assert!(h.state_mut().make_copies(&Copies::Pages("all".into())));
    h.run_steps(5);
    assert_eq!(field(&h, "Text1").widgets.iter().map(|w| w.page).collect::<Vec<_>>(), [0, 1, 2, 3]);
    run(&mut h, "undo");
    run(&mut h, "undo");
    assert_eq!((names(&h).len(), field(&h, "Text1").widgets.len()), (1, 1));
}

#[test]
fn settings_are_applied_refused_and_let_go() {
    let mut h = open("mixed-sizes.pdf");
    for (n, at) in [100.0, 140.0, 180.0].into_iter().enumerate() {
        run(&mut h, "fieldtext");
        click_page(&mut h, 60.0, at);
        assert_eq!(fields(&h).len(), n + 1, "{}", said(&h));
    }
    // The third is the sum of the others, and is worked out at once.
    let of = vec!["Text1".to_owned(), "Text2".to_owned()];
    set(&mut h, |s| {
        s.format = Format::Number(Default::default());
        s.total = Some(Total::Of(Sum::Sum, of));
        s.read_only = true;
    });
    assert_eq!(field(&h, "Text3").value, ["0"], "{}", said(&h));
    // Another field: the window goes on to it. A name that is no name is refused, and
    // let go the second time.
    click_page(&mut h, 80.0, 100.0);
    assert_eq!(h.state().building().unwrap().settings.as_ref().unwrap().was.name, "Text1");
    set(&mut h, |s| s.name = "a.b".into());
    assert!(said(&h).contains("dot"), "{}", said(&h));
    click_page(&mut h, 400.0, 500.0);
    assert!(h.state().building().unwrap().settings.is_none());
    assert_eq!(names(&h), ["Text1", "Text2", "Text3"]);
    // Changed and not applied: a click elsewhere does it.
    let at = spot(&h, 80.0, 100.0);
    click(&mut h, at);
    click(&mut h, at);
    h.run_steps(4);
    let b = h.state_mut().building_mut().unwrap();
    b.settings.as_mut().expect("no window by a double click").now.hint = "How many".into();
    click_page(&mut h, 400.0, 500.0);
    assert_eq!(field(&h, "Text1").hint, "How many");
}

#[test]
fn one_radio_button_leaves_its_group_or_the_whole_group_is_renamed() {
    let mut h = open("mixed-sizes.pdf");
    for x in [60.0, 90.0, 120.0] {
        run(&mut h, "fieldradio");
        click_page(&mut h, x, 100.0);
    }
    assert_eq!(field(&h, "Group1").widgets.len(), 3, "{}", said(&h));
    set(&mut h, |s| s.name = "Other".into());
    assert_eq!((field(&h, "Group1").widgets.len(), field(&h, "Other").widgets.len()), (2, 1));
    // And back again: a name another group has joins it.
    set(&mut h, |s| s.name = "Group1".into());
    assert_eq!((names(&h).len(), field(&h, "Group1").widgets.len()), (1, 3), "{}", said(&h));
    h.state_mut().building_mut().unwrap().settings.as_mut().unwrap().whole = true;
    set(&mut h, |s| s.name = "Size".into());
    assert_eq!(names(&h), ["Size"]);
}

#[test]
fn choices_are_typed_one_after_the_other() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "fieldcombo");
    click_page(&mut h, 60.0, 100.0);
    for word in ["Red", "Green"] {
        let at = h.get_by_label("Add").rect().left_center() - egui::vec2(60.0, 0.0);
        click(&mut h, at);
        h.input_mut().events.push(egui::Event::Text(word.into()));
        h.run_steps(2);
        press_enter(&mut h, NONE);
        h.run_steps(3);
    }
    h.get_by_label("Apply").click();
    h.run_steps(4);
    assert_eq!(setup(&h, "Combo1").choices.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["Red", "Green"], "{}", said(&h));
}

#[test]
fn a_date_is_chosen_from_a_calendar() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "fielddate");
    click_page(&mut h, 60.0, 100.0);
    for _ in 0..3 {
        key(&mut h, egui::Key::Escape, NONE);
    }
    click_page(&mut h, 90.0, 100.0);
    h.input_mut().events.push(egui::Event::Text("05/02/2024".into()));
    h.run_steps(3);
    // The month the date is in, once it is opened again.
    press_enter(&mut h, NONE);
    h.run_steps(3);
    assert_eq!(field(&h, "Date1").value, ["05/02/2024"]);
    h.state_mut().tab_mut().panels.form.entry = None;
    h.run_steps(3);
    click_page(&mut h, 90.0, 100.0);
    assert!(h.query_by_label("29").is_some(), "a leap year's February");
    assert!(h.query_by_label("30").is_none());
    h.get_by_label("29").click();
    h.run_steps(4);
    assert_eq!(field(&h, "Date1").value, ["29/02/2024"], "{}", said(&h));
}

#[test]
fn a_picture_is_put_on_its_field_no_finer_than_print_shows() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "fieldimage");
    click_page(&mut h, 60.0, 100.0);
    let path = std::env::temp_dir().join("pagify-field-picture.png");
    image::RgbaImage::from_pixel(1600, 800, image::Rgba([200, 0, 0, 255])).save(&path).unwrap();
    let before = h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap().len();
    h.state_mut().put_picture(0, 0, &path).expect("picture");
    h.run_steps(4);
    let after = h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap().len();
    assert!(after > before && after < before + 40_000, "{before} {after}");
    run(&mut h, "undo");
    assert_eq!(h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap().len(), before);
}

#[test]
fn a_place_to_sign_opens_sign_and_certify_for_it() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "fieldsignature");
    click_page(&mut h, 60.0, 100.0);
    for _ in 0..3 {
        key(&mut h, egui::Key::Escape, NONE);
    }
    click_page(&mut h, 100.0, 100.0);
    assert_eq!(h.state().tab().panels.sign_ask.as_ref().map(|a| a.field.as_str()), Some("Signature1"), "{}", said(&h));
}

#[test]
fn a_tool_of_another_kind_ends_the_work_on_fields() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "editfields");
    assert!(h.state().building_is("editfields"));
    run(&mut h, "edittext");
    assert!(h.state().building().is_none());
    run(&mut h, "editfields");
    run(&mut h, "editfields");
    assert!(h.state().building().is_none(), "the button turns it off too");
}

#[test]
fn boxes_are_lined_up_and_spread() {
    let boxes = [[10.0, 10.0, 30.0, 20.0], [50.0, 14.0, 60.0, 44.0], [90.0, 0.0, 100.0, 10.0]];
    assert_eq!(arranged(Arrange::Left, &boxes)[1], [10.0, 14.0, 20.0, 44.0]);
    assert_eq!(arranged(Arrange::Middle, &boxes)[1], [50.0, 0.0, 60.0, 30.0]);
    assert_eq!(arranged(Arrange::SameWidth, &boxes)[1], [50.0, 14.0, 70.0, 44.0]);
    let spread = arranged(Arrange::SpreadAcross, &boxes);
    assert_eq!((spread[0], spread[1][0], spread[2]), (boxes[0], 55.0, boxes[2]));
    assert_eq!(arranged(Arrange::SpreadDown, &[]), Vec::<[f32; 4]>::new());
    assert_eq!(next_name("Text1", &|n| n == "Text1" || n == "Text2"), "Text3");
    assert_eq!(next_name("Name", &|_| false), "Name1");
}

#[test]
fn a_tooltip_is_the_words_beside_the_field() {
    let run = |s: &str, l: f32, t: f32, r: f32| (s.to_owned(), [l, t, r, t + 10.0]);
    let runs = [run("First", 20.0, 100.0, 42.0), run("name:", 45.0, 100.0, 70.0), run("Far away", 20.0, 200.0, 60.0), run("I agree", 122.0, 150.0, 150.0), run("Remarks", 100.0, 238.0, 140.0)];
    let of = |kind, rect, others: &[[f32; 4]]| label_beside(kind, rect, &runs, others);
    assert_eq!(of(FieldKind::Text, [80.0, 98.0, 200.0, 112.0], &[]).as_deref(), Some("First name"));
    // Behind another field it is that one's.
    assert_eq!(of(FieldKind::Text, [210.0, 98.0, 300.0, 112.0], &[[80.0, 98.0, 200.0, 112.0]]), None);
    assert_eq!(of(FieldKind::Check, [106.0, 149.0, 118.0, 161.0], &[]).as_deref(), Some("I agree"));
    assert_eq!(of(FieldKind::Text, [100.0, 250.0, 300.0, 300.0], &[]).as_deref(), Some("Remarks"));
}

#[test]
fn a_field_on_a_turned_page_goes_where_it_is_drawn() {
    for (by, turned) in [("rotate 90", None), ("rotatepages 1 1", Some(90)), ("rotatepages 1 2", Some(180)), ("rotatepages 1 3", Some(270))] {
        let mut h = open("mixed-sizes.pdf");
        run(&mut h, by);
        h.run_steps(5);
        let bytes = h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap();
        assert!(turned.is_none_or(|t| String::from_utf8_lossy(&bytes).contains(&format!("/Rotate {t}"))), "the page was not turned: {}", said(&h));
        run(&mut h, "fieldtext");
        drag(&mut h, (100.0, 260.0), (260.0, 284.0));
        let shown = |h: &H| h.state().tab().panels.form.fields.first().map(|f| f.widgets[0].rect).unwrap_or_default();
        assert!(near(shown(&h), [100.0, 260.0, 260.0, 284.0]), "{by}: {:?} {}", shown(&h), said(&h));
        key(&mut h, egui::Key::Escape, NONE);
        drag(&mut h, (150.0, 272.0), (170.0, 302.0));
        assert!(near(shown(&h), [120.0, 290.0, 280.0, 314.0]), "{by}: {:?}", shown(&h));
        run(&mut h, "undo");
        assert!(near(shown(&h), [100.0, 260.0, 260.0, 284.0]), "{by}: {:?}", shown(&h));
    }
}

#[test]
fn a_printed_form_becomes_one_to_fill_in_and_goes_back() {
    let mut h = open("paper-form.pdf");
    run(&mut h, "formrecognise");
    assert_eq!(fields(&h).len(), 21, "{}", said(&h));
    // Named after the words beside each, and like ones told apart.
    assert_eq!(field(&h, "Comments 3").widgets[0].page, 0);
    let passport = setup(&h, "Passport no");
    assert!(passport.comb && passport.longest == Some(8) && passport.hint == "Passport no" && passport.edge.is_none());
    assert_eq!(setup(&h, "Date").format, Format::Date("dd/mm/yyyy".into()));
    assert_eq!((field(&h, "Gender").widgets.len(), field(&h, "Signature").kind), (2, FieldKind::Signature));
    // Being worked on, and nothing more is found the second time.
    assert!(h.state().building_is("editfields"));
    run(&mut h, "formrecognise");
    assert!(said(&h).contains("no more places") && fields(&h).len() == 21);
    // Filled in by a click on it.
    run(&mut h, "editfields");
    click_page(&mut h, 200.0, 84.0);
    h.input_mut().events.push(egui::Event::Text("Sara".into()));
    h.run_steps(2);
    press_enter(&mut h, NONE);
    h.run_steps(4);
    assert_eq!(field(&h, "Full name").value, ["Sara"], "{}", said(&h));
    // Two steps back: the answer, then all of the fields.
    run(&mut h, "undo");
    run(&mut h, "undo");
    assert!(fields(&h).is_empty());
}

#[test]
fn a_page_with_nothing_to_fill_in_says_so() {
    let mut h = open("mixed-sizes.pdf");
    run(&mut h, "formrecognise");
    assert!(fields(&h).is_empty() && !said(&h).contains("made on"), "{}", said(&h));
    run(&mut h, "calcorder");
    assert!(said(&h).contains("no field of this document is worked out"), "{}", said(&h));
}

#[test]
fn totals_are_put_in_order_in_their_window() {
    let mut h = open("mixed-sizes.pdf");
    let sum = |name: &str, of: &[&str]| Setup { total: Some(Total::Of(Sum::Sum, of.iter().map(|n| n.to_string()).collect())), ..Setup::new(FieldKind::Text, name) };
    let price = Setup { start: vec!["5".into()], ..Setup::new(FieldKind::Text, "Price") };
    let all = [price, sum("Grand", &["Net", "Price"]), sum("Net", &["Price"])];
    let edits = all.into_iter().enumerate().map(|(n, setup)| FormEdit::Add { setup, places: vec![(0, [60.0, 100.0 + 30.0 * n as f32, 200.0, 120.0 + 30.0 * n as f32])] });
    let edits = edits.collect();
    h.state_mut().rebuild(edits);
    h.run_steps(4);
    assert_eq!(field(&h, "Grand").value, ["5"]);
    run(&mut h, "calcorder");
    assert!(h.query_by_label_contains("Needs Net").is_some());
    h.get_by_label("Down").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Needs Net").is_none());
    h.get_by_label("Up").click();
    h.run_steps(3);
    h.get_by_label("Sort for me").click();
    h.run_steps(3);
    h.get_by_label("OK").click();
    h.run_steps(5);
    assert_eq!(field(&h, "Grand").value, ["10"], "{}", said(&h));
    // Opened again it is as it was left, and Escape changes nothing.
    run(&mut h, "calcorder");
    let order: Vec<String> = h.state().tab().panels.form.order.as_ref().unwrap().totals.iter().map(|(n, _)| n.clone()).collect();
    assert_eq!(order, ["Net", "Grand"]);
    key(&mut h, egui::Key::Escape, NONE);
    assert!(h.state().tab().panels.form.order.is_none());
    run(&mut h, "undo");
    assert_eq!(field(&h, "Grand").value, ["5"]);
}

#[test]
fn totals_that_go_round_in_a_circle_are_still_all_there() {
    let of = |name: &str, from: &str| (name.to_string(), Total::Of(Sum::Sum, vec![from.to_string()]));
    let sorted = |all| crate::form_whole::sorted(all).into_iter().map(|(n, _)| n).collect::<String>();
    assert_eq!(sorted(vec![of("a", "b"), of("b", "a"), of("c", "c")]).len(), 3);
    assert_eq!(sorted(vec![of("a", "b"), of("b", "c"), of("c", "x")]), "cba");
}
