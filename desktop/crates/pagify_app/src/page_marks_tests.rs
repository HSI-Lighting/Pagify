use super::*;
use crate::combine::{combine_to, SortBy};
use crate::ui_tests::{fixture, harness, harness_from};
use egui_kittest::kittest::Queryable as _;
use egui_kittest::Harness;

type H = Harness<'static, PagifyApp>;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pagify-page-marks-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a folder of its own");
    dir
}

/// A copy of a fixture, so nothing here can write to the real one.
fn copied(dir: &Path, name: &str) -> PathBuf {
    let to = dir.join(name);
    std::fs::copy(fixture(name), &to).expect("copied");
    to
}

fn there(h: &H, kind: MarkKind) -> Vec<PageMark> {
    let bytes = h.state().tab().doc.as_ref().unwrap().session.plain_bytes().unwrap();
    read(&File::parse(&bytes).unwrap(), kind).unwrap().0
}

/// A real click in the middle of what is called `label`.
fn click(h: &mut H, label: &str) {
    let at = h.get_by_label(label).rect().center();
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn typed(h: &mut H, words: &str) {
    h.event(egui::Event::Text(words.into()));
    h.run_steps(2);
}

/// The words on a page with nothing between them.
fn words_on(session: &Session, page: usize) -> String {
    session.characters(page).unwrap().text().split_whitespace().collect()
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("only its path is used".into())
    }
}

