//! Filling in a form with a real mouse and keyboard, and its answers as files.

use super::ui_tests::{click, fixture, harness_60fps, press_enter};
use super::*;
use crate::combine::Source;
use crate::forms::forms_to_sheet;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

type H = Harness<'static, PagifyApp>;

fn form() -> H {
    harness_60fps(&fixture("form-full.pdf"), false)
}

fn click_page(h: &mut H, x: f64, y: f64) {
    let at = h.state().tab().view_state.last_view.expect("the page was never drawn").to_screen(AppPoint { x, y });
    click(h, at);
    h.run_steps(3);
}

fn write(h: &mut H, words: &str) {
    h.input_mut().events.push(egui::Event::Text(words.into()));
    h.run_steps(2);
}

fn key(h: &mut H, key: egui::Key, modifiers: egui::Modifiers) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

/// What the document itself holds, not what the window thinks.
fn value(h: &H, name: &str) -> Vec<String> {
    let bytes = h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap();
    let fields = pdf_core::pdf::form::read(&pdf_core::pdf::File::parse(&bytes).unwrap()).unwrap();
    fields.into_iter().find(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}")).value
}

fn editing(h: &H) -> Option<String> {
    h.state().tab().panels.form.entry.as_ref().map(|e| e.name.clone())
}

fn said(h: &H) -> String {
    h.state().cmd.history().iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n")
}

const NONE: egui::Modifiers = egui::Modifiers::NONE;

#[test]
fn a_field_is_typed_in_where_it_is_and_enter_applies_it() {
    let mut h = form();
    click_page(&mut h, 200.0, 92.0);
    assert_eq!(editing(&h).as_deref(), Some("Name"));
    write(&mut h, "Ada");
    press_enter(&mut h, NONE);
    h.run_steps(3);
    assert_eq!((editing(&h), value(&h, "Name")), (None, vec!["Ada".to_owned()]));
    h.state_mut().submit("undo");
    h.run_steps(3);
    assert!(value(&h, "Name").concat().is_empty());
}

#[test]
fn shift_enter_is_a_new_line_and_a_click_elsewhere_applies() {
    let mut h = form();
    click_page(&mut h, 200.0, 140.0);
    write(&mut h, "one");
    press_enter(&mut h, egui::Modifiers::SHIFT);
    h.run_steps(2);
    write(&mut h, "two");
    assert_eq!(editing(&h).as_deref(), Some("Notes"));
    click_page(&mut h, 500.0, 700.0);
    assert_eq!(editing(&h), None);
    assert_eq!(value(&h, "Notes").concat().replace('\r', "\n"), "one\ntwo");
}

#[test]
fn tab_goes_to_the_next_field_and_back_and_escape_leaves_it_alone() {
    let mut h = form();
    click_page(&mut h, 200.0, 92.0);
    write(&mut h, "Ada");
    key(&mut h, egui::Key::Tab, NONE);
    assert_eq!((editing(&h).as_deref(), value(&h, "Name").concat().as_str()), (Some("Notes"), "Ada"));
    write(&mut h, "x");
    key(&mut h, egui::Key::Tab, egui::Modifiers::SHIFT);
    assert_eq!((editing(&h).as_deref(), value(&h, "Notes").concat().as_str()), (Some("Name"), "x"));
    write(&mut h, "Bob");
    key(&mut h, egui::Key::Escape, NONE);
    assert_eq!((editing(&h), value(&h, "Name").concat().as_str()), (None, "Ada"));
}

#[test]
fn boxes_tick_by_click_and_by_space() {
    let mut h = form();
    click_page(&mut h, 158.0, 314.0);
    assert!(!value(&h, "Agree").is_empty(), "{}", said(&h));
    key(&mut h, egui::Key::Space, NONE);
    assert!(value(&h, "Agree").is_empty(), "space did not untick it");
    // Ctrl+Z works with the box still picked.
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    assert!(!value(&h, "Agree").is_empty(), "Ctrl+Z did not take the last tick back");
    click_page(&mut h, 188.0, 344.0);
    let second = value(&h, "Size");
    click_page(&mut h, 218.0, 344.0);
    assert!(!second.is_empty() && !value(&h, "Size").is_empty() && value(&h, "Size") != second);
}

