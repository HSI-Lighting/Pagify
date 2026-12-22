//! The Comment tab's tools, with a real mouse on a real page.

use super::ui_tests::{async_harness, click, fixture, harness, press_enter};
use super::*;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pdf_core::document::{Annotation, CommentKind};

fn on_screen(h: &Harness<'static, PagifyApp>, x: f64, y: f64) -> egui::Pos2 {
    h.state().tab().view_state.last_view.expect("the page was never drawn").to_screen(AppPoint { x, y })
}

fn click_page(h: &mut Harness<'static, PagifyApp>, x: f64, y: f64) {
    let at = on_screen(h, x, y);
    click(h, at);
    h.run_steps(2);
}

fn drag_page(h: &mut Harness<'static, PagifyApp>, along: &[(f64, f64)]) {
    let along: Vec<_> = along.iter().map(|&(x, y)| on_screen(h, x, y)).collect();
    h.hover_at(along[0]);
    h.run_steps(1);
    h.drag_at(along[0]);
    h.run_steps(1);
    for p in &along[1..] {
        h.hover_at(*p);
        h.run_steps(1);
    }
    h.drop_at(along[along.len() - 1]);
    h.run_steps(2);
}

fn arm(h: &mut Harness<'static, PagifyApp>, command: &str) {
    h.state_mut().submit(command);
    h.run_steps(2);
}

/// Type into the open window and press its button.
fn answer(h: &mut Harness<'static, PagifyApp>, words: &str, button: &str) {
    h.state_mut().tab_mut().panels.pending_comment.as_mut().expect("nothing asked for the words").words = words.into();
    h.run_steps(2);
    let at = h.get_by_label(button).rect().center();
    click(h, at);
    h.run_steps(2);
}

fn on_page(h: &Harness<'static, PagifyApp>) -> Vec<Annotation> {
    let session = &h.state().tab().doc.as_ref().unwrap().session;
    session.annotations(0).expect("read").into_iter().map(|m| m.annotation).collect()
}

fn said(h: &Harness<'static, PagifyApp>) -> String {
    h.state().cmd.history().iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n")
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 3.0
}

#[test]
fn a_note_goes_where_it_is_clicked_and_says_what_was_typed() {
    let mut h = harness("single-page.pdf");
    arm(&mut h, "note");
    click_page(&mut h, 60.0, 80.0);
    assert!(on_page(&h).is_empty(), "placed before it said anything");
    answer(&mut h, "Check this wall", "Add");
    let marks = on_page(&h);
    let [Annotation::Note { rect, contents, .. }] = marks.as_slice() else { panic!("{marks:?}\n{}", said(&h)) };
    assert_eq!(contents, "Check this wall");
    assert!(close(rect.left, 60.0) && close(rect.top, 80.0), "{rect:?}");
    assert!(h.state().tab().panels.pending_comment.is_none());

    let facts = h.state().tab().doc.as_ref().unwrap().session.annotations(0).unwrap();
    assert_eq!(commenting::says(&facts[0].annotation), Some("Check this wall"));

    // The Eraser leaves a note alone, and says what does take it off.
    let refused = h.state_mut().erase_mark_at(0, AppPoint { x: 68.0, y: 88.0 }).expect_err("erased");
    assert!(refused.contains("removemark 1"), "{refused}");
    h.state_mut().submit("removemark 1");
    assert!(on_page(&h).is_empty(), "{}", said(&h));
}

/// The same keys wherever a box takes several lines: Shift+Enter is a new line, Enter is done.
#[test]
fn enter_places_what_was_typed_and_shift_enter_is_a_new_line() {
    let mut h = harness("single-page.pdf");
    let type_two_lines = |h: &mut Harness<'static, PagifyApp>| {
        h.run_steps(2);
        h.input_mut().events.push(egui::Event::Text("one".into()));
        press_enter(h, egui::Modifiers::SHIFT);
        h.run_steps(1);
        h.input_mut().events.push(egui::Event::Text("two".into()));
        press_enter(h, egui::Modifiers::NONE);
        h.run_steps(2);
    };
    // A note, a callout, and text put on the page.
    arm(&mut h, "note");
    click_page(&mut h, 60.0, 80.0);
    type_two_lines(&mut h);
    let marks = on_page(&h);
    let [Annotation::Note { contents, .. }] = marks.as_slice() else { panic!("{marks:?}\n{}", said(&h)) };
    assert_eq!(contents, "one\ntwo");

    h.state_mut().place_comment(pagify_shell::verbs::CommentTool::Callout, 0, &[AppPoint { x: 20.0, y: 200.0 }, AppPoint { x: 40.0, y: 150.0 }]).unwrap();
    type_two_lines(&mut h);
    assert!(h.state().tab().edit.new_text_box.is_none(), "Enter did not place the callout: {}", said(&h));
    assert_eq!(commenting::says(&on_page(&h)[1]), Some("one\ntwo"));

    h.state_mut().begin_text_box(0, AppPoint { x: 50.0, y: 20.0 }, AppPoint { x: 150.0, y: 60.0 }).expect("box opened");
    type_two_lines(&mut h);
    assert!(h.state().tab().edit.new_text_box.is_none(), "Enter did not add the text: {}", said(&h));
    let app = h.state_mut();
    app.tab_mut().doc.as_mut().unwrap().caches.text = None;
    let page = app.characters(0).map(|c| c.text()).unwrap_or_default();
    assert!(page.contains("one") && page.contains("two"), "{page}");
}

