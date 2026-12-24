//! Edit Text on words that are not level: on a page that was turned, on their side,
//! upside down, at an angle.

use super::ui_tests::{click, harness_from};
use super::wrap_hyphen_tests::open_page;
use super::*;
use egui_kittest::Harness;
use pdf_core::command::Command;
use pdf_core::document::TextRun;

const LINES: [(f32, f32, &str); 3] =
    [(100.0, 700.0, "alpha beta gam"), (100.0, 688.0, "ma delta epsi"), (100.0, 676.0, "lon zeta eta")];

fn runs(app: &PagifyApp) -> Vec<TextRun> {
    app.tab().doc.as_ref().expect("open").session.text_runs(0).expect("runs")
}

fn run_saying(app: &PagifyApp, words: &str) -> TextRun {
    runs(app).into_iter().find(|r| r.text.contains(words)).unwrap_or_else(|| panic!("no {words:?} in {:?}", runs(app)))
}

fn middle(r: &TextRun) -> AppPoint {
    AppPoint { x: ((r.rect.left + r.rect.right) / 2.0) as f64, y: ((r.rect.top + r.rect.bottom) / 2.0) as f64 }
}

fn turn(app: &mut PagifyApp, quarters: i32) {
    let doc = app.tab_mut().doc.as_mut().expect("open");
    doc.session.execute(Command::TurnPages { pages: vec![0], quarters }).expect("turned");
    app.after_page_change("turned".into());
}

fn pick(app: &mut PagifyApp, words: &str) -> EditingRun {
    let at = middle(&run_saying(app, words));
    app.submit("edittext");
    app.pick_text_run(0, at).expect("picked");
    app.tab().edit.editing_run.clone().expect("an editor opened")
}

#[track_caller]
fn retype(app: &mut PagifyApp, from: &str, to: &str) {
    let edit = app.tab_mut().edit.editing_run.as_mut().expect("open");
    edit.buffer = edit.buffer.replace(from, to);
    edit.rich.edit(&edit.buffer);
    assert!(!app.apply_editing_page(), "refused: {:?}", app.cmd.history().last().map(|said| said.text.clone()));
}

/// One line drawn at an angle, in degrees counter-clockwise, as a drawing has its labels.
fn label(degrees: f32) -> String {
    let (s, c) = degrees.to_radians().sin_cos();
    format!("BT /F1 12 Tf {c} {s} {} {c} 300 400 Tm (Hello there) Tj ET", -s)
}

fn same_place(before: &TextRun, after: &TextRun, what: &str) {
    let gap = (before.origin.x - after.origin.x).hypot(before.origin.y - after.origin.y);
    assert!(gap < 0.6, "{what}: moved {gap} pt, {before:?} {after:?}");
    assert!((before.axis.0 - after.axis.0).hypot(before.axis.1 - after.axis.1) < 0.01, "{what}: {before:?} {after:?}");
    assert!((before.height - after.height).abs() < 0.1, "{what}: {before:?} {after:?}");
}

/// The report: a paragraph on a page turned either way opens whole, is written back
/// where it was, and one undo puts it back.
#[test]
fn a_paragraph_on_a_turned_page_is_edited_as_on_a_level_one() {
    for quarters in 1..=3 {
        let mut app = open_page(&format!("turned-{quarters}"), &LINES, "");
        if quarters == 1 {
            let mut plain = open_page("not-turned", &LINES, "");
            pick(&mut plain, "ma delta");
            retype(&mut plain, "delta", "DELTAS");
        }
        let level = pick(&mut app, "ma delta");
        app.tab_mut().edit.editing_run = None;
        turn(&mut app, quarters);
        let before = [run_saying(&app, "alpha"), run_saying(&app, "ma delta"), run_saying(&app, "zeta")];
        let edit = pick(&mut app, "ma delta");
        assert_eq!((edit.buffer.as_str(), edit.lines.len()), (level.buffer.as_str(), 3), "{quarters}");
        assert!((edit.rect.left - level.rect.left).abs() < 0.5 && (edit.rect.top - level.rect.top).abs() < 0.5, "{quarters}: {:?} {:?}", edit.rect, level.rect);
        assert_eq!(edit.style.size.map(f32::round), level.style.size.map(f32::round));
        retype(&mut app, "delta", "DELTAS");
        same_place(&before[0], &run_saying(&app, "alpha"), "first line");
        same_place(&before[1], &run_saying(&app, "ma DELTAS"), "the edited line");
        same_place(&before[2], &run_saying(&app, "zeta"), "last line");
        app.tab_mut().doc.as_ref().unwrap().session.undo().expect("undone");
        same_place(&before[1], &run_saying(&app, "ma delta"), "undone");
    }
}

