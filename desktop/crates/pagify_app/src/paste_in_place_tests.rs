//! **Paste in place.** Something copied on one page, put down on another at the
//! same position from the page's top-left corner in points — what the reader
//! saw, so a turned page shows it where it showed. Ordinary Paste keeps its
//! step away; a smaller page moves the copy in by the least distance.

use super::*;
use crate::ui_tests::fixture;
use pdf_core::document::Rect;

fn ladder() -> PagifyApp {
    let app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    assert!(app.tab().doc.is_some(), "pages-ladder did not open");
    app
}

fn go_to(app: &mut PagifyApp, page: usize) {
    app.tab_mut().view_state.page = page;
}

fn marks(app: &PagifyApp, page: usize) -> usize {
    app.tab().markup.existing(page).map(|l| l.objects().len()).unwrap_or(0)
}

/// One drawn object's box in page points from the displayed page's top-left.
fn shape_box(app: &PagifyApp, page: usize, index: usize) -> Rect {
    let layer = app.tab().markup.existing(page).expect("a layer on that page");
    let (lo, hi) = layer.objects()[index].bbox();
    let h = view_height(app, page) as f32;
    Rect { left: lo.x as f32, top: h - hi.y as f32, right: hi.x as f32, bottom: h - lo.y as f32 }
}

fn last_info(app: &PagifyApp) -> String {
    app.cmd
        .history()
        .iter()
        .rev()
        .find(|e| e.kind == Kind::Info)
        .map(|e| e.text.clone())
        .unwrap_or_default()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0
}

fn rect_close(a: Rect, b: Rect) -> bool {
    close(a.left, b.left) && close(a.top, b.top) && close(a.right, b.right) && close(a.bottom, b.bottom)
}

/// A placed picture drawn on `page` at `rect`, returning its index.
fn place_picture(app: &mut PagifyApp, page: usize, rect: Rect) -> usize {
    let before = app.tab().doc.as_ref().unwrap().session.placed_image_marks(page).unwrap().len();
    let content = ObjectClipboard::Image { rgba: [255u8, 0, 0, 255].repeat(4), width: 2, height: 2, rect };
    let at = rect_centre(rect);
    assert!(app.place_clipboard_content(page, at, content), "the picture was not placed");
    let after = app.tab().doc.as_ref().unwrap().session.placed_image_marks(page).unwrap();
    after[before].index
}

fn copy_placed_picture(app: &mut PagifyApp, page: usize, index: usize) {
    let page_marks = app.tab().doc.as_ref().unwrap().session.placed_image_marks(page).unwrap();
    let mark = page_marks.into_iter().find(|m| m.index == index).expect("that placed picture");
    app.tab_mut().selection.placed_image_selected =
        Some(PlacedImageSelected { page, index: mark.index, rect: mark.rect, rotation: mark.rotation });
    assert!(app.copy_object_selection(), "the picture was not copied");
}

fn pasted_marks(app: &PagifyApp, page: usize) -> Vec<pdf_core::document::PlacedImageMark> {
    app.tab().doc.as_ref().unwrap().session.placed_image_marks(page).unwrap()
}

#[test]
fn shapes_copied_on_one_page_paste_in_place_on_another_at_the_same_coordinates() {
    let mut app = ladder();
    go_to(&mut app, 0);
    app.submit("l 40,60 140,160");
    let source = shape_box(&app, 0, 0);
    app.submit("all");
    assert!(app.copy_object_selection(), "the shape was not copied");
    assert_eq!(marks(&app, 1), 0, "the target page starts bare");

    app.paste_in_place(1);

    assert_eq!(marks(&app, 1), 1, "the shape did not land on page 2: {}", last_info(&app));
    let pasted = shape_box(&app, 1, 0);
    assert!(rect_close(pasted, source), "pasted at {pasted:?}, copied from {source:?}");
}

