//! Edit Text on a heading the page squeezes (its `Tm` or `cm` draws the letters narrower than they
//! are tall), and on lines whose spaces the page widens. Reported from use on a cover page: the
//! cursor went to the wrong place on the first click, the words grew to twice their width at the
//! first letter typed, and the last word fell onto a line of its own.
use super::wrap_hyphen_tests::open_page;
use super::*;
use crate::ui_tests::{click, harness_from};

type H = egui_kittest::Harness<'static, PagifyApp>;

const WORDS: &str = "delta WIDE illicit MOMENTUM";

fn squeezed(k: f32) -> String {
    format!("BT {k} 0 0 1 100 700 Tm /F1 20 Tf ({WORDS}) Tj ET\n")
}

/// The one line of the page `content` draws, opened for editing `share` of the way along it by a
/// real click.
fn opened(name: &str, content: &str, share: f32) -> (H, pdf_core::document::Rect) {
    let app = open_page(&format!("squeezed-{name}"), &[], content);
    let run = app.tab().doc.as_ref().unwrap().session.text_runs(0).unwrap().into_iter().find(|r| r.text.contains("delta")).expect("the line");
    let mut h = harness_from(app);
    h.run_steps(2);
    h.state_mut().submit("edittext");
    h.run_steps(2);
    let view = h.state().tab().view_state.last_view.expect("drawn");
    let x = run.rect.left + (run.rect.right - run.rect.left) * share;
    click(&mut h, view.to_screen(AppPoint { x: x as f64, y: ((run.rect.top + run.rect.bottom) / 2.0) as f64 }));
    h.run_steps(3);
    assert!(h.state().tab().edit.editing_run.is_some(), "{name}: the click did not open the line");
    (h, run.rect)
}

/// The page's own box of each character of `words`.
fn letters(h: &mut H, words: &str) -> Vec<pagify_shell::reader::Rect> {
    let chars = h.state_mut().characters(0).expect("characters");
    let at = chars.find(words).into_iter().next().unwrap_or_else(|| panic!("{words:?} is not on the page: {}", chars.text()));
    at.map(|i| chars.line_rects(i..i + 1).first().cloned().expect("a box")).collect()
}

fn shown_width_pt(h: &H) -> f32 {
    let (galley, _) = h.state().tab().edit.editing_run.as_ref().expect("open").shown.clone().expect("shown");
    let row = &galley.rows[0].row.glyphs;
    (row.last().unwrap().max_x() - row[0].pos.x) / h.state().tab().view_state.last_view.unwrap().scale
}

fn edit_words(h: &mut H, words: &str) {
    h.state_mut().tab_mut().edit.editing_run.as_mut().unwrap().buffer = words.to_string();
    h.run_steps(4);
}

#[test]
fn the_caret_lands_on_the_letter_clicked() {
    let gaps = "BT /F1 20 Tf 100 700 Td [(delta) -1200 (WIDE) -1200 (illicit) -1200 (MOMENTUM)] TJ ET\n".to_string();
    for (name, content) in [
        ("narrow", squeezed(0.4)),
        ("wide", squeezed(1.4)),
        ("cm", format!("q 0.5 0 0 1 100 700 cm BT /F1 20 Tf ({WORDS}) Tj ET Q\n")),
        ("tw", format!("BT /F1 20 Tf 10 Tw 100 700 Td ({WORDS}) Tj ET\n")),
        ("tj", gaps),
    ] {
        let (mut h, _) = opened(name, &content, 0.5);
        let edit = h.state().tab().edit.editing_run.clone().unwrap();
        let (galley, corner) = edit.shown.clone().expect("shown");
        let view = h.state().tab().view_state.last_view.unwrap();
        for (i, (b, c)) in letters(&mut h, WORDS).iter().zip(WORDS.chars()).enumerate().filter(|(_, (_, c))| *c != ' ') {
            let x = view.to_screen(AppPoint { x: ((b.left + b.right) / 2.0) as f64, y: 0.0 }).x - corner.x;
            let caret = galley.cursor_from_pos(egui::vec2(x, 2.0)).index.0;
            assert!(caret == i || caret == i + 1, "{name}: a click on {c:?} ({i}) put the caret at {caret}");
        }
    }
}

