//! The Review tab, Drawing and File, with a real mouse on a real page.

use super::ui_tests::{click, harness, press_enter};
use super::*;
use crate::comments_panel::Sort;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pagify_shell::verbs::{CommentTool, Shape};
use pdf_core::document::{Annotation, CommentKind, Point};
use pdf_core::pdf::review::{Comment, Status};

type H = Harness<'static, PagifyApp>;

fn on_screen(h: &H, x: f64, y: f64) -> egui::Pos2 {
    h.state().tab().view_state.last_view.expect("the page was never drawn").to_screen(AppPoint { x, y })
}

fn click_page(h: &mut H, x: f64, y: f64) {
    let at = on_screen(h, x, y);
    click(h, at);
    h.run_steps(2);
}

fn drag_page(h: &mut H, from: (f64, f64), to: (f64, f64)) {
    let (from, to) = (on_screen(h, from.0, from.1), on_screen(h, to.0, to.1));
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    for t in [0.3, 0.7, 1.0] {
        h.hover_at(from + (to - from) * t);
        h.run_steps(1);
    }
    h.drop_at(to);
    h.run_steps(2);
}

fn run(h: &mut H, command: &str) {
    h.state_mut().submit(command);
    h.run_steps(3);
}

fn press(h: &mut H, button: &str) {
    let at = h.get_by_label(button).rect().center();
    click(h, at);
    h.run_steps(4);
}

fn marks(h: &H) -> Vec<Annotation> {
    let session = &h.state().tab().doc.as_ref().unwrap().session;
    session.annotations(0).expect("read").into_iter().map(|m| m.annotation).collect()
}

fn said(h: &H) -> String {
    h.state().cmd.history().iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n")
}

fn list(h: &H) -> Vec<Comment> {
    h.state().tab().panels.comments.as_ref().expect("the list is not open").list.clone()
}

fn shape_in(h: &H) -> (CommentKind, pdf_core::document::Rect, Vec<Point>) {
    let all = marks(h);
    let Some(Annotation::Comment { what, rect, points, .. }) = all.last() else { panic!("{all:?}\n{}", said(h)) };
    (*what, *rect, points.clone())
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 3.0
}

#[test]
fn every_shape_is_drawn_with_the_mouse() {
    let mut h = harness("single-page.pdf");
    // Shut, so that it covers nothing: the button and the word do the same.
    run(&mut h, "drawing");
    assert!(h.state().ui_state.shapes, "its window did not open");
    press(&mut h, "Oval");
    assert!(matches!(h.state().tab().tool.as_ref().map(|t| &t.kind), Some(Tool::Comment(CommentTool::Shape(Some(Shape::Oval))))));
    run(&mut h, "drawing");
    for (name, what) in [("rectangle", CommentKind::Rectangle), ("oval", CommentKind::Oval), ("arrow", CommentKind::Arrow), ("line", CommentKind::Line)] {
        let before = marks(&h).len();
        run(&mut h, &format!("drawing {name}"));
        drag_page(&mut h, (40.0, 60.0), (120.0, 110.0));
        assert_eq!(marks(&h).len(), before + 1, "{name} by dragging: {}", said(&h));
        let (is, rect, _) = shape_in(&h);
        assert_eq!(is, what);
        assert!(rect.left < 40.0 && rect.left > 25.0 && rect.bottom > 110.0 && rect.bottom < 125.0, "{name}: {rect:?}");
        // Still in hand, and two clicks do as well as a drag.
        click_page(&mut h, 30.0, 150.0);
        click_page(&mut h, 90.0, 190.0);
        assert_eq!(marks(&h).len(), before + 2, "{name} by clicks: {}", said(&h));
        run(&mut h, "undo");
        run(&mut h, "undo");
        assert_eq!(marks(&h).len(), before);
    }
    for (name, what) in [("polygon", CommentKind::Polygon), ("cloud", CommentKind::Cloud), ("polyline", CommentKind::PolyLine)] {
        for by_enter in [false, true] {
            let before = marks(&h).len();
            run(&mut h, &format!("drawing {name}"));
            for (x, y) in [(40.0, 60.0), (120.0, 60.0), (120.0, 140.0)] {
                click_page(&mut h, x, y);
            }
            if by_enter {
                press_enter(&mut h, egui::Modifiers::NONE);
                h.run_steps(2);
            } else {
                click_page(&mut h, 120.0, 140.0);
            }
            assert_eq!(marks(&h).len(), before + 1, "{name}, by Enter {by_enter}: {}", said(&h));
            let (is, _, points) = shape_in(&h);
            assert_eq!((is, points.len()), (what, 3));
            run(&mut h, "undo");
        }
    }
}

