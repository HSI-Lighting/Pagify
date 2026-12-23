//! Pages written out as files: split into PDFs, as pictures, as a web page, as
//! plain text, as a Word, Excel or PowerPoint file.
//!
//! Every one of them works on a copy of the document in memory, on a thread of its
//! own, so a long one neither holds the window up nor meets an edit half way.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

use pagify_shell::office::{self, For};
use pagify_shell::Session;
use pdf_core::document::Picture;

use crate::PagifyApp;

/// An export under way.
pub(crate) struct Exporting {
    done: mpsc::Receiver<Result<String, String>>,
    progress: Arc<Progress>,
    total: usize,
}

#[derive(Default)]
pub(crate) struct Progress {
    at: AtomicUsize,
    stop: AtomicBool,
}

impl Progress {
    /// One more step begun; an error once the person has said stop.
    fn step(&self) -> Result<(), String> {
        self.at.fetch_add(1, Ordering::Relaxed);
        if self.stop.load(Ordering::Relaxed) { Err("stopped. What was written so far is still there.".into()) } else { Ok(()) }
    }
}

/// What to write. Pages count from 0.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Export {
    /// Each part's pages and what its file is called after the document's name.
    Split(Vec<(String, Vec<usize>)>),
    ToImage { pages: Vec<usize>, dpi: u32, jpeg: bool },
    Images { pages: Vec<usize>, smallest: u32 },
    Html(Vec<usize>),
    Text(Vec<usize>),
    /// `read` is whether the words of a scan are read off its picture.
    Office { pages: Vec<usize>, to: For, read: bool },
}

impl Export {
    /// Whether it writes many files into a folder rather than one file.
    pub(crate) fn wants_folder(&self) -> bool {
        !matches!(self, Export::Html(_) | Export::Text(_) | Export::Office { .. })
    }

    fn steps(&self) -> usize {
        match self {
            Export::Split(parts) => parts.len(),
            Export::ToImage { pages, .. } | Export::Images { pages, .. } | Export::Office { pages, .. } | Export::Html(pages) | Export::Text(pages) => pages.len(),
        }
    }
}

/// A copy of a tab's document, with the shapes drawn since the last save, which
/// are not in the document yet.
pub(crate) fn copy_as_drawn(tab: &crate::DocTab) -> Result<Session, String> {
    let copy = tab.doc.as_ref().ok_or("nothing open.")?.session.copy().map_err(|e| e.to_string())?;
    for page in tab.markup.marked_pages() {
        if let Some(layer) = tab.markup.existing(page) {
            copy.commit_markup(page, layer, crate::MARKUP_INK, 1.5).map_err(|e| e.to_string())?;
        }
    }
    Ok(copy)
}

impl PagifyApp {
    /// Write `what` to `dest` — a folder or a file, see [`Export::wants_folder`].
    pub(crate) fn start_export(&mut self, what: Export, dest: PathBuf) -> Result<(), String> {
        if self.tab().panels.exporting.is_some() {
            return Err("an export is still being written.".into());
        }
        if self.is_open_document(&dest) {
            return Err("that is the document you have open — name another file.".into());
        }
        let session = self.tab().doc.as_ref().map(|d| d.session.clone()).ok_or("nothing open.")?;
        // The person should not think a password went along with the pages.
        let bare = if session.permissions().is_some() { " What was written has no password on it." } else { "" };
        let mut copy = copy_as_drawn(self.tab())?;
        if matches!(what, Export::Office { .. } | Export::Html(_) | Export::Text(_)) {
            copy = copy.copy_with_answers().map_err(|e| e.to_string())?;
        }
        let (tx, done) = mpsc::channel();
        let progress = Arc::new(Progress::default());
        let total = what.steps();
        let watched = progress.clone();
        std::thread::spawn(move || {
            let _ = tx.send(write(&copy, &what, &dest, &watched).map(|said| said + bare));
        });
        self.tab_mut().panels.exporting = Some(Exporting { done, progress, total });
        Ok(())
    }