#[test]
fn a_label_at_any_angle_is_edited_where_it_is() {
    for degrees in [90.0f32, 180.0, 270.0, 30.0, 200.0, 3.0] {
        let mut app = open_page(&format!("label-{degrees}"), &[], &label(degrees));
        let before = run_saying(&app, "Hello");
        let edit = pick(&mut app, "Hello");
        assert_eq!(edit.buffer, "Hello there", "{degrees}");
        assert!(edit.axis.is_some(), "{degrees}");
        let (w, h) = ((edit.rect.right - edit.rect.left).abs(), (edit.rect.bottom - edit.rect.top).abs());
        assert!((50.0..70.0).contains(&w) && h < 18.0, "{degrees}: its own box, {w} by {h}");
        retype(&mut app, "there", "where now");
        same_place(&before, &run_saying(&app, "Hello where now"), &format!("{degrees}"));
    }
}

/// A line added below goes below the way the words read.
#[test]
fn a_line_added_to_a_sideways_label_goes_beside_it() {
    let mut app = open_page("label-two", &[], &label(90.0));
    let before = run_saying(&app, "Hello");
    pick(&mut app, "Hello");
    retype(&mut app, "there", "there\nsecond");
    same_place(&before, &run_saying(&app, "Hello there"), "the first line");
    // Written letter by letter, as a new line is.
    let second = runs(&app).into_iter().find(|r| r.text == "s").expect("the second line");
    assert!((second.axis.1 + 1.0).abs() < 0.01, "reads up: {second:?}");
    assert!(second.origin.x > before.origin.x + 8.0 && second.origin.x < before.origin.x + 24.0, "{before:?} {second:?}");
    assert!((second.origin.y - before.origin.y).abs() < 1.0, "{before:?} {second:?}");
}

fn at(h: &Harness<'static, PagifyApp>, p: pdf_core::document::Point) -> egui::Pos2 {
    h.state().tab().view_state.last_view.expect("drawn").to_screen(AppPoint { x: p.x as f64, y: p.y as f64 })
}

fn caret(h: &Harness<'static, PagifyApp>) -> usize {
    let edit = h.state().tab().edit.editing_run.as_ref().expect("open");
    let id = egui::Id::new(("run-editor", 0usize, edit.object));
    let state = egui::text_edit::TextEditState::load(&h.ctx, id).expect("a caret");
    state.cursor.char_range().expect("a caret").primary.index.0
}

/// Every piece of text painted this frame that says `words`: its corner and angle.
fn painted(h: &Harness<'static, PagifyApp>, words: &str) -> Vec<(egui::Pos2, f32)> {
    fn look(shape: &egui::Shape, words: &str, out: &mut Vec<(egui::Pos2, f32)>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| look(s, words, out)),
            egui::Shape::Text(t) if t.galley.text().contains(words) => out.push((t.pos, t.angle)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|s| look(&s.shape, words, &mut out));
    out
}

/// In a window: the box is drawn turned over its words, a click in it puts the caret
/// where it lands, typing goes in there, and a click away writes it.
#[test]
fn the_box_over_a_turned_label_is_clicked_and_typed_in_where_it_is_seen() {
    for degrees in [90.0f32, 270.0, 180.0, 30.0] {
        let mut app = open_page(&format!("label-ui-{degrees}"), &[], &label(degrees));
        let run = run_saying(&app, "Hello");
        pick(&mut app, "Hello");
        let mut h = harness_from(app);
        h.run_steps(3);
        let along = |w: f32| {
            // Along the baseline, a little above it.
            let (c, s) = run.axis;
            pdf_core::document::Point { x: run.origin.x + c * w + s * 3.0, y: run.origin.y + s * w - c * 3.0 }
        };
        let words = painted(&h, "Hello there");
        let radians = run.axis.1.atan2(run.axis.0);
        assert!(!words.is_empty(), "{degrees}: drawn");
        for (corner, angle) in &words {
            let off = (angle - radians).rem_euclid(std::f32::consts::TAU);
            assert!(off < 0.01 || off > std::f32::consts::TAU - 0.01, "{degrees}: drawn at {angle}, not {radians}");
            assert!((*corner - at(&h, run.origin)).length() < 30.0, "{degrees}: drawn at {corner:?}, not by {:?}", at(&h, run.origin));
        }
        // After "Hello", and after "Hello th": Helvetica's own widths.
        for (w, index) in [(27.3, 5), (40.7, 8)] {
            let spot = at(&h, along(w));
            click(&mut h, spot);
            assert_eq!(caret(&h), index, "{degrees}");
        }
        h.input_mut().events.push(egui::Event::Text("!".into()));
        h.run_steps(2);
        assert_eq!(h.state().tab().edit.editing_run.as_ref().expect("still open").buffer, "Hello th!ere");
        let away = at(&h, pdf_core::document::Point { x: 60.0, y: 60.0 });
        click(&mut h, away);
        h.run_steps(3);
        assert!(h.state().tab().edit.editing_run.is_none(), "{degrees}: a click away closes it");
        same_place(&run, &run_saying(h.state(), "Hello th!ere"), &format!("{degrees}"));
    }
}