#[test]
fn a_choice_is_taken_from_the_list_under_the_field() {
    let mut h = form();
    let was = value(&h, "Colour");
    click_page(&mut h, 200.0, 372.0);
    assert_eq!(editing(&h).as_deref(), Some("Colour"));
    key(&mut h, egui::Key::ArrowDown, NONE);
    key(&mut h, egui::Key::Enter, NONE);
    assert_eq!(editing(&h), None);
    assert_ne!(value(&h, "Colour"), was);
    // With the mouse, from the one that is not first.
    click_page(&mut h, 200.0, 372.0);
    let first = h.state().tab().panels.form.fields.iter().find(|f| f.name == "Colour").unwrap().choices[0].clone();
    let at = h.get_by_label(&first.1).rect().center();
    click(&mut h, at);
    h.run_steps(3);
    assert_eq!((editing(&h), value(&h, "Colour")), (None, vec![first.0]));
}

#[test]
fn what_a_field_cannot_hold_is_said_and_stays_open_once() {
    let mut h = form();
    click_page(&mut h, 180.0, 252.0);
    write(&mut h, "many");
    press_enter(&mut h, NONE);
    h.run_steps(3);
    assert_eq!(editing(&h).as_deref(), Some("row.qty"), "{}", said(&h));
    click_page(&mut h, 500.0, 700.0);
    assert_eq!((editing(&h), value(&h, "row.qty").concat().as_str()), (None, ""));
}

#[test]
fn fields_that_are_locked_do_not_open_and_the_command_box_stays_out_of_it() {
    let mut h = form();
    click_page(&mut h, 310.0, 282.0);
    assert_eq!(editing(&h), None);
    click_page(&mut h, 200.0, 92.0);
    write(&mut h, "undo");
    assert_eq!(h.state().cmd.input(), "");
    // Saved without Enter, it goes along.
    let to = std::env::temp_dir().join(format!("pagify-form-{}.pdf", std::process::id()));
    assert_eq!(h.state_mut().save(Some(to.clone())), SaveOutcome::Done);
    let _ = std::fs::remove_file(to);
    assert_eq!(value(&h, "Name"), ["undo"]);
}

#[test]
fn a_letter_the_forms_font_lacks_is_kept_too() {
    let mut h = form();
    click_page(&mut h, 200.0, 92.0);
    write(&mut h, "Łódź");
    press_enter(&mut h, NONE);
    h.run_steps(3);
    assert_eq!(value(&h, "Name"), ["Łódź"], "{}", said(&h));
}

#[test]
fn reset_asks_first_and_undo_brings_the_answers_back() {
    let mut h = form();
    click_page(&mut h, 200.0, 92.0);
    write(&mut h, "Ada");
    press_enter(&mut h, NONE);
    h.run_steps(3);
    // The Enter that runs the command is not also the answer to its question.
    h.state_mut().submit("resetform");
    press_enter(&mut h, NONE);
    h.run_steps(3);
    assert_eq!(value(&h, "Name"), ["Ada"]);
    let yes = h.get_by_label("Clear the form").rect().center();
    click(&mut h, yes);
    h.run_steps(3);
    assert!(value(&h, "Name").concat().is_empty());
    h.state_mut().submit("undo");
    h.run_steps(3);
    assert_eq!(value(&h, "Name"), ["Ada"]);
}

#[test]
fn answers_go_out_and_come_in_and_several_forms_make_one_sheet() {
    let dir = std::env::temp_dir().join(format!("pagify-forms-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = form();
    click_page(&mut h, 200.0, 92.0);
    write(&mut h, "Ada");
    press_enter(&mut h, NONE);
    h.run_steps(3);
    for kind in ["fdf", "xfdf", "xml", "txt", "csv"] {
        let to = dir.join(format!("answers.{kind}"));
        let fields = h.state().tab().panels.form.fields.clone();
        h.state_mut().export_answers(&fields, &to).unwrap();
        h.state_mut().submit("undo");
        h.run_steps(3);
        assert!(value(&h, "Name").concat().is_empty(), "{kind}");
        h.state_mut().import_answers(&to).unwrap();
        h.run_steps(3);
        assert_eq!(value(&h, "Name"), ["Ada"], "{kind}: {}", said(&h));
    }
    let to = dir.join("sheet.csv");
    let path = PathBuf::from(fixture("form-full.pdf"));
    let sources = |h: &H| vec![("open.pdf".to_owned(), h.state().read_from(&path).unwrap()), ("plain.pdf".into(), Source::Disk(fixture("single-page.pdf").into()))];
    let said = forms_to_sheet(sources(&h), &to, false).unwrap();
    assert!(said.contains("plain.pdf"), "{said}");
    forms_to_sheet(sources(&h), &to, true).unwrap();
    let sheet = String::from_utf8(std::fs::read(&to).unwrap()).unwrap();
    assert_eq!((sheet.lines().count(), sheet.matches("Ada").count()), (3, 2), "{sheet}");
    let _ = std::fs::remove_dir_all(dir);
}