#[test]
fn shift_keeps_a_shape_even() {
    let from = AppPoint::new(10.0, 10.0);
    let at = |shape, x, y| {
        let p = drawing::held(shape, from, AppPoint::new(x, y));
        (p.x.round() as i32, p.y.round() as i32)
    };
    assert_eq!(at(Shape::Rectangle, 50.0, 30.0), (50, 50));
    assert_eq!(at(Shape::Oval, 0.0, 40.0), (-20, 40));
    assert_eq!(at(Shape::Arrow, 60.0, 14.0), (60, 10));
    assert_eq!(at(Shape::Line, 50.0, 46.0), (48, 48));
}

/// Its line is what is picked, so words inside it can still be clicked.
#[test]
fn a_shape_is_picked_by_its_line_moved_and_deleted() {
    let mut h = harness("single-page.pdf");
    run(&mut h, "drawing rectangle");
    drag_page(&mut h, (40.0, 150.0), (120.0, 190.0));
    run(&mut h, "select");
    h.state_mut().escape();
    h.run_steps(2);
    click_page(&mut h, 80.0, 170.0);
    assert!(h.state().tab().selection.comment_selected.is_none(), "picked from inside");
    let (_, before, _) = shape_in(&h);
    drag_page(&mut h, (40.0, 170.0), (60.0, 170.0));
    let (_, after, _) = shape_in(&h);
    assert!(near(after.left - before.left, 20.0) && near(after.top, before.top), "{before:?} {after:?}\n{}", said(&h));
    assert!(h.state().tab().selection.comment_selected.is_some(), "let go of when moved");
    h.state_mut().delete_selection();
    assert!(marks(&h).is_empty(), "{}", said(&h));
    run(&mut h, "undo");
    assert_eq!(marks(&h).len(), 1);
}

fn two_notes(h: &mut H) {
    for (n, says) in ["Check this wall", "Lamp is missing"].into_iter().enumerate() {
        run(h, "note");
        click_page(h, 40.0 + 60.0 * n as f64, 60.0);
        h.state_mut().tab_mut().panels.pending_comment.as_mut().expect("asked").words = says.into();
        h.run_steps(2);
        press(h, "Add");
    }
}

#[test]
fn comments_are_answered_checked_and_deleted_from_the_list() {
    let mut h = harness("single-page.pdf");
    two_notes(&mut h);
    run(&mut h, "managecomments");
    assert_eq!(list(&h).len(), 2, "{}", said(&h));

    // A click on its row picks it, there and on the page.
    press(&mut h, "Lamp is missing");
    let picked = h.state().tab().panels.comments.as_ref().unwrap().picked;
    assert_eq!(picked, Some((0, list(&h)[1].index)), "{}", said(&h));
    let held = h.state().tab().selection.comment_selected.as_ref().map(|c| c.mark.clone());
    assert_eq!(held.as_ref().and_then(commenting::says), Some("Lamp is missing"));

    press(&mut h, "Reply");
    h.input_mut().events.push(egui::Event::Text("Ordered".into()));
    press_enter(&mut h, egui::Modifiers::NONE);
    h.run_steps(4);
    let one = &list(&h)[1];
    assert_eq!(one.replies.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["Ordered"], "{}", said(&h));

    let at = h.get_by_value("Status: None").rect().center();
    click(&mut h, at);
    h.run_steps(4);
    press(&mut h, "Completed");
    assert_eq!(list(&h)[1].status(), Status::Completed, "{}", said(&h));

    // The ribbon's own: on, and off again.
    press(&mut h, "Accept");
    assert_eq!(list(&h)[1].status(), Status::Accepted, "{}", said(&h));
    press(&mut h, "Accept");
    assert_eq!(list(&h)[1].status(), Status::None, "{}", said(&h));
    press(&mut h, "Complete");
    press(&mut h, "Check Mark");
    assert_eq!((list(&h)[1].status(), list(&h)[1].checked), (Status::Completed, true), "{}", said(&h));
    press(&mut h, "Previous");
    assert_eq!(h.state().tab().panels.comments.as_ref().unwrap().picked, Some((0, list(&h)[0].index)));
    press(&mut h, "Next");

    press(&mut h, "Edit Words");
    h.state_mut().tab_mut().panels.comments.as_mut().unwrap().typing.as_mut().expect("nothing to type in").words = "Lamp L3 is missing".into();
    h.run_steps(1);
    press(&mut h, "Change");
    assert_eq!(list(&h)[1].text, "Lamp L3 is missing", "{}", said(&h));

    press(&mut h, "Delete reply");
    assert!(list(&h)[1].replies.is_empty(), "{}", said(&h));
    run(&mut h, "undo");
    assert_eq!(list(&h)[1].replies.len(), 1);

    // With all that was said to it, and all of it back.
    press(&mut h, "Delete");
    assert_eq!(list(&h).len(), 1, "{}", said(&h));
    run(&mut h, "undo");
    let one = &list(&h)[1];
    assert_eq!((one.replies.len(), one.status()), (1, Status::Completed), "{}", said(&h));
}

