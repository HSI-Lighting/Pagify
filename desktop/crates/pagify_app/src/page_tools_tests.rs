use super::*;
use std::path::Path;
use crate::ui_tests::{drag, fixture, harness};
use egui_kittest::kittest::Queryable as _;
use pagify_shell::Session;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pagify-page-tools-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a folder of its own");
    dir
}

fn ask(tool: PageTool, pages: &str) -> PageAsk {
    PageAsk::new(tool, pages.into())
}

fn sizes(app: &PagifyApp) -> Vec<(i32, i32)> {
    let session = &app.tab().doc.as_ref().expect("open").session;
    session.page_sizes().expect("sizes").iter().map(|s| (s.width_pt.round() as i32, s.height_pt.round() as i32)).collect()
}

fn export(app: &mut PagifyApp, ask: &PageAsk, dest: &Path) {
    let what = app.run_page_tool(ask).expect("ready").expect("an export");
    app.start_export(what, dest.to_path_buf()).expect("started");
    app.wait_for_export();
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).expect("folder").map(|e| e.expect("entry").file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn crop_and_resize_work_from_the_window_and_one_undo_puts_every_page_back() {
    let mut app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    let before = sizes(&app);
    assert!(before.len() > 1, "the fixture needs several pages");

    let mut crop = ask(PageTool::Crop, "all");
    crop.margins_mm = [10.0 * MM, 20.0 * MM, 30.0 * MM, 40.0 * MM];
    assert_eq!(app.run_page_tool(&crop), Ok(None));
    let want: Vec<_> = before.iter().map(|(w, h)| (w - 40, h - 60)).collect();
    assert_eq!(sizes(&app), want);
    app.submit("undo");
    assert_eq!(sizes(&app), before);

    let mut resize = ask(PageTool::Resize, "all");
    resize.paper = BlankPaper { paper: None, landscape: false, custom_mm: (300.0 * MM, 500.0 * MM) };
    assert_eq!(app.run_page_tool(&resize), Ok(None));
    assert!(sizes(&app).iter().all(|s| *s == (300, 500)), "{:?}", sizes(&app));
    app.submit("undo");
    assert_eq!(sizes(&app), before);
}

#[test]
fn an_area_dragged_on_the_page_comes_back_to_the_window_as_margins() {
    let mut h = harness("pages-ladder.pdf");
    h.state_mut().open_page_tool(PageTool::Crop);
    h.run_steps(3);
    h.get_by_label("Drag an area on the page").click();
    h.run_steps(3);
    let view = h.state().tab().view_state.last_view.expect("drawn");
    let (from, to) = (view.to_screen(AppPoint { x: 60.0, y: 80.0 }), view.to_screen(AppPoint { x: 160.0, y: 280.0 }));
    drag(&mut h, from, to);
    let ask = h.state().tab().panels.page_ask.clone().expect("the window did not come back");
    let (w, tall) = h.state().tab().doc.as_ref().unwrap().strip.size_of(0).unwrap();
    for (got, want) in ask.margins_mm.iter().zip([60.0, 80.0, w - 160.0, tall - 280.0]) {
        assert!((got / MM - want).abs() < 2.0, "{:?}", ask.margins_mm);
    }
}

#[test]
fn replace_puts_any_number_of_pages_where_the_old_ones_were_in_one_undo() {
    let mut app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    let before = sizes(&app);
    app.open_page_tool(PageTool::Replace);
    app.take_files(&[PathBuf::from(fixture("quadrants.pdf"))]);
    let mut ask = app.tab().panels.page_ask.clone().expect("window");
    let theirs = ask.sources.first().expect("the file was not taken").count;
    ask.pages = "1-2".into();
    ask.sources[0].pages = "1".into();
    assert!(theirs >= 1);
    assert_eq!(app.run_page_tool(&ask), Ok(None));

    let other = Session::open(fixture("quadrants.pdf")).unwrap().page_sizes().unwrap()[0];
    let mut want = vec![(other.width_pt.round() as i32, other.height_pt.round() as i32)];
    want.extend(&before[2..]);
    assert_eq!(sizes(&app), want);
    app.submit("undo");
    assert_eq!(sizes(&app), before);
}

#[test]
fn split_cuts_by_count_by_range_and_at_bookmarks() {
    let marks = [("Two".to_string(), 2), ("One".to_string(), 1), ("Also two".to_string(), 2)];
    let cut = |by, every, ranges: &str| {
        let ask = PageAsk { split_by: by, every, ranges: ranges.into(), ..ask(PageTool::Split, "all") };
        parts(&ask, 5, &marks)
    };
    let named = |parts: &[(&str, &[usize])]| -> Vec<(String, Vec<usize>)> {
        parts.iter().map(|(n, p)| (n.to_string(), p.to_vec())).collect()
    };
    assert_eq!(cut(SplitBy::Every, 2, ""), Ok(named(&[("pages 1-2", &[0, 1]), ("pages 3-4", &[2, 3]), ("page 5", &[4])])));
    assert_eq!(cut(SplitBy::Ranges, 1, "1-2; 5;"), Ok(named(&[("pages 1-2", &[0, 1]), ("page 5", &[4])])));
    assert_eq!(
        cut(SplitBy::Bookmarks, 1, ""),
        Ok(named(&[("1 beginning", &[0]), ("2 One", &[1]), ("3 Two", &[2, 3, 4])]))
    );
    assert!(cut(SplitBy::Every, 5, "").is_err(), "one file the same as this one");
    assert!(cut(SplitBy::Ranges, 1, "4-9").is_err());
    assert!(parts(&PageAsk { split_by: SplitBy::Bookmarks, ..ask(PageTool::Split, "all") }, 5, &[]).is_err());
}

#[test]
fn split_writes_every_page_once_and_never_over_a_file_already_there() {
    let dir = folder("split");
    let mut app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    let count = sizes(&app).len();
    std::fs::write(dir.join("pages-ladder page 1.pdf"), b"mine").unwrap();
    export(&mut app, &ask(PageTool::Split, "all"), &dir);

    assert_eq!(std::fs::read(dir.join("pages-ladder page 1.pdf")).unwrap(), b"mine");
    assert_eq!(names(&dir).len(), count + 1, "{:?}", names(&dir));
    let first = Session::open(dir.join("pages-ladder page 1 (2).pdf")).expect("a PDF");
    assert_eq!(first.page_count().unwrap(), 1);
    drop(first);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pages_and_pictures_are_written_as_pictures_that_open() {
    let dir = folder("pictures");
    let mut app = PagifyApp::new(Some(&fixture("pictures.pdf")));
    let (w, h) = sizes(&app)[0];
    export(&mut app, &PageAsk { dpi: 72, jpeg: true, ..ask(PageTool::ToImage, "1") }, &dir);
    let page = image::open(dir.join("pictures page 1.jpg")).expect("a picture");
    assert!((page.width() as i32 - w).abs() <= 1 && (page.height() as i32 - h).abs() <= 1);

    let out = folder("images");
    export(&mut app, &PageAsk { smallest: 1, ..ask(PageTool::ExportImages, "all") }, &out);
    let found = names(&out);
    assert!(!found.is_empty(), "no pictures came out");
    for name in found {
        image::open(out.join(&name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    let _ = (std::fs::remove_dir_all(dir), std::fs::remove_dir_all(out));
}

#[test]
fn the_words_reach_the_text_file_and_the_web_page() {
    let dir = folder("words");
    let mut app = PagifyApp::new(Some(&fixture("text-lines.pdf")));
    let run = app.tab().doc.as_ref().unwrap().session.text_runs(0).unwrap().into_iter().find(|r| r.text.trim().len() > 3).unwrap();
    export(&mut app, &ask(PageTool::ToText, "1"), &dir.join("out.txt"));
    export(&mut app, &ask(PageTool::ToHtml, "1"), &dir.join("out.html"));
    let word = run.text.split_whitespace().next().unwrap();
    assert!(std::fs::read_to_string(dir.join("out.txt")).expect("text").contains(word), "{word}");
    let html = std::fs::read_to_string(dir.join("out.html")).expect("html");
    assert!(html.contains(word) && html.contains("data:image/jpeg;base64,"), "{word}");
    let _ = std::fs::remove_dir_all(dir);
}

/// What a file inside an Office file says; they are written packed.
fn inside(file: &Path, part: &str) -> String {
    use std::io::Read;
    let bytes = std::fs::read(file).expect("written");
    let at = bytes.windows(part.len()).position(|w| w == part.as_bytes()).expect(part) + part.len();
    let mut out = String::new();
    flate2::read::DeflateDecoder::new(&bytes[at..]).read_to_string(&mut out).expect("unpacks");
    out
}

#[test]
fn the_words_reach_word_excel_and_powerpoint() {
    let dir = folder("office");
    let mut app = PagifyApp::new(Some(&fixture("text-lines.pdf")));
    let run = app.tab().doc.as_ref().unwrap().session.text_runs(0).unwrap().into_iter().find(|r| r.text.trim().len() > 3).unwrap();
    let word = run.text.split_whitespace().next().unwrap();
    for (office, part) in [
        (For::Word, "word/document.xml"),
        (For::WordAsPage, "word/document.xml"),
        (For::Excel, "xl/worksheets/sheet1.xml"),
        (For::Slides, "ppt/slides/slide1.xml"),
    ] {
        let file = dir.join(format!("{office:?}.{}", office.extension()));
        export(&mut app, &PageAsk { office, ..ask(PageTool::ToOffice, "1") }, &file);
        assert!(inside(&file, part).contains(word), "{office:?}: {word}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A form's answers are not in the page itself, and went missing.
#[test]
fn the_answers_of_a_form_reach_the_files_too() {
    let dir = folder("answers");
    let mut app = PagifyApp::new(Some(&fixture("form-full.pdf")));
    let answers = vec![("Name".to_string(), vec!["Adalovelace".to_string()])];
    app.tab().doc.as_ref().unwrap().session.execute(pdf_core::command::Command::FillForm { values: answers, faces: vec![] }).expect("filled in");
    for (office, part) in [(For::Word, "word/document.xml"), (For::Excel, "xl/worksheets/sheet1.xml")] {
        // On a slide they are part of its picture.
        let file = dir.join(format!("{office:?}.{}", office.extension()));
        export(&mut app, &PageAsk { office, ..ask(PageTool::ToOffice, "1") }, &file);
        assert!(inside(&file, part).contains("Adalovelace"), "{office:?}");
    }
    let text = dir.join("out.txt");
    export(&mut app, &ask(PageTool::ToText, "1"), &text);
    assert!(std::fs::read_to_string(&text).unwrap().contains("Adalovelace"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn every_page_tool_opens_its_window_and_draws() {
    for (command, tool) in [
        ("croppages", PageTool::Crop),
        ("resizepages", PageTool::Resize),
        ("replacepage", PageTool::Replace),
        ("split", PageTool::Split),
        ("exportimages", PageTool::ExportImages),
        ("toimage", PageTool::ToImage),
        ("tohtml", PageTool::ToHtml),
        ("toother", PageTool::ToText),
        ("tooffice", PageTool::ToOffice),
        ("deletepage", PageTool::Delete),
        ("movepage", PageTool::Move),
        ("swappages", PageTool::Swap),
        ("insertpage", PageTool::Insert),
    ] {
        let mut h = harness("pages-ladder.pdf");
        h.state_mut().submit(command);
        h.run_steps(3);
        assert_eq!(h.state().tab().panels.page_ask.as_ref().map(|a| a.tool), Some(tool), "{command}");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.state().tab().panels.page_ask.is_none(), "{command}: Cancel left it open");
    }
}

/// The margins are the ones seen: a page on its side is cropped off the side the
/// person sees, not the one the file calls left.
#[test]
fn a_page_on_its_side_loses_what_was_on_the_side_that_was_named() {
    let mut app = PagifyApp::new(Some(&fixture("text-lines.pdf")));
    app.submit("rotatepages 1 1");
    let before = sizes(&app)[0];
    let first = |app: &PagifyApp| app.tab().doc.as_ref().unwrap().session.text_runs(0).unwrap()[0].rect;
    let was = first(&app);
    let mut crop = ask(PageTool::Crop, "1");
    crop.margins_mm = [10.0 * MM, 20.0 * MM, 30.0 * MM, 40.0 * MM];
    assert_eq!(app.run_page_tool(&crop), Ok(None));
    assert_eq!(sizes(&app)[0], (before.0 - 40, before.1 - 60));
    let now = first(&app);
    assert!((was.left - now.left - 10.0).abs() < 0.5 && (was.top - now.top - 20.0).abs() < 0.5, "{was:?} {now:?}");
}

#[test]
fn a_page_with_something_locked_on_it_is_not_cropped() {
    let dir = folder("locked");
    let file = dir.join("locked.pdf");
    std::fs::copy(fixture("text-lines.pdf"), &file).unwrap();
    let mut app = PagifyApp::new(Some(&file.to_string_lossy()));
    let before = sizes(&app);
    let session = app.tab().doc.as_ref().unwrap().session.clone();
    let area = session.text_runs(0).unwrap()[0].rect;
    session.lock_area(0, area, b"a passcode of its own", &[], false).expect("locked");
    let mut crop = ask(PageTool::Crop, "1");
    crop.margins_mm = [5.0; 4];
    assert!(app.run_page_tool(&crop).unwrap_err().contains("locked"));
    assert_eq!(sizes(&app), before);
    let _ = std::fs::remove_dir_all(dir);
}

/// Every export over real files: `PAGIFY_TRY` names the PDFs, `;` between them.
#[test]
#[ignore]
fn the_exports_over_real_files() {
    let out = PathBuf::from(std::env::var("PAGIFY_TRY_OUT").expect("PAGIFY_TRY_OUT"));
    for file in std::env::var("PAGIFY_TRY").expect("PAGIFY_TRY").split(';') {
        let mut app = PagifyApp::new(Some(file));
        let stem = Path::new(file).file_stem().unwrap().to_string_lossy().into_owned();
        let dir = out.join(&stem);
        std::fs::create_dir_all(&dir).unwrap();
        for (tool, dest) in [
            (PageTool::Split, dir.clone()),
            (PageTool::ToImage, dir.clone()),
            (PageTool::ExportImages, dir.clone()),
            (PageTool::ToHtml, dir.join("out.html")),
            (PageTool::ToText, dir.join("out.txt")),
            (PageTool::ToOffice, dir.join("out.docx")),
        ] {
            let started = std::time::Instant::now();
            let ask = PageAsk { every: 2, ..ask(tool, "all") };
            match app.run_page_tool(&ask) {
                Ok(what) => {
                    app.start_export(what.unwrap(), dest).expect("started");
                    app.wait_for_export();
                    println!("{stem}: {tool:?} {:.1}s: {}", started.elapsed().as_secs_f32(), app.cmd.history().last().unwrap().text);
                }
                Err(why) => println!("{stem}: {tool:?}: {why}"),
            }
        }
    }
}

/// Which page each one was: every page of the ladder is a size of its own.
fn page_order(app: &PagifyApp, before: &[(i32, i32)]) -> Vec<usize> {
    sizes(app).iter().map(|s| before.iter().position(|b| b == s).expect("a page of its own size")).collect()
}

#[test]
fn delete_move_and_swap_do_what_their_window_says_and_undo_in_one_step() {
    let mut app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    let before = sizes(&app);
    let count = before.len();
    let all: Vec<usize> = (0..count).collect();
    assert_eq!(page_order(&app, &before), all, "the pages are not told apart by size");

    assert_eq!(app.run_page_tool(&PageAsk { other: 1, after: false, ..ask(PageTool::Move, "2-3") }), Ok(None));
    assert_eq!(page_order(&app, &before)[..3], [1, 2, 0]);
    app.submit("undo");
    assert_eq!(app.run_page_tool(&PageAsk { one: 1, other: 3, ..ask(PageTool::Swap, "all") }), Ok(None));
    assert_eq!(page_order(&app, &before)[..3], [2, 1, 0]);
    app.submit("undo");
    assert_eq!(app.run_page_tool(&ask(PageTool::Delete, "1-2")), Ok(None));
    assert_eq!(page_order(&app, &before), all[2..]);
    app.submit("undo");
    assert_eq!(page_order(&app, &before), all, "one undo did not bring both pages back");

    assert!(app.run_page_tool(&ask(PageTool::Delete, "all")).unwrap_err().contains("at least one"));
    assert!(app.run_page_tool(&PageAsk { one: 2, other: 2, ..ask(PageTool::Swap, "all") }).is_err());
    assert!(app.run_page_tool(&PageAsk { other: 1, ..ask(PageTool::Move, "1") }).unwrap_err().contains("already"));
    assert!(app.run_page_tool(&PageAsk { other: count + 1, ..ask(PageTool::Move, "1") }).is_err());
}

#[test]
fn insert_puts_blank_pages_or_another_files_where_it_was_told() {
    let mut app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    let before = sizes(&app);
    app.submit("insertpage");
    let mut insert = app.tab().panels.page_ask.clone().expect("no window");
    (insert.how_many, insert.other, insert.after) = (2, 1, true);
    assert_eq!(app.run_page_tool(&insert), Ok(None));
    // The paper offered is the page's own.
    assert_eq!(sizes(&app)[..4], [before[0], before[0], before[0], before[1]]);
    app.submit("undo");
    assert_eq!(sizes(&app), before);

    insert.blank = false;
    assert!(app.run_page_tool(&insert).unwrap_err().contains("Choose the file"));
    app.tab_mut().panels.page_ask = Some(insert);
    app.take_files(&[PathBuf::from(fixture("text-lines.pdf"))]);
    let mut insert = app.tab().panels.page_ask.clone().unwrap();
    insert.sources[0].pages = "1".into();
    assert_eq!(app.run_page_tool(&PageAsk { after: false, ..insert }), Ok(None));
    assert_eq!(sizes(&app)[1..], before[..]);
}

#[test]
fn the_page_windows_open_on_the_pages_picked() {
    let mut app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    app.tab_mut().organize.organize_selected = vec![0, 2];
    app.submit("deletepage");
    assert_eq!(app.tab().panels.page_ask.as_ref().unwrap().pages, "1,3");
    app.submit("swappages");
    let swap = app.tab().panels.page_ask.clone().unwrap();
    assert_eq!((swap.one, swap.other), (1, 3));
}

#[test]
fn reflow_shows_the_pages_words_and_goes_back() {
    let mut h = harness("text-lines.pdf");
    let word = h.state().tab().doc.as_ref().unwrap().session.text_runs(0).unwrap()[0].text.split_whitespace().next().unwrap().to_string();
    h.state_mut().submit("reflow");
    h.run_steps(3);
    let parts = h.state().tab().panels.reflow.as_ref().expect("no reading view").parts.clone().expect("not read");
    assert!(parts.iter().any(|(_, words)| words.contains(&word)), "{word}: {parts:?}");
    h.get_by_label("Back to the page").click();
    h.run_steps(3);
    assert!(h.state().tab().panels.reflow.is_none());
}

#[test]
fn every_part_of_help_draws_and_closes() {
    for command in ["manual", "shortcuts", "about"] {
        let mut h = harness("pages-ladder.pdf");
        h.state_mut().submit(command);
        h.run_steps(3);
        assert!(h.state().ui_state.help.is_some(), "{command}");
        h.get_by_label("Close").click();
        h.run_steps(3);
        assert!(h.state().ui_state.help.is_none(), "{command}: Close left it open");
    }
    let keys: Vec<&str> = crate::help::SHORTCUTS.iter().flat_map(|(_, keys)| keys.iter().map(|(key, _)| *key)).collect();
    assert!(keys.contains(&"Enter") && keys.contains(&"Shift+Enter"));
}

#[test]
fn signing_asks_for_a_certificate_and_a_wrong_password_can_be_typed_again() {
    let mut h = harness("pages-ladder.pdf");
    h.state_mut().submit("certify");
    h.run_steps(3);
    let mut sign = h.state().tab().panels.sign_ask.clone().expect("no window");
    sign.certificate = Some(fixture("test-signer-sm2.p12").into());
    sign.reason = " Checked ".into();
    h.state_mut().tab_mut().panels.sign_ask = None;
    h.state_mut().sign_with_window(&sign);
    h.run_steps(3);
    let app = h.state_mut();
    app.answer_passcode("wrong");
    assert!(app.tab().secure_state.password_problem.is_some());
    assert!(app.tab().secure_state.awaiting_password.is_some(), "a wrong password closed the window");
    app.answer_passcode("pagify");
    assert!(app.tab().secure_state.awaiting_password.is_none(), "{:?}", app.tab().secure_state.password_problem);
    assert_eq!(app.tab().doc.as_ref().unwrap().session.signature_count(), 1);
}

#[test]
fn insert_takes_several_files_in_order_and_one_undo_takes_them_out() {
    let mut app = PagifyApp::new(Some(&fixture("pages-ladder.pdf")));
    let before = sizes(&app);
    app.submit("insertpage");
    let ask = app.tab_mut().panels.page_ask.as_mut().unwrap();
    (ask.blank, ask.other, ask.after) = (false, 1, true);
    let files = ["text-lines.pdf", "no-such-file.pdf", "two-column.pdf", "pages-ladder.pdf"].map(|f| PathBuf::from(fixture(f)));
    app.take_files(&files[..3]);
    app.take_files(&files[3..]);
    let ask = app.tab().panels.page_ask.clone().unwrap();
    assert_eq!(ask.sources.iter().map(|s| s.session.path()).collect::<Vec<_>>(), [files[0].clone(), files[2].clone(), files[3].clone()]);
    let theirs: Vec<_> = [0, 2, 3].iter().flat_map(|i| sizes(&PagifyApp::new(files[*i].to_str()))).collect();
    assert_eq!(app.run_page_tool(&ask), Ok(None));
    let mut want = before.clone();
    want.splice(1..1, theirs);
    assert_eq!(sizes(&app), want);
    app.submit("undo");
    assert_eq!(sizes(&app), before);
}

/// The PDFs in the other tabs are listed, and the pages asked for go in as they
/// are on the screen, saved or not.
#[test]
fn insert_takes_chosen_pages_of_a_pdf_open_in_another_tab_with_its_unsaved_changes() {
    let mut app = PagifyApp::new(Some(&fixture("text-lines.pdf")));
    app.submit("rotatepages 1 1");
    let turned = sizes(&app)[0];
    app.open(&fixture("pages-ladder.pdf"));
    let before = sizes(&app);
    let mut h = crate::ui_tests::harness_from(app);
    h.state_mut().submit("insertpage");
    h.run_steps(3);
    h.get_by_label("From other PDFs").click();
    h.run_steps(3);
    assert_eq!(h.state().other_open_pdfs().len(), 1, "the document offers itself");
    h.get_by_label("text-lines.pdf 1 page").click();
    h.run_steps(3);
    let ask = h.state_mut().tab_mut().panels.page_ask.as_mut().unwrap();
    assert_eq!(ask.sources.len(), 1);
    ask.sources[0].pages = "9999".into();
    h.get_by_label("Insert").click();
    h.run_steps(3);
    let ask = h.state_mut().tab_mut().panels.page_ask.as_mut().expect("closed on a page that is not there");
    assert!(ask.problem.as_ref().unwrap().contains("text-lines.pdf"), "{:?}", ask.problem);
    (ask.sources[0].pages, ask.other, ask.after) = ("1".into(), 1, true);
    h.get_by_label("Insert").click();
    h.run_steps(3);
    assert!(h.state().tab().panels.page_ask.is_none());
    let mut want = before.clone();
    want.insert(1, turned);
    assert_eq!(sizes(h.state()), want);
    h.state_mut().submit("undo");
    assert_eq!(sizes(h.state()), before);
}

#[test]
fn replace_takes_one_open_pdf_and_picking_another_changes_it() {
    let mut app = PagifyApp::new(Some(&fixture("text-lines.pdf")));
    app.open(&fixture("two-column.pdf"));
    app.open(&fixture("pages-ladder.pdf"));
    app.open_page_tool(PageTool::Replace);
    let open = app.other_open_pdfs();
    assert_eq!(open.len(), 2, "{open:?}");
    for pdf in &open {
        app.take_open(pdf.id);
        let ask = app.tab().panels.page_ask.as_ref().unwrap();
        assert_eq!(ask.sources.iter().map(|s| s.open).collect::<Vec<_>>(), [Some(pdf.id)]);
    }
}
