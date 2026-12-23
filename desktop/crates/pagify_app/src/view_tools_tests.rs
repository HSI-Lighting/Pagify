//! Night Mode, Read Mode, rulers and guide lines, and two views of a document.

use super::ui_tests::{click, fixture, harness_60fps};
use super::*;
use crate::view_tools::Unit;
use egui_kittest::Harness;

type H = Harness<'static, PagifyApp>;

const NONE: egui::Modifiers = egui::Modifiers::NONE;

fn open(name: &str) -> H {
    harness_60fps(&fixture(name), false)
}

fn run(h: &mut H, line: &str) {
    h.state_mut().submit(line);
    h.run_steps(4);
}

fn point(h: &mut H, at: egui::Pos2) {
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(2);
}

fn button(h: &mut H, pos: egui::Pos2, pressed: bool) {
    h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: NONE });
    h.run_steps(2);
}

fn drag(h: &mut H, from: egui::Pos2, to: egui::Pos2) {
    point(h, from);
    button(h, from, true);
    point(h, from.lerp(to, 0.5));
    point(h, to);
    button(h, to, false);
}

#[test]
fn dark_and_light_change_places_and_a_colour_keeps_its_hue() {
    let mut image = egui::ColorImage::new([3, 1], vec![egui::Color32::WHITE, egui::Color32::BLACK, egui::Color32::from_rgb(0, 0, 160)]);
    view_tools::darken(&mut image);
    let [paper, ink, blue] = [image.pixels[0], image.pixels[1], image.pixels[2]];
    assert_eq!(paper, view_tools::paper(true));
    assert!(paper.r() < 40 && ink.r() > 200, "{paper:?} {ink:?}");
    assert!(blue.b() > blue.r() + 80 && blue.r() == blue.g(), "still blue, and lighter: {blue:?}");
}

#[test]
fn night_mode_draws_the_pages_again_and_leaves_the_file_alone() {
    let mut h = open("single-page.pdf");
    run(&mut h, "nightmode");
    assert!(h.state().tab().doc.as_ref().unwrap().night);
    assert!(h.state().tab().doc.as_ref().unwrap().caches.drawn_now(0));
    assert!(h.state_mut().tab_with_unsaved_work().is_none(), "the PDF is as it was");
    run(&mut h, "nightmode");
    assert!(!h.state().tab().doc.as_ref().unwrap().night);
}

#[test]
fn read_mode_gives_the_pages_the_room_and_escape_or_ctrl_h_ends_it() {
    let mut h = open("single-page.pdf");
    let small = h.state().tab().view_state.canvas_pt;
    run(&mut h, "readmode");
    let big = h.state().tab().view_state.canvas_pt;
    assert!(big.x > small.x && big.y > small.y + 60.0, "{small:?} {big:?}");
    h.key_press_modifiers(NONE, egui::Key::Escape);
    h.run_steps(4);
    assert_eq!(h.state().tab().view_state.canvas_pt, small);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::H);
    h.run_steps(4);
    assert!(h.state().ui_state.read_mode);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::H);
    h.run_steps(4);
    assert!(!h.state().ui_state.read_mode);
}

#[test]
fn a_guide_is_dragged_out_of_a_ruler_moved_and_put_away() {
    let mut h = open("single-page.pdf");
    run(&mut h, "ruler");
    let pages = h.state().tab().view_state.viewport_rect.unwrap();
    let view = h.state().tab().view_state.last_view.unwrap();
    let on = |x: f64, y: f64| view.to_screen(AppPoint { x, y });
    // From the top ruler, a line across.
    drag(&mut h, egui::pos2(pages.center().x, pages.top() - 8.0), on(200.0, 300.0));
    let guides = h.state().tab().panels.view.guides.clone();
    assert_eq!(guides.len(), 1, "{guides:?}");
    assert!(!guides[0].upright && (guides[0].at - 300.0).abs() < 1.0, "{guides:?}");
    // From the left one, a line up and down.
    drag(&mut h, egui::pos2(pages.left() - 8.0, pages.center().y), on(150.0, 200.0));
    assert!(h.state().tab().panels.view.guides[1].upright);
    // Taken hold of again.
    drag(&mut h, on(120.0, 300.0), on(120.0, 350.0));
    let guides = h.state().tab().panels.view.guides.clone();
    assert!(guides.iter().any(|g| !g.upright && (g.at - 350.0).abs() < 1.0), "{guides:?}");
    // Back onto the ruler.
    drag(&mut h, on(120.0, 350.0), egui::pos2(pages.center().x, pages.top() - 8.0));
    assert_eq!(h.state().tab().panels.view.guides.len(), 1);
    assert_eq!(h.state().prefs_state.view.unit, Unit::Millimetres);
}

#[test]
fn two_views_scroll_and_zoom_by_themselves_and_keep_to_one_document() {
    let mut h = open("pages-ladder.pdf");
    run(&mut h, "viewsplit");
    let area = h.state().tab().view_state.viewport_rect.unwrap();
    let other = |h: &H| h.state().tab().panels.view.split.as_ref().map(|s| (s.other.view.viewport_rect.unwrap(), s.other.view.page, s.other.view.zoom)).unwrap();
    assert!(other(&h).0.left() > area.right(), "side by side");
    // The pointer in the right one makes it the one in use.
    let there = other(&h).0.center();
    point(&mut h, there);
    assert!(h.state().tab().view_state.viewport_rect.unwrap().contains(there));
    run(&mut h, "page 3");
    run(&mut h, "zoom 200");
    assert_eq!(h.state().tab().view_state.page, 2);
    assert_eq!(other(&h).1, 0, "the left one stays where it was");
    assert_ne!(other(&h).2, h.state().tab().view_state.zoom);
    // A page taken out is gone from both.
    let count = h.state().tab().doc.as_ref().unwrap().page_count;
    run(&mut h, "deletepage 1");
    h.run_steps(4);
    let split = h.state().tab().panels.view.split.as_ref().unwrap();
    assert_eq!((h.state().tab().doc.as_ref().unwrap().page_count, split.other.doc.page_count), (count - 1, count - 1));
    assert!(split.other.doc.caches.drawn_now(0));
    run(&mut h, "undo");
    h.run_steps(4);
    assert_eq!(h.state().tab().doc.as_ref().unwrap().page_count, count, "{:?}", h.state().cmd.history().iter().map(|e| e.text.clone()).collect::<Vec<_>>());
    assert_eq!(h.state().tab().panels.view.split.as_ref().unwrap().other.doc.page_count, count);
    // One above the other, and then one again.
    run(&mut h, "viewsplit");
    assert!(h.state().tab().panels.view.split.as_ref().unwrap().stacked);
    run(&mut h, "viewsplit");
    assert!(h.state().tab().panels.view.split.is_none());
}

#[test]
fn unsaved_work_is_the_documents_whichever_view_it_was_done_in() {
    let mut h = open("single-page.pdf");
    run(&mut h, "viewsplit");
    let there = h.state().tab().panels.view.split.as_ref().unwrap().other.view.viewport_rect.unwrap().center();
    assert!(h.state_mut().tab_with_unsaved_work().is_none());
    point(&mut h, there);
    assert!(h.state_mut().tab_with_unsaved_work().is_none(), "looking is not a change");
    click(&mut h, there);
    assert!(h.state_mut().tab_with_unsaved_work().is_none());
}
