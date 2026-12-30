//! Printing: what the print window needs from the system, whichever it is.
//!
//! Windows' printers are driven through GDI (`print_windows`), Linux's through CUPS
//! (`print_linux`). Both give the same few functions, and the tests here are run on both.

#[cfg(target_os = "windows")]
#[path = "print_windows.rs"]
mod sys;
#[cfg(target_os = "linux")]
#[path = "print_linux.rs"]
mod sys;

pub use sys::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrinterInfo {
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Portrait,
    Landscape,
}

/// The scale to render a page at for the printer: the wanted `scale`
/// (pixels per point), or less when that would ask the engine for more than
/// its safety ceiling (`MAX_DIMENSION_PX` / `MAX_PIXELS`) allows.
///
/// **Reported from use: "couldn't render page 1 for printing: requested render
/// is too large: 9743x6888 px"** — an A3 sheet at the printer's 600 dpi. The
/// clamp already existed and landed *exactly* on the ceiling, but the engine
/// rounds the pixel counts up, so a request that is exactly at the limit comes
/// out a few pixels over it and is refused. Hence the margin: a little under
/// the ceiling, so what is asked for is what is allowed.
fn render_scale(scale: f32, width_pt: f32, height_pt: f32) -> f32 {
    let max_dim = pdf_core::render::bitmap::MAX_DIMENSION_PX as f32 * 0.99;
    let max_pixels = pdf_core::render::bitmap::MAX_PIXELS as f32 * 0.97;
    scale
        .min(max_dim / width_pt)
        .min(max_dim / height_pt)
        .min((max_pixels / (width_pt * height_pt)).sqrt())
}