/// The first click, not the second: egui puts the caret of a newly focused field at its end.
#[test]
fn the_click_that_opens_the_box_places_the_caret() {
    for (share, want) in [(0.02, 0..=1), (0.5, 12..=16), (0.98, 26..=27)] {
        let (h, _) = opened(&format!("first-{share}"), &squeezed(0.4), share);
        let object = h.state().tab().edit.editing_run.as_ref().unwrap().object;
        let id = egui::Id::new(("run-editor", 0usize, object));
        let caret = egui::text_edit::TextEditState::load(&h.ctx, id).and_then(|s| s.cursor.char_range()).expect("a caret").primary.index.0;
        assert!(want.contains(&caret), "a click {share} of the way along put the caret at {caret}");
    }
}

#[test]
fn a_squeezed_line_is_shown_as_wide_as_it_is_written() {
    for k in [0.4, 0.75, 1.4] {
        let (mut h, _) = opened(&format!("width-{k}"), &squeezed(k), 0.5);
        let words = "delta WIDE ilicit MOMENTUM";
        edit_words(&mut h, words);
        let shown = shown_width_pt(&h);
        h.state_mut().apply_editing_page();
        h.run_steps(2);
        let page = letters(&mut h, words);
        let written = page.last().unwrap().right - page[0].left;
        assert!((shown / written - 1.0).abs() < 0.03, "{k}: shown {shown} pt wide, written {written}");
    }
}

/// One more letter used to push the last word onto a line below, over whatever was there.
#[test]
fn a_letter_more_keeps_the_line_and_the_edge_of_the_page_folds_it() {
    for k in [0.4, 1.0] {
        let (mut h, _) = opened(&format!("fold-{k}"), &squeezed(k), 0.5);
        edit_words(&mut h, &format!("{WORDS}S more"));
        assert_eq!(h.state().tab().edit.editing_run.as_ref().unwrap().buffer, format!("{WORDS}S more"));

        // 512 pt from the line's start to the page's edge.
        edit_words(&mut h, &[WORDS; 8].join(" "));
        let edit = h.state().tab().edit.editing_run.as_ref().unwrap();
        assert!(edit.buffer.contains('\n'), "{k}: the line ran off the page");
        let first = shown_width_pt(&h);
        assert!((400.0..=514.0).contains(&first), "{k}: folded at {first} pt");
    }
}

#[test]
fn a_line_added_below_is_squeezed_too() {
    let (mut h, was) = opened("added", &squeezed(0.4), 0.5);
    edit_words(&mut h, &format!("{WORDS}\n{WORDS}"));
    h.state_mut().apply_editing_page();
    h.run_steps(2);
    let runs = h.state().tab().doc.as_ref().unwrap().session.text_runs(0).unwrap();
    let below = runs.iter().filter(|r| r.rect.top > was.top + 5.0);
    let (left, right) = below.fold((f32::MAX, f32::MIN), |(l, r), run| (l.min(run.rect.left), r.max(run.rect.right)));
    let (added, own) = (right - left, was.right - was.left);
    assert!((added / own - 1.0).abs() < 0.08, "the added line is {added} pt wide beside one of {own}");
}

/// A datasheet line under a tight `Tc` that a number after every letter undoes, with a tail of
/// blanks that have none: the box drew the letters on top of each other while it was typed in.
#[test]
fn a_line_with_a_tail_of_blanks_is_not_clumped_while_typed() {
    let numbered: String = WORDS.chars().map(|c| format!("({c})-152 ")).collect();
    let blanks = " ".repeat(60);
    let content = format!("BT /F1 1 Tf 20 0 0 20 100 700 Tm -0.192 Tc [{numbered}( )40({blanks})] TJ ET\n");
    let (mut h, _) = opened("blanks", &content, 0.1);
    let words = "delta WIDE ilicit MOMENTUM";
    edit_words(&mut h, words);
    let shown = shown_width_pt(&h);
    h.state_mut().apply_editing_page();
    h.run_steps(2);
    let page = letters(&mut h, words);
    let written = page.last().unwrap().right - page[0].left;
    assert!((shown / written - 1.0).abs() < 0.03, "shown {shown} pt wide, written {written}");
}