/// **Drawn shapes on a page of another height.** Every other shape test moves
/// between pages 400 points tall, where dropping the height term still works;
/// the turned second page is shown 400 x 250, so the term is what keeps the
/// box where the reader saw it.
#[test]
fn drawn_shapes_on_a_turned_short_page_keep_their_box() {
    let mut app = ladder();
    go_to(&mut app, 0);
    app.submit("l 40,300 140,380");
    let source = shape_box(&app, 0, 0);
    app.submit("all");
    assert!(app.copy_object_selection(), "the shape was not copied");

    app.submit("rotatepages 2 1");
    assert_eq!(app.tab().doc.as_ref().unwrap().session.page_size(1).unwrap().height_pt as i32, 250);

    app.paste_in_place(1);

    assert_eq!(marks(&app, 1), 1, "the shape did not land on the turned page: {}", last_info(&app));
    let pasted = shape_box(&app, 1, 0);
    assert!(rect_close(pasted, source), "pasted at {pasted:?}, copied from {source:?}");
}

#[test]
fn a_lifted_object_pastes_in_place() {
    let mut app = PagifyApp::new(Some(&fixture("pictures.pdf")));
    let picture = app.tab().doc.as_ref().unwrap().session.images_on(0).unwrap().remove(0);
    let source = picture.rect;
    let sel = Selected { kind: SelectedKind::Object, page: 0, object: picture.object, rect: source, what: "the picture" };
    assert!(app.copy_page_object(&sel), "the drawing was not copied");
    assert!(matches!(app.clipboard_state.object_clipboard, Some(ObjectClipboard::Lifted { .. })), "not copied as lines");

    let before = drawn_objects(&app).len();
    app.paste_in_place(0);

    let after = drawn_objects(&app);
    let new: Vec<Rect> = after.into_iter().skip(before).map(|o| o.rect).collect();
    assert!(!new.is_empty(), "nothing was pasted: {}", last_info(&app));
    let union = new.iter().fold(new[0], |u, r| Rect {
        left: u.left.min(r.left),
        right: u.right.max(r.right),
        top: u.top.min(r.top),
        bottom: u.bottom.max(r.bottom),
    });
    assert!(rect_close(union, source), "lifted paste at {union:?}, copied from {source:?}");
}

/// Each drawing the page itself holds (not words, not what is inside a group).
fn drawn_objects(app: &PagifyApp) -> Vec<pdf_core::document::DrawnObject> {
    let mut drawn = app.tab().doc.as_ref().expect("open").session.drawn_objects(0).expect("drawn");
    drawn.retain(|d| d.depth == 0 && d.kind != pdf_core::document::DrawnKind::Words);
    drawn
}

#[test]
fn a_picture_pastes_in_place() {
    let mut app = ladder();
    go_to(&mut app, 0);
    let rect = Rect { left: 100.0, top: 100.0, right: 160.0, bottom: 160.0 };
    let index = place_picture(&mut app, 0, rect);
    copy_placed_picture(&mut app, 0, index);

    app.paste_in_place(1);

    let pasted = pasted_marks(&app, 1);
    assert_eq!(pasted.len(), 1, "the picture did not land on page 2: {}", last_info(&app));
    assert!(rect_close(pasted[0].rect, rect), "pasted at {:?}, copied from {rect:?}", pasted[0].rect);
}

#[test]
fn words_paste_in_place() {
    let mut app = PagifyApp::new(Some(&fixture("two-column.pdf")));
    let run = app.tab().doc.as_ref().unwrap().session.text_runs(0).unwrap().into_iter().next().expect("words");
    let sel = Selected { kind: SelectedKind::Object, page: 0, object: run.object, rect: run.rect, what: "the words" };
    assert!(app.copy_page_object(&sel), "the words were not copied");
    let before: Vec<usize> = app.tab().doc.as_ref().unwrap().session.text_runs(0).unwrap().iter().map(|r| r.object).collect();

    app.paste_in_place(0);

    let pasted: Vec<_> = app
        .tab()
        .doc
        .as_ref()
        .unwrap()
        .session
        .text_runs(0)
        .unwrap()
        .into_iter()
        .filter(|r| !before.contains(&r.object))
        .collect();
    assert!(!pasted.is_empty(), "no words were pasted: {}", last_info(&app));
    let left = pasted.iter().map(|r| r.rect.left).fold(f32::MAX, f32::min);
    let top = pasted.iter().map(|r| r.rect.top).fold(f32::MAX, f32::min);
    assert!(close(left, run.rect.left), "pasted left at {left}, copied from {}", run.rect.left);
    assert!(close(top, run.rect.top), "pasted top at {top}, copied from {}", run.rect.top);
}