/// Held by a test while it prints: jobs sent to the PDF printer side by side can stall.
#[cfg(test)]
pub(crate) static PDF_JOBS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use pagify_shell::print_layout::Options;
    use pagify_shell::Session;

    /// A sheet that is allowed is asked for at a size the engine accepts,
    /// whatever the printer's resolution: the rendered pixel counts (rounded
    /// up, as the engine does) stay inside both of its limits.
    #[test]
    fn a_big_sheet_is_rendered_at_a_size_the_engine_accepts() {
        let max_dim = pdf_core::render::bitmap::MAX_DIMENSION_PX as u64;
        let max_pixels = pdf_core::render::bitmap::MAX_PIXELS;
        // A3 landscape (the reported one), A1, A0, a long roll, and a small
        // page, at 300, 600 and 1200 dpi.
        for (w, h) in [(1190.55, 841.89), (1683.78, 2383.94), (2383.94, 3370.39), (300.0, 20_000.0), (595.0, 842.0)] {
            for dpi in [300.0f32, 600.0, 1200.0] {
                let scale = render_scale(dpi / 72.0, w, h);
                let (pw, ph) = ((w * scale).ceil() as u64, (h * scale).ceil() as u64);
                assert!(pw <= max_dim && ph <= max_dim, "{w}x{h} at {dpi} dpi asks for {pw}x{ph}");
                assert!(pw * ph <= max_pixels, "{w}x{h} at {dpi} dpi asks for {pw}x{ph} = {} pixels", pw * ph);
            }
        }
        // A page that fits is still printed at the printer's own resolution.
        assert_eq!(render_scale(600.0 / 72.0, 595.0, 842.0), 600.0 / 72.0);
    }

    /// The default printer is listed first and flagged — the window opens on it.
    #[test]
    fn the_default_printer_is_listed_first_and_flagged() {
        let printers = list_printers().expect("the spooler answers");
        if printers.is_empty() {
            return; // a machine with no printers has nothing to check
        }
        assert_eq!(printers.iter().filter(|p| p.is_default).count(), 1, "{printers:?}");
        assert!(printers[0].is_default, "{printers:?}");
        let mut names: Vec<_> = printers.iter().map(|p| &p.name).collect();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "a printer listed twice");
    }

    /// Orientation and copies must actually *take*: a wrong `dmFields` bit
    /// makes a driver ignore a setting without a word, so read it back.
    #[test]
    fn orientation_and_copies_survive_the_drivers_own_merge() {
        let Some(printer) = list_printers().ok().and_then(|p| p.into_iter().find(|p| p.name == PDF_PRINTER)) else {
            return; // the PDF printer is a Windows component, but skip rather than fail without it
        };
        let mut setup = PrinterSetup::new(&printer.name).expect("default settings");
        setup.apply(Orientation::Landscape, 1, false).expect("merge landscape");
        assert_eq!(setup.orientation(), Orientation::Landscape);
        let landscape = paper(&setup).expect("paper");
        setup.apply(Orientation::Portrait, 1, false).expect("merge portrait");
        assert_eq!(setup.orientation(), Orientation::Portrait);
        let portrait = paper(&setup).expect("paper");
        // The sheet itself turned, not just a flag.
        assert!(landscape.printable.0 > landscape.printable.1, "{landscape:?}");
        assert!(portrait.printable.0 < portrait.printable.1, "{portrait:?}");
        assert!(portrait.printable.0 <= portrait.physical.0 && portrait.printable.1 <= portrait.physical.1);
    }

    /// A PDF of one page per `(content, field)`: `field` is the rest of a text field's
    /// dictionary, and object 3 is a look for it, a blue box.
    fn pdf_of(pages: &[(&str, &str)]) -> Vec<u8> {
        let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 4 + i * 3)).collect();
        let fields: String = (0..pages.len()).map(|i| format!("{} 0 R ", 6 + i * 3)).collect();
        let look = "0 0 1 rg 0 0 200 40 re f";
        let mut objects = vec![
            format!("<</Type/Catalog/Pages 2 0 R/AcroForm<</Fields[{fields}]>>>>"),
            format!("<</Type/Pages/Kids[{kids}]/Count {}>>", pages.len()),
            format!("<</Type/XObject/Subtype/Form/BBox[0 0 200 40]/Length {}>>stream\n{look}\nendstream", look.len()),
        ];
        for (i, (content, field)) in pages.iter().enumerate() {
            let n = 4 + i * 3;
            objects.push(format!(
                "<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Resources<<>>/Contents {} 0 R/Annots[{} 0 R]>>",
                n + 1,
                n + 2
            ));
            objects.push(format!("<</Length {}>>stream\n{content}\nendstream", content.len()));
            objects.push(format!(
                "<</Type/Annot/Subtype/Widget/FT/Tx/T(f{i})/F 4/P {n} 0 R/Rect[100 400 300 440]{field}>>"
            ));
        }
        let mut out = String::from("%PDF-1.7\n");
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let xref = out.len();
        out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for offset in offsets {
            out += &format!("{offset:010} 00000 n \n");
        }
        out += &format!("trailer<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF", objects.len() + 1);
        out.into_bytes()
    }

    /// **Reported from use: grey walls printed purple and thin lines faint**, because the
    /// page went to the printer as one picture. A drawing now goes as lines and fills,
    /// with its form fields; a field with no look of its own still goes as a picture.
    #[test]
    fn a_drawing_is_printed_as_lines_and_fills_not_as_a_picture() {
        let Some(name) = list_printers().unwrap_or_default().into_iter().map(|p| p.name).find(|n| n == PDF_PRINTER) else {
            eprintln!("skipped: no PDF printer on this machine");
            return;
        };
        let _one_job_at_a_time = PDF_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let drawing = "0.6 g 100 600 200 100 re f 1 0 0 RG 0 w 100 500 m 400 500 l S \
                       0 1 0 RG q 0.1 0 0 0.1 0 0 cm 0 w 1000 4500 m 4000 4500 l S Q";
        let dir = std::env::temp_dir().join(format!("pagify-print-colours-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let (input, output) = (dir.join("in.pdf"), dir.join("out.pdf"));
        std::fs::write(&input, pdf_of(&[(drawing, "/AP<</N 3 0 R>>"), (drawing, "/V(typed)/DA(/Helv 12 Tf 0 g)")])).expect("write");
        let _ = std::fs::remove_file(&output);

        let session = Session::open(&input).expect("open");
        let mut setup = PrinterSetup::new(&name).expect("settings");
        setup.apply(Orientation::Portrait, 1, false).expect("portrait");
        print(&setup, &session, "colours", &[0, 1], &Options::default(), Some(&output)).expect("the job");

        // The spooler finishes the file after `EndDoc` returns.
        let printed = (0..100)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(300));
                Session::open(&output).ok()
            })
            .expect("the PDF printer wrote nothing");

        assert_eq!(printed.images_on(0).expect("images").len(), 0, "the drawing went as a picture");
        if cfg!(windows) {
            assert_ne!(printed.images_on(1).expect("images").len(), 0, "a field with no look must go as a picture");
        } else {
            // What is on the sheet is a form there, and only what is not in one is listed.
            let sheet = printed.render_page(1, 2.0).expect("render");
            let ink = sheet.pixels.chunks_exact(4).filter(|p| p[..3].iter().all(|c| *c < 60)).count();
            assert!(ink > 100, "the answer in a field with no look is not on paper: {ink}");
        }

        let raster = printed.render_page(0, 2.0).expect("render");
        let count = |want: [u8; 3]| {
            raster.pixels.chunks_exact(4).filter(|p| (0..3).all(|c| p[c].abs_diff(want[c]) <= 2)).count()
        };
        // The box is 200 x 100 points and the field 200 x 40, both near this scale on paper.
        assert!(count([153, 153, 153]) > 50_000, "the grey is not the grey it was");
        assert!(count([0, 0, 255]) > 20_000, "the form field did not print");

        // Lines with no width of their own, each 300 points (2500 dots) long.
        let sharp = printed.render_page(0, 600.0 / 72.0).expect("render at the printer's dots");
        // A line that starts part way into a dot counts for that part of it.
        let dots = |full: usize, none: usize| {
            let inked = sharp.pixels.chunks_exact(4).filter(|p| p[full] > 240 && p[2] == p[none]);
            inked.map(|p| f32::from(255 - p[none]) / 255.0).sum::<f32>()
        };
        for (line, full, none) in [("plain", 0, 1), ("scaled", 1, 0)] {
            let thick = dots(full, none) / 2500.0;
            assert!((1.8..4.5).contains(&thick), "the {line} hairline is {thick} dots thick on paper");
        }
        drop(printed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