/// The list is the Review tab's: up with it, away with it, and as it was on coming back.
#[test]
fn the_list_is_beside_the_page_on_the_review_tab_only() {
    let mut h = harness("single-page.pdf");
    two_notes(&mut h);
    assert_eq!(h.query_all_by_label("Lamp is missing").count(), 0);
    h.state_mut().tab_mut().ribbon = crate::Tab::Review;
    h.run_steps(4);
    press(&mut h, "Reply");
    assert!(said(&h).contains("pick a comment first"), "{}", said(&h));
    press(&mut h, "Lamp is missing");
    press(&mut h, "Reply");
    h.state_mut().tab_mut().ribbon = crate::Tab::View;
    h.run_steps(4);
    assert_eq!(h.query_all_by_label("Add reply").count(), 0, "the list stayed on another tab");
    h.state_mut().tab_mut().ribbon = crate::Tab::Review;
    h.run_steps(4);
    assert_eq!(h.query_all_by_label("Add reply").count(), 1, "what was being typed is gone");
}

#[test]
fn the_list_is_searched_filtered_and_sorted() {
    let mut h = harness("single-page.pdf");
    two_notes(&mut h);
    run(&mut h, "drawing arrow");
    drag_page(&mut h, (30.0, 20.0), (90.0, 30.0));
    run(&mut h, "managecomments");
    let shown = |h: &mut H, set: fn(&mut comments_panel::CommentsPanel)| -> Vec<String> {
        let panel = h.state_mut().tab_mut().panels.comments.as_mut().expect("open");
        (panel.search, panel.kind, panel.status, panel.checked, panel.sort) = Default::default();
        set(panel);
        panel.shown().into_iter().map(|n| format!("{}{}", panel.list[n].kind, panel.list[n].text)).collect()
    };
    let (wall, lamp, arrow) = ("NoteCheck this wall".to_owned(), "NoteLamp is missing".to_owned(), "Arrow".to_owned());
    // Down the page, not in the order they were made.
    assert_eq!(shown(&mut h, |_| {}), [arrow.clone(), wall.clone(), lamp.clone()]);
    assert_eq!(shown(&mut h, |p| p.search = "LAMP".into()), [lamp.clone()]);
    assert_eq!(shown(&mut h, |p| p.kind = Some("Note".into())), [wall.clone(), lamp.clone()]);
    assert_eq!(shown(&mut h, |p| p.checked = Some(true)), [""; 0]);
    assert_eq!(shown(&mut h, |p| p.status = Some(Status::None)).len(), 3);
    assert_eq!(shown(&mut h, |p| p.sort = Sort::Kind), [arrow, wall, lamp]);
}