    /// How far an export has got, with a Stop, and what came of it.
    pub(crate) fn draw_exporting(&mut self, ctx: &egui::Context) {
        let Some(running) = &self.tab().panels.exporting else { return };
        let outcome = match running.done.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                let (at, total) = (running.progress.at.load(Ordering::Relaxed).min(running.total), running.total);
                egui::Window::new("Exporting").id(self.panel_id("exporting")).collapsible(false).resizable(false).show(ctx, |ui| {
                    ui.add(egui::ProgressBar::new(at as f32 / total.max(1) as f32).text(format!("{at} of {total}")).desired_width(260.0));
                    if ui.button("Stop").clicked() {
                        running.progress.stop.store(true, Ordering::Relaxed);
                    }
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Disconnected) => Err("the export ended without finishing.".into()),
        };
        self.tab_mut().panels.exporting = None;
        match outcome {
            Ok(said) => self.say_info(said),
            Err(why) => self.say_error(format!("export: {why}")),
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_for_export(&mut self) {
        let ctx = egui::Context::default();
        for _ in 0..1200 {
            if self.tab().panels.exporting.is_none() {
                return;
            }
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| self.draw_exporting(&ui.ctx().clone()));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the export did not finish");
    }
}

/// `name.ext` in `folder`, numbered when there is one: an export never writes over
/// a file that is already there.
fn free_path(folder: &Path, name: &str, ext: &str) -> PathBuf {
    // What Windows will not have in a name; a bookmark's title can hold any of it.
    let name: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).take(120).collect();
    let name = name.trim().trim_end_matches('.');
    let mut path = folder.join(format!("{name}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = folder.join(format!("{name} ({n}).{ext}"));
        n += 1;
    }
    path
}

fn count(n: usize, thing: &str) -> String {
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

fn write(session: &Session, what: &Export, dest: &Path, progress: &Progress) -> Result<String, String> {
    let stem = session.path().file_stem().map_or("document".into(), |s| s.to_string_lossy().into_owned());
    let say = |e: std::io::Error| e.to_string();
    match what {
        Export::Split(parts) => {
            for (name, pages) in parts {
                progress.step()?;
                session.extract_to(pages, &free_path(dest, &format!("{stem} {name}"), "pdf")).map_err(|e| e.to_string())?;
            }
            Ok(format!("split into {} in {}.", count(parts.len(), "file"), dest.display()))
        }
        Export::ToImage { pages, dpi, jpeg } => {
            for &page in pages {
                progress.step()?;
                let bytes = picture_of(session, page, *dpi as f32 / 72.0, jpeg.then_some(90))?;
                let ext = if *jpeg { "jpg" } else { "png" };
                std::fs::write(free_path(dest, &format!("{stem} page {}", page + 1), ext), bytes).map_err(say)?;
            }
            Ok(format!("{} written as pictures to {}.", count(pages.len(), "page"), dest.display()))
        }
        Export::Images { pages, smallest } => {
            // The same logo on every page is one picture.
            let mut seen = std::collections::HashSet::new();
            for &page in pages {
                progress.step()?;
                for picture in session.pictures_on(page, *smallest).map_err(|e| e.to_string())? {
                    let (bytes, ext) = match picture {
                        Picture::Jpeg(bytes) => (bytes, "jpg"),
                        Picture::Pixels { rgba, width, height } => (encode(&rgba, width, height, None)?, "png"),
                    };
                    use std::hash::{Hash, Hasher};
                    let mut hash = std::hash::DefaultHasher::new();
                    bytes.hash(&mut hash);
                    if seen.insert((hash.finish(), bytes.len())) {
                        let name = format!("{stem} page {} picture {}", page + 1, seen.len());
                        std::fs::write(free_path(dest, &name, ext), bytes).map_err(say)?;
                    }
                }
            }
            if seen.is_empty() {
                return Err("there are no pictures that size on those pages.".into());
            }
            Ok(format!("{} written to {}.", count(seen.len(), "picture"), dest.display()))
        }
        Export::Html(pages) => {
            let mut out = format!(
                "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n<style>\n\
                 body {{ margin: 0; background: #ddd; }}\n\
                 svg {{ display: block; margin: 16px auto; max-width: 100%; height: auto; background: #fff; }}\n\
                 text {{ fill: transparent; white-space: pre; font-family: sans-serif; }}\n\
                 </style>\n</head>\n<body>\n",
                escaped(&stem)
            );
            for &page in pages {
                progress.step()?;
                out.push_str(&page_as_svg(session, page)?);
            }
            out.push_str("</body>\n</html>\n");
            std::fs::write(dest, out).map_err(say)?;
            Ok(format!("{} written to {}.", count(pages.len(), "page"), dest.display()))
        }
        Export::Text(pages) => {
            let mut out = Vec::new();
            for &page in pages {
                progress.step()?;
                out.push(session.characters(page).map_err(|e| e.to_string())?.text());
            }
            if out.iter().all(|page| page.trim().is_empty()) {
                return Err("there is no text on those pages. If they are scans, Extract Text reads them first.".into());
            }
            let text = out.join("\n\n").replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
            std::fs::write(dest, text).map_err(say)?;
            Ok(format!("the text of {} written to {}.", count(pages.len(), "page"), dest.display()))
        }
        Export::Office { pages, to, read } => {
            let mut unread = None;
            let mut reader = None;
            let mut scanned = |page: usize| {
                if !read || matches!(to, For::Slides | For::WordAsPage) || !session.raw_characters(page).ok()?.text.trim().is_empty() {
                    return None;
                }
                let words = reader.get_or_insert_with(PagifyApp::load_recogniser).as_deref().map_err(Clone::clone).and_then(|r| {
                    session
                        .recognise_page_until(page, r, &pdf_core::ocr::pipeline::Options::default(), &|| progress.stop.load(Ordering::Relaxed))
                        .map_err(|e| e.to_string())
                });
                match words {
                    // A few words are the lettering in a picture, which is worth more as it is.
                    Ok(reading) => (reading.words.len() > 5).then_some(reading.words),
                    Err(why) => {
                        unread.get_or_insert((page + 1, why));
                        None
                    }
                }
            };
            let bytes = office::write(session, pages, *to, &mut scanned, &mut || progress.step())?;
            if progress.stop.load(Ordering::Relaxed) {
                return Err("stopped. Nothing was written.".into());
            }
            std::fs::write(dest, bytes).map_err(|e| match e.raw_os_error() {
                Some(32) => "that file is open in another program. Close it there, or choose another name.".to_string(),
                _ => e.to_string(),
            })?;
            let left = unread.map_or(String::new(), |(page, why)| format!(" The words in the scan on page {page} could not be read: {why}"));
            Ok(format!("{} written to {}.{left}", count(pages.len(), "page"), dest.display()))
        }
    }
}

/// A page drawn at `scale`, as a PNG, or as a JPEG of that quality.
fn picture_of(session: &Session, page: usize, scale: f32, jpeg: Option<u8>) -> Result<Vec<u8>, String> {
    let size = session.page_sizes().map_err(|e| e.to_string())?.get(page).copied().ok_or("no such page")?;
    // ponytail: a sheet past this is refused, not drawn in strips. 400 million dots
    // is A0 at 400 dpi, 1.6 GB while it is being written.
    if f64::from(size.width_pt * scale) * f64::from(size.height_pt * scale) > 400e6 {
        return Err(format!("page {} is too large a sheet for that resolution — choose a lower one.", page + 1));
    }
    let raster = session.render_page(page, scale).map_err(|e| e.to_string())?;
    encode(&raster.pixels, raster.width, raster.height, jpeg)
}

fn encode(rgba: &[u8], width: u32, height: u32, jpeg: Option<u8>) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    match jpeg {
        Some(quality) => {
            let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).write_image(
                &rgb,
                width,
                height,
                image::ExtendedColorType::Rgb8,
            )
        }
        None => image::codecs::png::PngEncoder::new(&mut out).write_image(rgba, width, height, image::ExtendedColorType::Rgba8),
    }
    .map_err(|e| e.to_string())?;
    Ok(out)
}

fn escaped(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '"' => "&quot;".into(),
            c => c.to_string(),
        })
        .collect()
}