/// What a comment says is shown while the pointer rests on it, and only then.
#[test]
fn pointing_at_a_comment_shows_what_it_says() {
    let mut h = async_harness(&fixture("single-page.pdf"));
    let caret = commenting::PendingComment {
        page: 0,
        ask: commenting::Ask::Insert(AppPoint { x: 60.0, y: 80.0 }),
        words: "one more door".into(),
        focused: false,
        edits: None,
    };
    h.state_mut().finish_comment(&caret).expect("placed");
    let shown = |h: &mut Harness<'static, PagifyApp>, x: f64, y: f64, wanted: bool| {
        let at = on_screen(h, x, y);
        // The page is read on another thread; give it a moment.
        for _ in 0..200 {
            h.hover_at(at);
            h.run_steps(1);
            if h.query_by_label("one more door").is_some() == wanted {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    };
    h.run_steps(5);
    assert!(shown(&mut h, 60.0, 83.0, true), "nothing was shown over the comment");
    assert!(shown(&mut h, 150.0, 150.0, false), "still shown away from it");
}

#[test]
fn an_area_is_highlighted_by_a_drag_or_by_two_clicks() {
    let mut h = harness("single-page.pdf");
    arm(&mut h, "areahighlight");
    drag_page(&mut h, &[(40.0, 40.0), (80.0, 60.0), (140.0, 90.0)]);
    click_page(&mut h, 40.0, 120.0);
    click_page(&mut h, 100.0, 150.0);
    let marks = on_page(&h);
    assert_eq!(marks.len(), 2, "{marks:?}\n{}", said(&h));
    for (mark, wanted) in marks.iter().zip([(40.0, 40.0, 140.0, 90.0), (40.0, 120.0, 100.0, 150.0)]) {
        let Annotation::Highlight { rects, .. } = mark else { panic!("{mark:?}") };
        let r = rects[0];
        // A drag is only known for one once the mouse has moved a little.
        assert!((r.left - wanted.0).abs() < 45.0 && close(r.right, wanted.2) && close(r.bottom, wanted.3), "{r:?}");
    }
}

#[test]
fn the_pencil_draws_where_the_mouse_went() {
    let mut h = harness("single-page.pdf");
    arm(&mut h, "pencil");
    drag_page(&mut h, &[(40.0, 40.0), (50.0, 48.0), (70.0, 44.0), (90.0, 60.0), (120.0, 58.0)]);
    let shapes = |h: &Harness<'static, PagifyApp>| h.state().tab().markup.existing(0).map_or(0, |l| l.len());
    assert_eq!(shapes(&h), 1, "{}", said(&h));
    drag_page(&mut h, &[(40.0, 90.0), (60.0, 95.0), (90.0, 92.0)]);
    assert_eq!(shapes(&h), 2, "the pencil let go after one line");
    h.state_mut().submit("undo");
    assert_eq!(shapes(&h), 1);
}

#[test]
fn a_text_box_and_a_callout_are_typed_on_the_page_and_kept_as_comments() {
    let mut h = harness("single-page.pdf");
    for (command, clicks, kind) in [
        ("textbox", [(30.0, 40.0), (180.0, 80.0)], CommentKind::Textbox),
        ("callout", [(30.0, 180.0), (45.0, 130.0)], CommentKind::Callout),
    ] {
        arm(&mut h, command);
        for (x, y) in clicks {
            click_page(&mut h, x, y);
        }
        let open = h.state_mut().tab_mut().edit.new_text_box.as_mut().expect("no box to type in");
        open.buffer = "سلام door".into();
        h.run_steps(2);
        let at = h.get_by_label("Add to Page").rect().center();
        click(&mut h, at);
        h.run_steps(2);
        let marks = on_page(&h);
        let Some(Annotation::Comment { what, rect, points, text, words, .. }) = marks.last() else {
            panic!("{marks:?}\n{}", said(&h))
        };
        assert_eq!((*what, text.as_str()), (kind, "سلام door"));
        assert!(words.iter().flat_map(|w| &w.glyphs).all(|g| g.id != 0 && g.y > rect.top && g.y < rect.bottom), "{words:?}");
        if kind == CommentKind::Callout {
            assert!(close(points[0].x, 30.0) && close(points[0].y, 180.0), "{points:?}");
            assert!(close(points[2].x, rect.left) && close(points[2].x, 45.0), "{points:?} {rect:?}");
        }
    }
    h.state_mut().submit("undo");
    assert_eq!(on_page(&h).len(), 1, "one undo is one comment");
}

#[test]
fn a_stamp_is_chosen_then_placed_round_the_click() {
    let mut h = harness("single-page.pdf");
    arm(&mut h, "stamp");
    let at = h.get_by_label("Approved").rect().center();
    click(&mut h, at);
    h.run_steps(2);
    click_page(&mut h, 100.0, 100.0);
    let marks = on_page(&h);
    let [Annotation::Comment { what: CommentKind::Stamp, rect, text, .. }] = marks.as_slice() else {
        panic!("{marks:?}\n{}", said(&h))
    };
    assert_eq!(text, "Approved");
    assert!(close((rect.left + rect.right) / 2.0, 100.0) && close((rect.top + rect.bottom) / 2.0, 100.0), "{rect:?}");
    assert!(rect.right - rect.left > 70.0 && rect.right - rect.left < 130.0, "{rect:?}");
}

/// The struck-out words and the caret are one comment: placed, undone and erased
/// together.
#[test]
fn replacing_and_inserting_words_mark_the_text_they_are_about() {
    let mut h = harness("two-column.pdf");
    arm(&mut h, "note"); // Any tool: Replace Text takes over from it.
    h.state_mut().tab_mut().selection.text_selection = Some(0..5);
    h.state_mut().tab_mut().organize.selection_page = 0;
    arm(&mut h, "replacetext");
    answer(&mut h, "better", "Add");
    let marks = on_page(&h);
    let [Annotation::StrikeOut { rects, .. }, Annotation::Comment { what: CommentKind::Replace, points, .. }] = marks.as_slice()
    else {
        panic!("{marks:?}\n{}", said(&h))
    };
    assert!(close(points[1].x, rects[0].right) && close(points[1].y, rects[0].bottom), "{points:?} {rects:?}");

    h.state_mut().submit("undo");
    assert!(on_page(&h).is_empty(), "undo left half of it");
    h.state_mut().submit("redo");
    assert_eq!(on_page(&h).len(), 2);
    let struck = rects[0];
    let middle = AppPoint { x: ((struck.left + struck.right) / 2.0) as f64, y: ((struck.top + struck.bottom) / 2.0) as f64 };
    h.state_mut().erase_mark_at(0, middle).expect("erased");
    assert!(on_page(&h).is_empty(), "the Eraser left half of it");

    h.state_mut().escape();
    arm(&mut h, "inserttext");
    h.state_mut().take_pick(AppPoint { x: struck.right as f64 + 1.0, y: struck.top as f64 + 2.0 });
    h.run_steps(2);
    answer(&mut h, "very", "Add");
    let marks = on_page(&h);
    let [Annotation::Comment { what: CommentKind::Insert, points, .. }] = marks.as_slice() else { panic!("{marks:?}") };
    assert!(close(points[1].y, struck.bottom), "the caret is not at the foot of the line: {points:?} {struck:?}");
}

/// Dragged with no tool in hand: the words go with the box, a callout keeps
/// pointing at the same place, one undo brings either back, Delete removes it.
#[test]
fn a_placed_comment_is_dragged_and_deleted() {
    use pagify_shell::verbs::CommentTool;
    let mut h = harness("single-page.pdf");
    h.state_mut().place_comment(CommentTool::Stamp(Some("Draft".into())), 0, &[AppPoint { x: 60.0, y: 60.0 }]).unwrap();
    h.state_mut().place_comment(CommentTool::Callout, 0, &[AppPoint { x: 20.0, y: 200.0 }, AppPoint { x: 40.0, y: 150.0 }]).unwrap();
    h.run_steps(2);
    h.state_mut().tab_mut().edit.new_text_box.as_mut().unwrap().buffer = "Move it".into();
    h.run_steps(2);
    let add = h.get_by_label("Add to Page").rect().center();
    click(&mut h, add);
    h.run_steps(3);
    let shape = |m: &Annotation| match m {
        Annotation::Comment { rect, points, words, .. } => (*rect, points.clone(), words[0].glyphs[0].x - rect.left),
        other => panic!("{other:?}"),
    };
    let before = on_page(&h);
    let (stamp, _, gap) = shape(&before[0]);

    drag_page(&mut h, &[(60.0, 60.0), (70.0, 75.0), (90.0, 100.0)]);
    let after = on_page(&h);
    let (moved, _, gap_now) = shape(&after[0]);
    assert!(close(moved.left - stamp.left, 30.0) && close(moved.top - stamp.top, 40.0), "{stamp:?} {moved:?}\n{}", said(&h));
    assert!((gap - gap_now).abs() < 0.1, "the words were left behind");
    h.state_mut().submit("undo");
    h.run_steps(1);
    assert!(close(shape(&on_page(&h)[0]).0.left, stamp.left), "undo did not bring it back");

    // The box of the callout, then what it points at.
    let (box_, line, _) = shape(&before[1]);
    let middle = (((box_.left + box_.right) / 2.0) as f64, ((box_.top + box_.bottom) / 2.0) as f64);
    drag_page(&mut h, &[middle, (middle.0, middle.1 + 10.0), (middle.0, middle.1 + 60.0)]);
    let (box_now, line_now, _) = shape(&on_page(&h)[1]);
    assert!(close(box_now.top - box_.top, 60.0), "{box_:?} {box_now:?}");
    assert!(close(line_now[0].x, line[0].x) && close(line_now[0].y, line[0].y), "it points somewhere else: {line_now:?}");
    drag_page(&mut h, &[(20.0, 200.0), (24.0, 210.0), (20.0, 270.0)]);
    let (box_then, line_then, _) = shape(&on_page(&h)[1]);
    assert_eq!(box_then, box_now, "the box moved with what it points at");
    assert!(close(line_then[0].y, 270.0), "{line_then:?}");

    // Never off the page, whatever the drag.
    drag_page(&mut h, &[(60.0, 60.0), (40.0, 40.0), (2.0, 2.0)]);
    let r = shape(&on_page(&h)[0]).0;
    assert!(r.left >= -0.1 && r.top >= -0.1, "{r:?}");

    let count = on_page(&h).len();
    h.state_mut().delete_selection();
    assert_eq!(on_page(&h).len(), count - 1, "{}", said(&h));
    h.state_mut().submit("undo");
    assert_eq!(on_page(&h).len(), count);
}

/// A measurement is picked up by its line and moved without a new figure; a click
/// inside a measured room is not for the room. With the page's facts read ahead,
/// as in the app, and with a real Delete key.
#[test]
fn a_measurement_is_picked_moved_and_deleted() {
    use pdf_core::document::{Color, MeasureKind, Point};
    let mut h = async_harness(&fixture("single-page.pdf"));
    let measure = |what, points: &[(f32, f32)], label: &str| Annotation::Measure {
        what,
        points: points.iter().map(|&(x, y)| Point { x, y }).collect(),
        label: label.into(),
        color: Color { r: 220, g: 30, b: 30, a: 255 },
        width: 1.0,
        units_per_point: 0.05,
        unit: "m".into(),
        turns: 0,
    };
    let session = h.state().tab().doc.as_ref().unwrap().session.clone();
    for annotation in [
        measure(MeasureKind::Distance, &[(30.0, 30.0), (130.0, 30.0)], "5 m"),
        measure(MeasureKind::Area, &[(30.0, 100.0), (150.0, 100.0), (150.0, 200.0), (30.0, 200.0)], "30 sq m"),
    ] {
        session.execute(pdf_core::command::Command::AddAnnotation { page_index: 0, annotation }).unwrap();
    }
    let settle = |h: &mut Harness<'static, PagifyApp>| {
        for _ in 0..200 {
            h.step();
            let ctx = h.ctx.clone();
            if h.state_mut().page_facts(&ctx, 0).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the page was never read");
    };
    settle(&mut h);
    drag_page(&mut h, &[(40.0, 30.0), (45.0, 38.0), (50.0, 50.0)]);
    let lengths = |h: &Harness<'static, PagifyApp>| {
        on_page(h).into_iter().filter_map(|m| match m {
            Annotation::Measure { what: MeasureKind::Distance, points, label, .. } => Some((points, label)),
            _ => None,
        }).collect::<Vec<_>>()
    };
    let now = lengths(&h);
    assert_eq!(now.len(), 1);
    let (points, label) = &now[0];
    assert!(close(points[0].x, 40.0) && close(points[0].y, 50.0) && close(points[1].x, 140.0), "{points:?} {}", said(&h));
    assert_eq!(label, "5 m");

    settle(&mut h);
    click_page(&mut h, 40.0, 180.0);
    assert!(h.state().tab().selection.comment_selected.is_none(), "the inside of a room was taken");
    click_page(&mut h, 60.0, 50.0);
    assert!(h.state().tab().selection.comment_selected.is_some(), "{}", said(&h));
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert!(lengths(&h).is_empty(), "Delete left it: {}", said(&h));
    assert_eq!(on_page(&h).len(), 1);
    h.state_mut().submit("undo");
    assert_eq!(lengths(&h).len(), 1);
}