#[test]
fn a_file_is_attached_and_comes_back_out() {
    // At this pace two clicks are a double-click.
    let mut h = super::ui_tests::harness_60fps(&super::ui_tests::fixture("single-page.pdf"), false);
    let dir = std::env::temp_dir().join(format!("pagify-attach-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let from = dir.join("Lamp list.csv");
    std::fs::write(&from, "L1,4\nL2,9\n").unwrap();
    h.state_mut().attach_path(0, AppPoint::new(60.0, 80.0), &from).expect("attach");
    h.run_steps(2);

    // Double-clicked, it asks before anything is opened.
    let at = on_screen(&h, 67.0, 92.0);
    super::object_hover_tests::double_click(&mut h, at);
    h.run_steps(2);
    let ask = h.state().tab().panels.attached.clone().unwrap_or_else(|| panic!("nothing was asked: {}", said(&h)));
    assert_eq!(ask.name, "Lamp list.csv");
    assert_eq!(h.query_all_by_label("Lamp list.csv").count(), 1, "its window is not up");
    let to = h.state().write_attached(&ask, Some(dir.join("out.csv"))).expect("save");
    assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(&from).unwrap());
    #[cfg(windows)]
    assert!(std::fs::read_to_string(format!("{}:Zone.Identifier", to.display())).unwrap().contains("ZoneId=3"));
    press(&mut h, "Cancel");
    assert!(h.state().tab().panels.attached.is_none());

    click_page(&mut h, 67.0, 92.0);
    h.state_mut().delete_selection();
    assert!(marks(&h).is_empty(), "{}", said(&h));
    run(&mut h, "undo");
    assert_eq!(marks(&h).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_is_never_opened_and_a_name_never_leads_elsewhere() {
    for name in ["a.exe", "a.EXE", "report.pdf.js", "a.lnk", "a.iso", "a.ps1", "a.bat", "a.msi", "noending"] {
        assert!(attached::is_program(name), "{name}");
    }
    for name in ["a.pdf", "a.dwg", "a.xlsx", "a.png", "نقشه.docx"] {
        assert!(!attached::is_program(name), "{name}");
    }
    assert_eq!(attached::plain_name("..\\..\\Startup\\a.pdf"), "a.pdf");
    assert_eq!(attached::plain_name("C:/x/a.pdf"), "a.pdf");
    assert_eq!(attached::plain_name("a.pdf:evil.exe"), "a.pdf_evil.exe");
    assert_eq!(attached::plain_name("run.exe. . "), "run.exe");
    assert_eq!(attached::plain_name(".."), "attachment");
}

/// On a page shown turned, each lands where the mouse was.
#[test]
fn shapes_and_files_land_where_they_are_put_on_a_turned_page() {
    let mut h = harness("single-page.pdf");
    run(&mut h, "rotate 90");
    h.run_steps(3);
    run(&mut h, "drawing rectangle");
    drag_page(&mut h, (40.0, 60.0), (120.0, 100.0));
    let (_, rect, _) = shape_in(&h);
    assert!(rect.left < 40.0 && rect.left > 33.0 && rect.bottom > 100.0 && rect.bottom < 107.0, "{rect:?} {}", said(&h));
    run(&mut h, "managecomments");
    let listed = list(&h)[0].rect;
    assert!((listed[0] - 40.0).abs() < 8.0 && (listed[3] - 100.0).abs() < 8.0, "{listed:?}");
}

/// From the page itself, from another tab of the ribbon, with the list not read yet.
#[test]
fn a_comment_is_answered_from_its_right_click_menu() {
    let mut h = harness("single-page.pdf");
    two_notes(&mut h);
    let Some(Annotation::Note { rect, .. }) = marks(&h).into_iter().find(|m| crate::commenting::says(m) == Some("Lamp is missing")) else {
        panic!("{}", said(&h));
    };
    let mut right_click = |h: &mut H, x: f64, y: f64| {
        let pos = on_screen(h, x, y);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        }
        h.run_steps(3);
    };
    right_click(&mut h, (rect.left + rect.right) as f64 / 2.0, (rect.top + rect.bottom) as f64 / 2.0);
    press(&mut h, "Reply");
    assert!(h.state().tab().ribbon == crate::Tab::Review);
    h.input_mut().events.push(egui::Event::Text("Ordered".into()));
    press_enter(&mut h, egui::Modifiers::NONE);
    h.run_steps(4);
    let answered = list(&h).into_iter().find(|c| c.text == "Lamp is missing").unwrap();
    assert_eq!(answered.replies.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["Ordered"], "{}", said(&h));

    // Nothing to answer on bare paper.
    h.state_mut().tab_mut().ribbon = crate::Tab::Home;
    h.run_steps(3);
    right_click(&mut h, 5.0, 5.0);
    assert!(h.query_by_label("Reply").is_none());
}
