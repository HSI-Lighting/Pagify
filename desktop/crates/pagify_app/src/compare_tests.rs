use super::*;
use crate::ui_tests::{fixture, harness_60fps};

/// `words`, a page for each, 20 points apart, as a file.
fn made(app: &mut PagifyApp, dir: &Path, name: &str, pages: &[&str], more: &[(usize, Item)]) -> PathBuf {
    let faces = app.faces();
    let sheets: Vec<Sheet> = pages
        .iter()
        .enumerate()
        .map(|(p, text)| {
            let lines = text.lines().enumerate().map(|(i, line)| faces.line(40.0, 60.0 + 20.0 * i as f32, 12.0, line, [0; 3]));
            Sheet { width: 400.0, height: 300.0, items: lines.chain(more.iter().filter(|(at, _)| *at == p).map(|(_, item)| item.clone())).collect() }
        })
        .collect();
    let path = dir.join(name);
    std::fs::write(&path, pdf_core::pdf::sheets::write(&[], &sheets).unwrap()).unwrap();
    path
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pagify-compare-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The two compared: how much differs, and the words of the pages that came of it.
fn run(app: &mut PagifyApp, dir: &Path, old: &Path, new: &Path) -> (Counts, Vec<String>) {
    let faces = app.faces();
    let from = |p: &Path| (Source::Disk(p.to_path_buf()), name_of(p));
    let (pdf, counts) = compare(from(old), from(new), true, &faces).expect("compared");
    let to = dir.join("out.pdf");
    std::fs::write(&to, pdf).unwrap();
    let session = Session::open(&to).unwrap();
    let words = (0..session.page_count().unwrap())
        .map(|p| words_of(p, &session.with_engine(|s| s.document.page(p)?.glyphs()).unwrap()).into_iter().map(|w| w.text).collect::<Vec<_>>().join(" "))
        .collect();
    (counts, words)
}

#[test]
fn what_is_the_same_is_found_in_short_and_in_long_texts() {
    assert_eq!(same(&[1, 2, 3, 4, 5], &[1, 9, 3, 4, 7, 5]), [(0, 0), (2, 2), (3, 3), (4, 5)]);
    assert!(same(&[], &[1]).is_empty());
    // Too long for a table: words that come round again, some put in and some taken out.
    let old: Vec<u32> = (0..30_000).map(|i| if i % 3 == 0 { i } else { i % 50 }).collect();
    let mut new = old.clone();
    new.splice(20_000..20_010, []);
    new.splice(5_000..5_000, [90_001, 90_002, 90_003]);
    let found = same(&old, &new);
    assert!(found.len() >= old.len() - 12, "{}", found.len());
    assert!(found.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1) && found.iter().all(|&(i, j)| old[i] == new[j]));
}

#[test]
fn a_page_put_in_is_put_beside_nothing() {
    let like = |i: usize, j: usize| if [(0, 0), (1, 2)].contains(&(i, j)) { 10.0 } else { 0.0 };
    assert_eq!(beside(2, 3, like), [(Some(0), Some(0)), (None, Some(1)), (Some(1), Some(2))]);
    assert_eq!(beside(1, 1, |_, _| 0.0), [(Some(0), Some(0))], "nothing in common, and nothing else to go with");
    assert_eq!(beside(0, 1, |_, _| 0.0), [(None, Some(0))]);
}

#[test]
fn words_changed_put_in_and_taken_out_are_counted_and_listed() {
    let dir = folder("words");
    let mut app = PagifyApp::new(Some(&fixture("single-page.pdf")));
    let old = made(&mut app, &dir, "old.pdf", &["The lamp gives 800 lumen at four watts\nIt is made of brass\nand it hangs from a cord", "Second page stays as it is"], &[]);
    let new = made(&mut app, &dir, "new.pdf", &["The lamp gives 950 lumen at four watts\nand it hangs from a long cord", "A page of its own that nobody had", "Second page stays as it is"], &[]);
    let (counts, pages) = run(&mut app, &dir, &old, &new);
    assert_eq!((counts.replaced, counts.deleted, counts.pages_added, counts.pages_removed), (1, 1, 1, 0), "{counts:?} {}", pages[0]);
    assert!(pages[0].contains("\u{201C}800\u{201D} became \u{201C}950\u{201D}") && pages[0].contains("\u{201C}It is made of brass\u{201D}") && pages[0].contains("\u{201C}long\u{201D}"), "{}", pages[0]);
    assert_eq!(pages.len(), 4, "the list, and three pairs");
    assert!(pages[2].contains("Not in the old file") && pages[2].contains("nobody had"), "{}", pages[2]);

    let (counts, pages) = run(&mut app, &dir, &old, &old);
    assert!(counts.none() && pages[0].contains("No differences were found"), "{counts:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_line_moved_in_a_drawing_is_framed_and_words_in_another_order_are_not_a_change() {
    let dir = folder("drawing");
    let mut app = PagifyApp::new(Some(&fixture("single-page.pdf")));
    let line = |x: f32, y: f32| (0, Item::Box { rect: [x, y, x + 60.0, y + 30.0], fill: None, line: Some(([0; 3], 1.0)) });
    let faces = app.faces();
    let word = |words: &str, y: f32| (0, faces.line(200.0, y, 10.0, words, [0; 3]));
    let old = made(&mut app, &dir, "old.pdf", &["Plan"], &[line(40.0, 100.0), line(40.0, 200.0), word("kitchen", 100.0), word("hall", 130.0)]);
    let new = made(&mut app, &dir, "new.pdf", &["Plan"], &[line(40.0, 100.0), line(260.0, 200.0), word("hall", 130.0), word("kitchen", 100.0)]);
    let (counts, pages) = run(&mut app, &dir, &old, &new);
    assert_eq!(counts, Counts { drawn: 2, ..Default::default() }, "{}", pages[0]);
    assert!(pages[0].contains("1 place gone in lines") && pages[0].contains("1 place new in lines"), "{}", pages[0]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_window_compares_with_the_document_that_is_open_and_opens_what_came_of_it() {
    let dir = folder("window");
    let mut h = harness_60fps(&fixture("text-lines.pdf"), false);
    h.state_mut().submit("compare");
    h.run_steps(3);
    let mut ask = h.state().ui_state.compare.clone().expect("the window");
    let open = ask.files[1].clone().expect("the open document is the new file");
    assert!(h.state_mut().compare_to(&ask, dir.join("x.pdf")).is_err(), "one file is not two");
    ask.files[0] = Some(fixture("single-page.pdf").into());
    assert!(h.state_mut().compare_to(&ask, open).is_err(), "over a file being read");
    let out = dir.join("out.pdf");
    h.state_mut().compare_to(&ask, out.clone()).unwrap();
    for _ in 0..600 {
        h.run_steps(1);
        if h.state().ui_state.aside.is_none() { break }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(out.exists() && h.state().ui_state.compare.is_none());
    assert_eq!(h.state().tab().doc.as_ref().unwrap().session.path(), out);
    let _ = std::fs::remove_dir_all(dir);
}
