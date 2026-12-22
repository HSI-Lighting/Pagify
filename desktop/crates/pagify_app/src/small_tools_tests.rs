use super::*;
use crate::os_clipboard::Picture;
use crate::ui_tests::{fixture, harness};
use egui_kittest::kittest::Queryable as _;
use pagify_shell::verbs::CommentTool;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pagify-small-tools-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a folder of its own");
    dir
}

fn widths(path: &Path) -> Vec<(i32, i32)> {
    let session = Session::open(path).expect("open");
    session.page_sizes().expect("sizes").iter().map(|s| (s.width_pt.round() as i32, s.height_pt.round() as i32)).collect()
}

#[test]
fn pages_are_taken_in_turn_and_the_longer_file_ends_it() {
    assert_eq!(turns(3, 3, [false, true]), [0, 5, 1, 4, 2, 3]);
    assert_eq!(turns(3, 1, [false, false]), [0, 3, 1, 2]);
    assert_eq!(turns(1, 3, [false, false]), [0, 1, 2, 3]);
}

#[test]
fn lines_are_wrapped_at_words_and_a_long_word_is_cut() {
    let each = |s: &str| s.chars().count() as f32;
    assert_eq!(wrap("one two three\n\nfour", 8.0, each), ["one two", "three", "", "four"]);
    assert_eq!(wrap("abcdefghij k", 4.0, each), ["abcd", "efgh", "ij k"]);
}

#[test]
fn two_files_are_joined_page_by_page_and_left_as_they_were() {
    let dir = folder("interleave");
    let (first, second) = (PathBuf::from(fixture("pages-ladder.pdf")), PathBuf::from(fixture("text-lines.pdf")));
    let (a, b) = (widths(&first), widths(&second));
    let before = std::fs::read(&first).unwrap();
    let app = PagifyApp::new(None);
    let ask = Interleave { files: [Some((first.clone(), a.len())), Some((second, b.len()))], reversed: [true, false], problem: None };
    let dest = dir.join("joined.pdf");
    app.interleave_to(&ask, &dest).expect("joined");
    let both: Vec<(i32, i32)> = a.iter().chain(&b).copied().collect();
    let want: Vec<(i32, i32)> = turns(a.len(), b.len(), [true, false]).into_iter().map(|p| both[p]).collect();
    assert_eq!(widths(&dest), want);
    assert_eq!(std::fs::read(&first).unwrap(), before);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn words_and_a_picture_on_the_clipboard_become_new_files() {
    let dir = folder("clipboard");
    let mut app = PagifyApp::new(None);
    let text: String = (0..120).map(|i| format!("Line {i} of the words that were copied\n")).collect();
    let dest = dir.join("words.pdf");
    app.clipboard_to(Outside::Text(text), &dest).expect("words");
    let counted = app.count_words(false).expect("open");
    assert_eq!((counted.lines, counted.words), (120, 960), "{counted:?}");
    assert!(counted.pages > 1);
    assert!(!app.would_lose_work(), "a file just written counts as unsaved");
    assert!(app.clipboard_to(Outside::Text("x".into()), &dest).unwrap_err().contains("open in a tab"));

    let dest = dir.join("picture.pdf");
    let picture = Picture { rgba: [200u8, 20, 20, 255].repeat(400 * 200), width: 400, height: 200 };
    app.clipboard_to(Outside::Picture(picture), &dest).expect("picture");
    assert_eq!(widths(&dest), [(300, 150)]);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_the_ticked_matches_are_highlighted_and_one_undo_takes_them_off() {
    let mut app = PagifyApp::new(Some(&fixture("text-lines.pdf")));
    let marks = |app: &PagifyApp| {
        let doc = app.tab().doc.as_ref().unwrap();
        (0..doc.page_count).map(|p| doc.session.annotations(p).unwrap().len()).sum::<usize>()
    };
    let before = marks(&app);
    let mut ask = HighlightSearch { needle: "e".into(), ..Default::default() };
    app.search_to_highlight(&mut ask);
    assert!(ask.hits.len() > 2, "{}", ask.hits.len());
    ask.hits[0].on = false;
    let count = app.highlight_hits(&ask.hits).expect("highlighted");
    assert_eq!(count, ask.hits.len() - 1);
    assert_eq!(marks(&app), before + count);
    app.submit("undo");
    assert_eq!(marks(&app), before);
}

#[test]
fn the_small_windows_open_and_close() {
    let mut h = harness("text-lines.pdf");
    for (command, close) in [("wordcount", "Close"), ("interleave", "Cancel")] {
        h.state_mut().submit(command);
        h.run_steps(3);
        h.get_by_label(close).click();
        h.run_steps(3);
        assert!(h.query_by_label(close).is_none(), "{command}");
    }
    h.state_mut().submit("searchhighlight");
    h.run_steps(3);
    h.event(egui::Event::Text("the".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().tab().panels.highlight_search.as_ref().expect("open").searched, "the");
}

#[test]
fn a_kept_comment_tool_comes_back_until_escape() {
    let mut h = harness("text-lines.pdf");
    for keep in [false, true] {
        if keep {
            h.state_mut().submit("keeptool");
        }
        let note = crate::Tool::Comment(CommentTool::Note);
        h.state_mut().arm_tool(note.clone(), 0);
        h.state_mut().take_pick(crate::AppPoint { x: 100.0, y: 100.0 });
        h.run_steps(3);
        assert!(h.state().tab().tool.is_none(), "it is in hand while its words are asked for");
        h.event(egui::Event::Text("words".into()));
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(3);
        assert_eq!(h.state().tab().tool.is_some(), keep);
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().tab().tool.is_none(), "Escape did not put it down");
}

#[test]
fn one_page_at_a_time_turns_with_the_wheel_and_by_pairs() {
    let mut h = harness("pages-ladder.pdf");
    h.state_mut().submit("viewsingle");
    h.run_steps(5);
    let page = |h: &egui_kittest::Harness<'_, PagifyApp>| h.state().tab().view_state.page;
    let shown = |h: &egui_kittest::Harness<'_, PagifyApp>| h.state().tab().doc.as_ref().unwrap().strip.visible(0.0, 1.0e6);
    assert_eq!((page(&h), shown(&h)), (0, 0..1));
    let middle = h.state().tab().view_state.viewport_rect.expect("drawn").center();
    let wheel = |h: &mut egui_kittest::Harness<'_, PagifyApp>, by: f32| {
        h.event(egui::Event::PointerMoved(middle));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, by),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
        });
        h.run_steps(8);
    };
    wheel(&mut h, -1.0);
    assert_eq!((page(&h), shown(&h)), (1, 1..2), "the wheel did not turn the page");
    wheel(&mut h, 1.0);
    assert_eq!(page(&h), 0);

    for command in ["viewfacing", "viewcontinuousfacing"] {
        h.state_mut().submit(command);
        h.state_mut().submit("page 1");
        h.run_steps(5);
        for want in [2, 4] {
            h.state_mut().submit("page next");
            h.run_steps(5);
            assert_eq!(page(&h), want, "{command}");
        }
    }
    // Pages taken out while one is shown at a time.
    h.state_mut().submit("viewsingle");
    h.state_mut().submit("deletepage 5");
    h.run_steps(5);
    assert_eq!((page(&h), shown(&h)), (3, 3..4));
}
