//! Pictures, text and Office files made into PDFs.

use super::ui_tests::{fixture, harness_60fps};
use super::*;
use crate::from_files::{picture_pdf, words};
use pagify_shell::Session;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pagify-from-files-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Waits for the work that went aside.
fn finish(h: &mut egui_kittest::Harness<'static, PagifyApp>) {
    for _ in 0..2_000 {
        h.run_steps(1);
        if h.state().ui_state.aside.is_none() {
            return h.run_steps(3);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("it never finished");
}

fn said(h: &egui_kittest::Harness<'static, PagifyApp>) -> String {
    h.state().cmd.history().iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n")
}

/// The middle of the page of `pdf`, as drawn.
fn middle(pdf: &std::path::Path) -> [u8; 3] {
    let raster = Session::open(pdf).unwrap().render_page(0, 1.0).unwrap();
    let at = ((raster.height / 2 * raster.width + raster.width / 2) * 4) as usize;
    [raster.pixels[at], raster.pixels[at + 1], raster.pixels[at + 2]]
}

#[test]
fn pictures_and_text_each_become_a_pdf_beside_them() {
    let dir = folder("both");
    let red = image::RgbImage::from_pixel(200, 100, image::Rgb([200, 30, 30]));
    for name in ["a.jpg", "b.png", "c.bmp", "d.tiff", "e.gif"] {
        red.save(dir.join(name)).unwrap();
    }
    // See-through is paper.
    image::RgbaImage::from_pixel(50, 50, image::Rgba([0, 0, 0, 0])).save(dir.join("clear.png")).unwrap();
    std::fs::write(dir.join("notes.txt"), "first line\r\n\r\nthird line").unwrap();
    std::fs::write(dir.join("notes.pdf"), "something of the person's").unwrap();
    let mut h = harness_60fps(&fixture("single-page.pdf"), false);
    let files = ["a.jpg", "b.png", "c.bmp", "d.tiff", "e.gif", "clear.png", "notes.txt", "gone.png"].map(|n| dir.join(n)).to_vec();
    h.state_mut().make_pdfs(files);
    finish(&mut h);
    for name in ["a", "b", "c", "d", "e"] {
        let got = middle(&dir.join(format!("{name}.pdf")));
        assert!(got[0].abs_diff(200) < 6 && got[1].abs_diff(30) < 8 && got[2].abs_diff(30) < 8, "{name}: {got:?}");
    }
    assert_eq!(middle(&dir.join("clear.pdf")), [255, 255, 255]);
    assert_eq!(std::fs::read(dir.join("notes.pdf")).unwrap(), b"something of the person's", "written over");
    let runs = Session::open(&dir.join("notes (2).pdf")).unwrap().page_text_snapshot(0).unwrap().runs;
    let text: String = runs.iter().map(|r| r.text.as_str()).collect();
    assert!(text.contains("first line") && text.contains("third line"), "{text}");
    assert_eq!(h.state().tabs.len(), 8, "the seven made are open: {}", said(&h));
    assert!(said(&h).contains("gone.png could not be read"), "{}", said(&h));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_jpeg_goes_in_as_it_is_on_a_page_no_longer_than_a_sheet() {
    let dir = folder("jpeg");
    let from = dir.join("photo.jpg");
    image::RgbImage::from_fn(3000, 2000, |x, y| image::Rgb([x as u8, y as u8, (x ^ y) as u8])).save(&from).unwrap();
    let (pdf, note) = picture_pdf(&from).unwrap();
    let jpeg = std::fs::read(&from).unwrap();
    assert!(note.is_empty() && pdf.windows(jpeg.len()).any(|w| w == jpeg));
    std::fs::write(dir.join("photo.pdf"), pdf).unwrap();
    let size = Session::open(&dir.join("photo.pdf")).unwrap().page_sizes().unwrap()[0];
    assert!((size.width_pt - 842.0).abs() < 1.0 && (size.height_pt - 561.3).abs() < 1.0, "{size:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_text_file_is_read_however_it_was_saved() {
    assert_eq!(words("caf\u{e9}".as_bytes()), "caf\u{e9}");
    assert_eq!(words(b"\xEF\xBB\xBFcaf\xC3\xA9"), "caf\u{e9}");
    assert_eq!(words(b"\xFF\xFEc\0a\0f\0\xE9\0"), "caf\u{e9}");
    assert_eq!(words(b"caf\xE9"), "caf\u{e9}");
}

/// Needs Word, Excel and PowerPoint: `PAGIFY_OFFICE` is a folder with one of each.
#[test]
#[ignore]
fn office_files_become_pdfs() {
    let dir = PathBuf::from(std::env::var("PAGIFY_OFFICE").unwrap());
    let files = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e != "pdf")).collect::<Vec<_>>();
    let mut h = harness_60fps(&fixture("single-page.pdf"), false);
    let n = files.len();
    h.state_mut().make_pdfs(files);
    finish(&mut h);
    println!("{}", said(&h));
    assert_eq!(h.state().tabs.len(), n + 1);
}