/// A drag across the words selects them.
#[test]
fn a_drag_along_a_sideways_label_selects_it() {
    let mut app = open_page("label-drag", &[], &label(90.0));
    let run = run_saying(&app, "Hello");
    pick(&mut app, "Hello");
    let mut h = harness_from(app);
    h.run_steps(3);
    let spot = |h: &Harness<'static, PagifyApp>, w: f32| {
        at(h, pdf_core::document::Point { x: run.origin.x - 3.0, y: run.origin.y - w })
    };
    let (from, to) = (spot(&h, 27.3), spot(&h, 40.7));
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    for event in [egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(from.lerp(to, 0.5)), egui::Event::PointerMoved(to), button(to, false)] {
        h.input_mut().events.push(event);
        h.run_steps(1);
    }
    assert_eq!(h.state().tab().edit.editing_run.as_ref().expect("open").selection, 5..8);
}

/// Sideways words are outlined like any others, so it can be seen they can be clicked.
#[test]
fn sideways_words_are_outlined_under_edit_text() {
    let mut app = open_page("label-box", &[], &label(90.0));
    let at = middle(&run_saying(&app, "Hello"));
    app.submit("edittext");
    let view = crate::overlay::PageView { origin: egui::Pos2::ZERO, scale: 1.0 };
    let boxes = app.paragraph_boxes(0, view, view.to_screen(at));
    assert_eq!(boxes.len(), 1);
    assert!(boxes[0].0.contains(view.to_screen(at)) && boxes[0].0.height() > boxes[0].0.width());
}

/// **A real drawing**: every way its words read, one of each is opened, retyped, checked
/// and undone. `PAGIFY_TRY` names the files, with `;` between them.
#[test]
#[ignore = "needs a drawing; prints what each step took"]
fn the_words_of_a_real_drawing_are_edited_whichever_way_they_read() {
    for path in std::env::var("PAGIFY_TRY").expect("PAGIFY_TRY").split(';') {
        let mut app = PagifyApp::new(Some(path));
        let pages = app.tab().doc.as_ref().expect("open").page_count.min(5);
        for page in 0..pages {
            for quarters in [0, 1] {
                if quarters != 0 {
                    let started = std::time::Instant::now();
                    app.tab().doc.as_ref().unwrap().session.execute(Command::TurnPages { pages: vec![page], quarters }).expect("turned");
                    app.after_page_change("turned".into());
                    println!("{path} page {} turned in {:?}", page + 1, started.elapsed());
                }
                let all = app.tab().doc.as_ref().unwrap().session.text_runs(page).expect("runs");
                let mut ways: Vec<(i32, i32)> = Vec::new();
                for run in all.iter().filter(|r| r.text.trim().chars().count() >= 4 && r.text.is_ascii()) {
                    let way = ((run.axis.0 * 100.0).round() as i32, (run.axis.1 * 100.0).round() as i32);
                    if ways.contains(&way) || ways.len() > 7 {
                        continue;
                    }
                    ways.push(way);
                    let started = std::time::Instant::now();
                    app.submit("edittext");
                    let said = app.pick_text_run(page, middle(run));
                    let picked = started.elapsed();
                    let Some(edit) = app.tab_mut().edit.editing_run.as_mut() else {
                        println!("  way {way:?} {:?}: NOT OPENED {said:?} in {picked:?}", run.text);
                        continue;
                    };
                    let (lines, was) = (edit.lines.len(), edit.buffer.clone());
                    let last = edit.buffer.trim_end().to_string();
                    edit.buffer = format!("{}{}", &last[..last.len() - 1], if last.ends_with('E') { 'A' } else { 'E' });
                    edit.rich.edit(&edit.buffer);
                    let typed = edit.buffer.clone();
                    let started = std::time::Instant::now();
                    let refused = app.apply_editing_page();
                    let applied = started.elapsed();
                    let said = app.cmd.history().last().map(|s| s.text.clone()).unwrap_or_default();
                    let after = app.tab().doc.as_ref().unwrap().session.text_runs(page).expect("runs");
                    let near = after
                        .iter()
                        .filter(|r| typed.contains(r.text.trim()) && !r.text.trim().is_empty())
                        .map(|r| (r.origin.x - run.origin.x).hypot(r.origin.y - run.origin.y))
                        .fold(f32::INFINITY, f32::min);
                    println!(
                        "  way {way:?} {was:?} ({lines} lines): opened {picked:?}, {} {applied:?}, nearest {near:.2} pt{}",
                        if refused { "REFUSED" } else { "written" },
                        if refused { format!(" {said}") } else { String::new() }
                    );
                    app.tab_mut().edit.editing_run = None;
                    if !refused {
                        app.tab().doc.as_ref().unwrap().session.undo().expect("undone");
                        app.after_page_change("undone".into());
                    }
                }
            }
        }
    }
}