#[test]
fn a_group_pastes_in_place() {
    let mut app = ladder();
    let at = AppPoint::new(120.0, 200.0);
    let rect = Rect { left: 90.0, top: 170.0, right: 150.0, bottom: 230.0 };
    let picture = |dx: f32, dy: f32| {
        (ObjectClipboard::Image { rgba: [0u8, 0, 255, 255].repeat(4), width: 2, height: 2, rect: Rect {
            left: 90.0, top: 170.0, right: 110.0, bottom: 190.0,
        } }, dx, dy)
    };
    app.clipboard_state.object_clipboard = Some(ObjectClipboard::Group(vec![picture(-30.0, -30.0), picture(30.0, 30.0)]));
    app.clipboard_state.paste_source = Some(PasteSource { at, rect, height: 400.0 });

    app.paste_in_place(0);

    let pasted = pasted_marks(&app, 0);
    assert_eq!(pasted.len(), 2, "the group did not land as two pieces: {}", last_info(&app));
    let mut centres: Vec<(f32, f32)> = pasted
        .iter()
        .map(|m| ((m.rect.left + m.rect.right) / 2.0, (m.rect.top + m.rect.bottom) / 2.0))
        .collect();
    centres.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert!(close(centres[0].0, 90.0) && close(centres[0].1, 170.0), "first piece at {centres:?}");
    assert!(close(centres[1].0, 150.0) && close(centres[1].1, 230.0), "second piece at {centres:?}");
}

#[test]
fn a_turned_page_shows_it_where_it_showed() {
    let mut app = ladder();
    go_to(&mut app, 0);
    let rect = Rect { left: 40.0, top: 60.0, right: 100.0, bottom: 120.0 };
    let index = place_picture(&mut app, 0, rect);
    copy_placed_picture(&mut app, 0, index);

    // Page 2 is turned a quarter-turn: 250 x 400 is shown 400 x 250.
    app.submit("rotatepages 2 1");
    assert_eq!(app.tab().doc.as_ref().unwrap().session.page_size(1).unwrap().height_pt as i32, 250);

    app.paste_in_place(1);

    let pasted = pasted_marks(&app, 1);
    assert_eq!(pasted.len(), 1, "the picture did not land on the turned page: {}", last_info(&app));
    assert!(rect_close(pasted[0].rect, rect), "pasted at {:?}, copied from {rect:?}", pasted[0].rect);
}

#[test]
fn a_smaller_page_moves_it_in_by_the_least_distance_and_says_so() {
    let mut app = ladder();
    go_to(&mut app, 1); // 250 wide: the wider of the two.
    let rect = Rect { left: 200.0, top: 50.0, right: 240.0, bottom: 90.0 };
    let index = place_picture(&mut app, 1, rect);
    copy_placed_picture(&mut app, 1, index);

    app.paste_in_place(0); // 200 wide: 40 points narrower.

    let pasted = pasted_marks(&app, 0);
    assert_eq!(pasted.len(), 1, "the picture did not land on the smaller page: {}", last_info(&app));
    assert!(close(pasted[0].rect.right, 200.0), "right edge at {}, page ends at 200", pasted[0].rect.right);
    assert!(close(pasted[0].rect.left, 160.0), "left edge at {}, wanted 160", pasted[0].rect.left);
    let said = last_info(&app);
    assert!(said.contains("moved in by"), "the info line does not say it moved: {said:?}");
    assert!(said.contains("40.0"), "the info line does not say how far: {said:?}");
}

#[test]
fn one_undo_takes_the_whole_paste_in_place_back() {
    let mut app = ladder();
    go_to(&mut app, 0);
    app.submit("l 40,60 140,160");
    app.submit("all");
    assert!(app.copy_object_selection());
    assert_eq!(marks(&app, 1), 0);

    app.paste_in_place(1);
    assert_eq!(marks(&app, 1), 1);

    go_to(&mut app, 1);
    app.submit("undo");
    assert_eq!(marks(&app, 1), 0, "one undo did not take the paste back");
}

// -- offered where the reader looks, and on the keyboard ----------------------

use egui_kittest::kittest::Queryable;
use egui_kittest::kittest::NodeT;