/// A page as it looks, with its words over it unseen, to be selected and searched.
// ponytail: words that run up the sheet are laid across it; turn them when asked.
fn page_as_svg(session: &Session, page: usize) -> Result<String, String> {
    use base64::Engine;
    let size = session.page_sizes().map_err(|e| e.to_string())?.get(page).copied().ok_or("no such page")?;
    let (w, h) = (size.width_pt, size.height_pt);
    // Twice the size, for a sharp screen; less for a sheet too big for it.
    let scale = (4000.0 / w.max(h)).min(2.0);
    let picture = base64::engine::general_purpose::STANDARD.encode(picture_of(session, page, scale, Some(85))?);
    let mut out = format!(
        "<svg width=\"{}\" viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"Page {}\">\n\
         <image width=\"{w}\" height=\"{h}\" href=\"data:image/jpeg;base64,{picture}\"/>\n",
        w * 96.0 / 72.0,
        page + 1
    );
    for run in session.text_runs(page).map_err(|e| e.to_string())? {
        let width = run.rect.right - run.rect.left;
        if run.text.trim().is_empty() || width <= 0.0 {
            continue;
        }
        out.push_str(&format!(
            "<text x=\"{:.2}\" y=\"{:.2}\" font-size=\"{:.2}\" textLength=\"{width:.2}\" lengthAdjust=\"spacingAndGlyphs\">{}</text>\n",
            run.rect.left,
            run.origin.y,
            run.size.max(1.0),
            escaped(&run.text)
        ));
    }
    out.push_str("</svg>\n");
    Ok(out)
}