fn settled(h: &mut H) {
    for _ in 0..600 {
        h.run_steps(1);
        if h.state().ui_state.aside.is_none() {
            return h.run_steps(2);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("it never ended");
}

#[test]
fn a_header_is_put_on_changed_and_taken_off() {
    let mut h = harness("pages-ladder.pdf");
    let count = h.state().tab().doc.as_ref().unwrap().page_count;
    h.state_mut().submit("pagemarks");
    h.run_steps(3);
    assert!(matches!(h.state().ui_state.page_marks.as_ref().unwrap().preview.picture, Ok(Some(_))), "no preview");
    click(&mut h, "Header left");
    typed(&mut h, "Draft ");
    click(&mut h, "Insert");
    click(&mut h, "File name");
    click(&mut h, "Apply");
    assert!(h.state().ui_state.page_marks.is_none(), "{:?}", h.state().ui_state.page_marks.as_ref().unwrap().problem);
    let marks = there(&h, MarkKind::HeaderFooter);
    assert_eq!(marks.len(), 1);
    assert_eq!((marks[0].words[0].as_str(), marks[0].words[4].as_str()), ("Draft <<file>>", "<<page>>"));
    let text = |h: &H, page: usize| {
        words_on(&h.state().tab().doc.as_ref().unwrap().session, page)
    };
    assert!(text(&h, count - 1).contains("Draftpages-ladder.pdf"), "{}", text(&h, count - 1));

    // It is found again, and one is changed, not a second put on top.
    h.state_mut().submit("headerfooter");
    h.run_steps(3);
    assert!(h.query_by_label("Change it").is_some());
    click(&mut h, "Header right");
    typed(&mut h, "B");
    click(&mut h, "Apply");
    let marks = there(&h, MarkKind::HeaderFooter);
    assert_eq!((marks.len(), marks[0].words[2].as_str()), (1, "B"));

    h.state_mut().submit("headerfooter");
    h.run_steps(3);
    click(&mut h, "Take it off");
    assert!(there(&h, MarkKind::HeaderFooter).is_empty());
    h.state_mut().submit("undo");
    h.run_steps(3);
    assert_eq!(there(&h, MarkKind::HeaderFooter).len(), 1);
}

#[test]
fn every_tab_shows_a_preview_and_fits_a_small_window() {
    let mut h = harness("pages-ladder.pdf");
    h.set_size(egui::vec2(900.0, 620.0));
    h.state_mut().submit("pagemarks");
    h.run_steps(4);
    for (on, name) in TABS {
        click(&mut h, name);
        let ask = h.state().ui_state.page_marks.as_ref().expect("open");
        assert_eq!(ask.on, on);
        assert!(ask.problem.is_none() && ask.preview.picture.is_ok(), "{name}: {:?}", ask.preview.picture.as_ref().err());
        for button in ["Apply", "Close"] {
            let at = h.get_by_label(button).rect();
            assert!(at.max.y < 620.0 && at.min.x > 0.0, "{name}: {button} is off the window at {at:?}");
        }
    }
    click(&mut h, "Close");
    assert!(h.state().ui_state.page_marks.is_none());
}

#[test]
fn a_watermark_and_a_picture_behind_the_page_go_on() {
    let dir = folder("art");
    let png = dir.join("dot.png");
    image::RgbaImage::from_pixel(40, 20, image::Rgba([0, 90, 200, 255])).save(&png).unwrap();
    let mut h = harness("pages-ladder.pdf");
    h.state_mut().submit("watermark");
    h.run_steps(3);
    click(&mut h, "Apply");
    assert_eq!(there(&h, MarkKind::Watermark).len(), 1);

    h.state_mut().submit("background");
    h.run_steps(3);
    for path in [png, PathBuf::from(fixture("text-lines.pdf"))] {
        let mut ask = h.state_mut().ui_state.page_marks.take().unwrap();
        h.state_mut().bring(&mut ask, &path, 0).expect("brought");
        h.state_mut().ui_state.page_marks = Some(ask);
        h.run_steps(3);
        let ask = h.state().ui_state.page_marks.as_ref().unwrap();
        assert!(matches!(ask.preview.picture, Ok(Some(_))), "{:?}", ask.preview.picture.as_ref().err());
    }
    click(&mut h, "Apply");
    let marks = there(&h, MarkKind::Background);
    assert_eq!(marks.len(), 1);
    assert!(marks[0].behind);
    // Changed without the picture being asked for again.
    h.state_mut().submit("background");
    h.run_steps(3);
    click(&mut h, "Over the page");
    click(&mut h, "Apply");
    let marks = there(&h, MarkKind::Background);
    assert_eq!((marks.len(), marks[0].behind), (1, false));
}

#[test]
fn pages_are_named_and_the_page_list_shows_it() {
    let mut h = harness("pages-ladder.pdf");
    h.state_mut().submit("pagelabels");
    h.run_steps(3);
    let ask = h.state_mut().ui_state.page_marks.as_mut().unwrap();
    (ask.label_range, ask.label.style) = ("1-3".into(), LabelStyle::SmallRoman);
    h.run_steps(1);
    click(&mut h, "Apply");
    let labels = &h.state().tab().doc.as_ref().unwrap().labels;
    assert_eq!(labels[..3], [Some("i".to_string()), Some("ii".into()), Some("iii".into())]);
    assert_eq!(labels[3], None, "the fourth is still 4");
    assert!(h.query_by_label("ii").is_some(), "not in the page list");
    h.state_mut().submit("undo");
    h.run_steps(3);
    assert!(h.state().tab().doc.as_ref().unwrap().labels.iter().all(Option::is_none));
}

#[test]
fn bates_numbers_go_on_through_several_files() {
    let dir = folder("bates");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (a, b) = (copied(&dir, "text-lines.pdf"), copied(&dir, "pages-ladder.pdf"));
    let before = std::fs::read(&a).unwrap();
    let mut app = PagifyApp::new(None);
    app.open_page_marks(On::Bates);
    let ask = app.ui_state.page_marks.take().unwrap();
    assert!(ask.several, "with nothing open it is for files");
    let mut mark = ask.mark.clone();
    mark.bates.prefix = "HSI".into();
    let files = |app: &PagifyApp| vec![(app.read_from(&a).unwrap(), a.clone()), (app.read_from(&b).unwrap(), b.clone())];
    app.use_face(&mark.face).unwrap();
    mark_files(files(&app), &out, MarkKind::Bates, false, Some((mark.clone(), None))).expect("written");
    let first = Session::open(out.join("text-lines.pdf")).unwrap().page_count().unwrap();
    let session = Session::open(out.join("pages-ladder.pdf")).unwrap();
    let want = mark.bates.at(first).unwrap();
    assert!(words_on(&session, 0).contains(&want), "{want} is not on the second file's first page");
    assert_eq!(std::fs::read(&a).unwrap(), before);
    // Nothing already in the folder is written over.
    mark_files(files(&app), &out, MarkKind::Bates, false, Some((mark, None))).expect("written");
    assert!(out.join("text-lines 2.pdf").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn files_are_dropped_put_in_order_and_combined() {
    let dir = folder("combine");
    copied(&dir, "text-lines.pdf");
    copied(&dir, "pages-ladder.pdf");
    std::fs::write(dir.join("notes.txt"), "not a PDF").unwrap();
    let mut h = harness_from(PagifyApp::new(None));
    h.state_mut().submit("combine");
    h.run_steps(3);
    h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped(dir.clone())));
    h.run_steps(3);
    let titles = |h: &H| h.state().ui_state.combine.as_ref().unwrap().rows.iter().map(|r| r.title.clone()).collect::<Vec<_>>();
    assert_eq!(titles(&h), ["pages-ladder", "text-lines"], "the folder's PDFs, by name");

    // Dragged by its handle, the first goes below the second.
    let handles: Vec<egui::Pos2> = h.get_all_by_label("\u{2261}").map(|n| n.rect().center()).collect();
    h.event(egui::Event::PointerMoved(handles[0]));
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: handles[0], button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run_steps(2);
    for step in 1..=4 {
        h.event(egui::Event::PointerMoved(handles[0].lerp(handles[1], step as f32 / 4.0)));
        h.run_steps(1);
    }
    h.event(egui::Event::PointerButton { pos: handles[1], button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
    assert_eq!(titles(&h), ["text-lines", "pages-ladder"]);

    let dest = dir.join("Binder 1.pdf");
    let ask = h.state().ui_state.combine.clone().unwrap();
    let mut wrong = ask.clone();
    wrong.rows[0].pages = "99".into();
    assert!(h.state().combine_sources(&wrong).is_err());
    let mut some = ask.clone();
    some.rows[1].pages = "2-3".into();
    let first = some.rows[0].count;
    let sources = h.state().combine_sources(&some).expect("sources");
    let to = dest.clone();
    h.state_mut().go_aside("Combining", move || combine_to(sources, &to).map(|()| Outcome::Open(to, String::new())));
    settled(&mut h);
    assert!(h.state().ui_state.combine.is_none());
    let doc = h.state().tab().doc.as_ref().expect("the new file is open");
    assert_eq!(doc.page_count, first + 2);
    let tops: Vec<_> = doc.session.bookmarks().unwrap();
    assert_eq!(tops, [("text-lines".to_string(), 0), ("pages-ladder".to_string(), first)]);
    assert!(h.state().not_one_of(&[dir.join("text-lines.pdf")], &dir.join("text-lines.pdf")).is_err());

    let mut sorted = ask;
    sorted.sort(SortBy::Name);
    assert_eq!(sorted.rows[0].title, "pages-ladder");
    sorted.sort(SortBy::Name);
    assert_eq!(sorted.rows[0].title, "text-lines");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_open_file_is_combined_with_what_is_not_saved() {
    let dir = folder("unsaved");
    let path = copied(&dir, "pages-ladder.pdf");
    let app = PagifyApp::new(Some(&path.to_string_lossy()));
    let count = app.tab().doc.as_ref().unwrap().page_count;
    app.tab().doc.as_ref().unwrap().session.execute(Command::DeletePage { index: 0 }).unwrap();
    assert_eq!(app.pages_in(&path), Ok(count - 1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dates_are_written_each_way() {
    let all: Vec<String> = (0..6).map(|style| written((5, 1, 2027), style)).collect();
    assert_eq!(all, ["05/01/2027", "01/05/2027", "2027-01-05", "05.01.2027", "5 January 2027", "January 5, 2027"]);
    assert!(today().2 >= 2026);
}

#[test]
fn a_file_with_a_password_is_taken_once_it_is_open() {
    let dir = folder("password");
    let path = copied(&dir, "encrypted.pdf");
    let mut app = PagifyApp::new(None);
    assert!(app.pages_in(&path).unwrap_err().contains("Open it in Pagify first"));
    app.open_with(&path.to_string_lossy(), Some("pagify"));
    app.open_combine();
    app.add_to_combine(&[path.clone()]);
    let ask = app.ui_state.combine.take().unwrap();
    assert_eq!(ask.rows.len(), 1, "{:?}", ask.problem);
    let dest = dir.join("out.pdf");
    combine_to(app.combine_sources(&ask).unwrap(), &dest).unwrap();
    assert!(Session::open(&dest).is_ok(), "the new file asks for one too");
    assert!(!app.password_note(&[path]).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