fn context_menu_has(label: &str) -> Option<bool> {
    let mut h = crate::ui_tests::harness("pages-ladder.pdf");
    let view = h.state().tab().view_state.last_view.expect("the page was drawn");
    let at = view.to_screen(AppPoint::new(60.0, 80.0));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
    }
    h.run_steps(2);
    let found = h
        .get_all_by_label(label)
        .next()
        .map(|node| !node.accesskit_node().is_disabled());
    found
}

/// **Paste on the page right-clicked, not the one showing.** The menu is built
/// for the page under the pointer; a copy pasted there must land there and must
/// not turn the view to it.
#[test]
fn the_right_click_paste_on_another_page_pastes_there_without_turning_the_page() {
    let mut app = ladder();
    go_to(&mut app, 0);
    app.submit("l 40,60 140,160");
    let source_marks = marks(&app, 0);
    assert_eq!(source_marks, 1, "setup: the source page should hold one shape");
    app.submit("all");
    assert!(app.copy_object_selection(), "the shape was not copied");
    app.tab_mut().view_state.zoom = ZoomMode::Factor(0.7);
    let mut h = crate::ui_tests::harness_from(app);

    // Both pages fit, page 1 (index 0) is current, and page 2 sits below it.
    let at = {
        let app = h.state();
        assert_eq!(app.tab().view_state.page, 0, "setup: the wrong page is showing");
        let view = app.tab().view_state.last_view.expect("the page was drawn");
        let doc = app.tab().doc.as_ref().expect("open");
        let (left0, top0) = (doc.strip.left_of(0).expect("page 1"), doc.strip.top_of(0).expect("page 1"));
        let (left1, top1) = (doc.strip.left_of(1).expect("page 2"), doc.strip.top_of(1).expect("page 2"));
        egui::pos2(
            view.origin.x + (left1 - left0 + 60.0) * view.scale,
            view.origin.y + (top1 - top0 + 80.0) * view.scale,
        )
    };
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
    }
    h.run_steps(2);
    h.get_by_label("Paste").click();
    h.run_steps(2);

    assert_eq!(marks(h.state(), 1), 1, "Paste did not land on the right-clicked page: {}", last_info(h.state()));
    assert_eq!(
        marks(h.state(), 0),
        source_marks,
        "Paste landed on the page that was showing as well as the one clicked"
    );
    assert_eq!(h.state().tab().view_state.page, 0, "Paste turned the view to the other page");
}

#[test]
fn the_right_click_menu_offers_paste_in_place_greyed_out_with_an_empty_clipboard() {
    assert_eq!(
        context_menu_has("Paste in place"),
        Some(false),
        "Paste in place is not in the right-click menu, or it is offered with nothing copied"
    );
}

#[test]
fn ctrl_shift_v_pastes_in_place_on_the_current_page_and_ctrl_v_still_pastes_a_step_away() {
    let mut app = ladder();
    go_to(&mut app, 0);
    app.submit("l 40,60 140,160");
    let source = shape_box(&app, 0, 0);
    app.submit("all");
    assert!(app.copy_object_selection());

    let mut h = crate::ui_tests::harness_from(app);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers { command: true, shift: true, ..Default::default() }));
    h.event(egui::Event::Paste(COPIED_IN_PAGIFY.into()));
    h.run_steps(2);
    // Pasted in place on page 1 (page 0 is showing).
    assert_eq!(marks(h.state(), 0), 2, "Ctrl+Shift+V did not paste in place: {}", last_info(h.state()));
    let pasted = shape_box(h.state(), 0, 1);
    assert!(rect_close(pasted, source), "Ctrl+Shift+V pasted at {pasted:?}, copied from {source:?}");

    // And ordinary Ctrl+V is still a step away.
    let app = h.into_state();
    let mut h = crate::ui_tests::harness_from(app);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers { command: true, ..Default::default() }));
    h.event(egui::Event::Paste(COPIED_IN_PAGIFY.into()));
    h.run_steps(2);
    let stepped = shape_box(h.state(), 0, 2);
    assert!(
        (stepped.left - source.left - paste_step()).abs() < 1.0,
        "Ctrl+V is no longer a step away: {stepped:?} from {source:?}"
    );
}

/// The step ordinary Paste uses — reached through the app's own constant.
fn paste_step() -> f32 {
    PagifyApp::PASTE_STEP as f32
}