/// Double-clicked, a comment opens with its words in it, keeps its place and its
/// look, and one undo says the old words again.
#[test]
fn a_double_click_changes_what_a_comment_says() {
    use pagify_shell::rich_text::CharChange;
    use pagify_shell::verbs::CommentTool;
    let mut h = super::ui_tests::harness_60fps(&fixture("single-page.pdf"), false);
    let twice = |h: &mut Harness<'static, PagifyApp>, x: f64, y: f64| {
        let at = on_screen(h, x, y);
        super::object_hover_tests::double_click(h, at);
    };
    let texts = |h: &Harness<'static, PagifyApp>| {
        on_page(h).iter().map(|m| commenting::says(m).unwrap_or_default().to_owned()).collect::<Vec<_>>()
    };
    let rect = pdf_core::document::Rect { left: 20.0, top: 20.0, right: 40.0, bottom: 40.0 };
    let note = Annotation::Note { rect, contents: "a tpyo".into(), color: crate::MARKUP_INK };
    let session = h.state().tab().doc.as_ref().unwrap().session.clone();
    session.execute(pdf_core::command::Command::AddAnnotation { page_index: 0, annotation: note }).unwrap();
    h.state_mut().place_comment(CommentTool::Stamp(Some("Draft".into())), 0, &[AppPoint { x: 120.0, y: 60.0 }]).unwrap();
    h.state_mut().place_comment(CommentTool::Callout, 0, &[AppPoint { x: 20.0, y: 200.0 }, AppPoint { x: 40.0, y: 150.0 }]).unwrap();
    h.run_steps(2);
    {
        let open = h.state_mut().tab_mut().edit.new_text_box.as_mut().unwrap();
        open.buffer = "Mvoe it".into();
        open.rich.edit("Mvoe it");
        open.rich.set_char(5..7, &CharChange { underline: Some(true), ..Default::default() });
        open.align = TextAlign::Center;
    }
    let add = |h: &mut Harness<'static, PagifyApp>| {
        h.run_steps(2);
        let at = h.get_by_label("Add to Page").rect().center();
        click(h, at);
        h.run_steps(3);
    };
    add(&mut h);
    assert_eq!(texts(&h), ["a tpyo", "Draft", "Mvoe it"]);

    twice(&mut h, 30.0, 30.0);
    let pending = h.state_mut().tab_mut().panels.pending_comment.as_mut().expect("the note did not open");
    assert_eq!(pending.words, "a tpyo");
    pending.words = "a typo".into();
    h.run_steps(1);
    h.get_by_label("Change").click();
    h.run_steps(2);
    assert_eq!(texts(&h), ["a typo", "Draft", "Mvoe it"], "{}", said(&h));

    let old = on_page(&h)[2].clone();
    let Annotation::Comment { rect: was, points: line, .. } = &old else { panic!("{old:?}") };
    twice(&mut h, ((was.left + was.right) / 2.0) as f64, ((was.top + was.bottom) / 2.0) as f64);
    let open = h.state_mut().tab_mut().edit.new_text_box.as_mut().expect("the callout did not open");
    assert_eq!((open.buffer.as_str(), open.align), ("Mvoe it", TextAlign::Center));
    assert!(open.rich.look_at(6).underline && !open.rich.look_at(1).underline, "its look was lost");
    open.buffer = "Move it".into();
    add(&mut h);
    assert_eq!(texts(&h), ["a typo", "Draft", "Move it"], "{}", said(&h));
    let Annotation::Comment { rect, points, rules, .. } = &on_page(&h)[2] else { panic!() };
    assert_eq!((rect, points), (was, line), "it moved");
    assert!(!rules.is_empty(), "the underline was not drawn");
    h.state_mut().submit("undo");
    assert_eq!(texts(&h)[2], "Mvoe it");

    twice(&mut h, 120.0, 60.0);
    h.state_mut().tab_mut().panels.pending_comment.as_mut().expect("the stamp did not open").words = "Final".into();
    h.run_steps(1);
    h.get_by_label("Change").click();
    h.run_steps(2);
    let now = texts(&h);
    assert!(now.contains(&"Final".to_owned()) && !now.contains(&"Draft".to_owned()), "{now:?}");
}