/// **What selecting and changing things costs on a real drawing.** `PAGIFY_TRY` names the
/// files, with `;` between them.
#[test]
#[ignore = "needs a drawing; prints what each step took"]
fn what_selecting_on_a_real_drawing_costs() {
    for path in std::env::var("PAGIFY_TRY").expect("PAGIFY_TRY").split(';') {
        let mut app = PagifyApp::new(Some(path));
        println!("{path}");
        let step = |name: &str, app: &mut PagifyApp, run: &mut dyn FnMut(&mut PagifyApp) -> String| {
            let started = std::time::Instant::now();
            let said = run(app);
            println!("  {name}: {:?} {}", started.elapsed(), said.chars().take(120).collect::<String>());
        };
        let session = app.tab().doc.as_ref().unwrap().session.clone();
        let run = session.text_runs(0).expect("runs").into_iter().find(|r| r.text.trim().len() > 4).expect("words");
        let at = middle(&run);
        step("facts, as the worker reads them", &mut app, &mut |_| format!("{}", session.page_reads(0).is_ok()));
        step("first hover with Edit Object", &mut app, &mut |app| format!("{:?}", app.thing_at(0, at, false).is_some()));
        step("second hover", &mut app, &mut |app| format!("{:?}", app.thing_at(0, at, false).is_some()));
        step("characters to select", &mut app, &mut |_| format!("{}", session.characters(0).map_or(0, |c| c.text().len())));
        let commands = |object| {
            let by = pdf_core::document::Point { x: 5.0, y: 5.0 };
            [("move", Command::MoveObject { page_index: 0, object, by }), ("delete", Command::RemoveObjects { page_index: 0, objects: vec![object] })]
        };
        let shape = session.drawn_objects(0).ok().and_then(|d| d.first().map(|d| d.object));
        for (what, object) in [("words", Some(run.object)), ("a shape", shape)] {
            let Some(object) = object else { continue };
            for (name, command) in commands(object) {
                step(&format!("{name} {what}"), &mut app, &mut |_| format!("{:?}", session.execute(command.clone()).map(|_| ())));
                step("  undone", &mut app, &mut |_| format!("{:?}", session.undo().map(|_| ())));
            }
        }
    }
}

/// Here as well as in pdf_core, because this build deflates with another library than that one's
/// own tests do, and it was this one that left a large page unreadable.
#[test]
fn a_large_page_deflated_in_pieces_reads_back() {
    let page: Vec<u8> = (0..2_000_000u32).flat_map(|n| format!("{} w\n", n.wrapping_mul(2_654_435_761) >> 9).into_bytes()).collect();
    let packed = pdf_core::pdf::content::encode(&page).expect("encode");
    let mut dict = pdf_core::pdf::Dict(Vec::new());
    dict.set(b"Filter", pdf_core::pdf::Object::Name(b"FlateDecode".to_vec()));
    assert!(pdf_core::pdf::content::decode(&dict, &packed).expect("decode") == page);
}