/// Kept for a look, and only when asked: every comment, on one page, as saved.
#[test]
#[ignore = "writes a sample file"]
fn write_a_sample() {
    let mut h = harness("single-page.pdf");
    let app = h.state_mut();
    app.tab_mut().panels.pending_comment = None;
    use pagify_shell::verbs::CommentTool;
    let p = |x: f64, y: f64| AppPoint { x, y };
    app.place_comment(CommentTool::AreaHighlight, 0, &[p(10.0, 10.0), p(90.0, 30.0)]).unwrap();
    app.place_comment(CommentTool::Stamp(Some("Not Approved".into())), 0, &[p(100.0, 60.0)]).unwrap();
    app.place_comment(CommentTool::Stamp(Some("تأیید شد".into())), 0, &[p(100.0, 100.0)]).unwrap();
    app.place_comment(CommentTool::Note, 0, &[p(150.0, 10.0)]).unwrap();
    let mut note = app.tab_mut().panels.pending_comment.take().unwrap();
    note.words = "A note".into();
    app.finish_comment(&note).unwrap();
    h.state_mut().place_comment(CommentTool::Callout, 0, &[p(20.0, 200.0), p(40.0, 150.0)]).unwrap();
    h.run_steps(2);
    h.state_mut().tab_mut().edit.new_text_box.as_mut().unwrap().buffer = "Move this سلام دنیا, it is too close to the edge of the page".into();
    h.run_steps(2);
    let at = h.get_by_label("Add to Page").rect().center();
    click(&mut h, at);
    h.run_steps(2);
    let to = std::env::var("PAGIFY_SAMPLE").expect("where to");
    h.state_mut().submit(&format!("saveas {to}"));
    let shown = h.state().tab().doc.as_ref().unwrap().session.render_page(0, 2.0).expect("render");
    image::RgbaImage::from_raw(shown.width as u32, shown.height as u32, shown.pixels.to_vec())
        .expect("whole picture")
        .save(format!("{to}.pagify.png"))
        .expect("kept");
    println!("{}", said(&h));
}

/// Two corners, a title, and the next box: with the pointer, as it is used.
#[test]
fn an_article_box_drawn_on_the_page_asks_for_its_title_and_is_added() {
    use egui_kittest::kittest::Queryable as _;
    let mut h = crate::ui_tests::harness("text-lines.pdf");
    let boxes = |h: &egui_kittest::Harness<'_, PagifyApp>| {
        let marks = h.state().tab().doc.as_ref().unwrap().session.annotations(0).unwrap();
        marks.iter().filter(|m| matches!(m.annotation, Annotation::Comment { what: CommentKind::Article, .. })).count()
    };
    h.state_mut().submit("articlebox");
    for done in 1..=2 {
        let window = h.state().tab().view_state.viewport_rect.expect("drawn");
        for corner in [window.center() - egui::vec2(60.0, 40.0), window.center() + egui::vec2(60.0, 40.0)] {
            h.event(egui::Event::PointerMoved(corner));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: corner, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
                h.run_steps(2);
            }
        }
        h.run_steps(3);
        assert!(h.state().tab().panels.pending_comment.is_some(), "box {done}: the title was not asked for");
        h.get_by_label("Add").click();
        h.run_steps(4);
        assert_eq!(boxes(&h), done);
        assert!(matches!(h.state().tab().tool.as_ref().map(|t| &t.kind), Some(Tool::ArticleBox)), "not ready for the next box");
    }
}
