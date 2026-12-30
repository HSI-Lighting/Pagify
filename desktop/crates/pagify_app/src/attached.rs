//! Files kept in a document, behind a paper clip on the page: attaching one, and
//! opening it or saving it out again.

use crate::{AppPoint, PagifyApp};
use pdf_core::command::Command;
use pdf_core::document::{Annotation, CommentKind, Point};
use std::path::{Path, PathBuf};

/// The most one file may be. It is held in memory whole, with the document.
const BIGGEST: u64 = 200 * 1024 * 1024;

/// An attached file that was double-clicked, waiting for what to do with it.
#[derive(Debug, Clone)]
pub(crate) struct AttachedAsk {
    page: usize,
    mark: Annotation,
    pub(crate) name: String,
}

/// Its last part alone, without what Windows reads as another place or another stream.
pub(crate) fn plain_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let kept: String = last.chars().map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    // Dots and spaces at the end go unsaid by Windows, so what is checked is what opens.
    let kept = kept.trim().trim_end_matches(['.', ' ']);
    if kept.is_empty() { "attachment".into() } else { kept.into() }
}

/// Whether opening a file of this name would run it. Those can only be saved.
pub(crate) fn is_program(name: &str) -> bool {
    let Some(ending) = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()) else {
        // Nothing says what it is.
        return true;
    };
    #[cfg(windows)]
    {
        let wide = windows::core::HSTRING::from(format!(".{ending}"));
        // Safety: it reads a string that lives past the call.
        if unsafe { windows::Win32::UI::Shell::AssocIsDangerous(&wide) }.as_bool() {
            return true;
        }
    }
    // What a Linux desktop runs, or offers to install.
    if cfg!(target_os = "linux")
        && ["desktop", "sh", "bash", "zsh", "csh", "ksh", "fish", "run", "bin", "out", "elf", "appimage", "deb", "rpm", "snap", "flatpak", "flatpakref", "flatpakrepo", "pl", "rb", "php", "tcl", "so", "ko"]
            .contains(&ending.as_str())
    {
        return true;
    }
    // What Windows does not count: scripts, and discs that open as folders.
    ["exe", "com", "scr", "bat", "cmd", "msi", "ps1", "vbs", "js", "jse", "wsf", "hta", "lnk", "url", "reg", "jar", "py", "pyw", "iso", "img", "vhd", "vhdx", "dll", "cpl", "chm", "library-ms", "search-ms", "settingcontent-ms", "appref-ms", "application"]
        .contains(&ending.as_str())
}

impl PagifyApp {
    /// The File tool's click: ask which file, and keep it there.
    pub(crate) fn attach_at(&mut self, page: usize, at: AppPoint) -> Result<String, String> {
        let Some(path) = rfd::FileDialog::new().set_title("Attach a file").pick_file() else {
            return Ok("nothing was attached.".into());
        };
        self.attach_path(page, at, &path)
    }

    pub(crate) fn attach_path(&mut self, page: usize, at: AppPoint, path: &Path) -> Result<String, String> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or("that is not a file.")?;
        let failed = |e: std::io::Error| format!("{name} could not be read: {e}");
        if std::fs::metadata(path).map_err(failed)?.len() > BIGGEST {
            return Err(format!("{name} is over 200 MB, which is too big to keep in a PDF."));
        }
        let data = std::fs::read(path).map_err(failed)?;
        let doc = self.tab_mut().doc.as_mut().ok_or("nothing open.")?;
        let at = Point { x: at.x as f32, y: at.y as f32 };
        doc.session.execute(Command::AttachFile { page_index: page, at, name: name.clone(), data }).map_err(|e| e.to_string())?;
        doc.rendered_is_stale();
        Ok(format!("{name} attached — double-click it to open it, `undo` takes it off."))
    }

    /// Ask what to do with the file behind `mark`.
    pub(crate) fn ask_attached(&mut self, page: usize, mark: Annotation) -> Result<String, String> {
        let Annotation::Comment { what: CommentKind::File, look, text, .. } = &mark else { return Err("that is not a file.".into()) };
        let name = plain_name(if look.is_empty() { text } else { look });
        let said = format!("{name} is kept in this document.");
        self.tab_mut().panels.attached = Some(AttachedAsk { page, mark, name });
        Ok(said)
    }

    /// Write the file out: to `to`, or to a folder of its own to be opened from.
    pub(crate) fn write_attached(&self, ask: &AttachedAsk, to: Option<PathBuf>) -> Result<PathBuf, String> {
        let index = self.index_of(ask.page, &ask.mark)?;
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        let (_, data) = doc.session.attached_file(ask.page, index).map_err(|e| e.to_string())?;
        let path = match to {
            Some(path) => path,
            None => {
                let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
                let folder = std::env::temp_dir().join("Pagify attachments").join(format!("{since:x}"));
                std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                folder.join(&ask.name)
            }
        };
        std::fs::write(&path, data).map_err(|e| format!("{} could not be written: {e}", ask.name))?;
        // As a browser marks what it downloads, so Windows and Office are as careful
        // with it. Not on a disk that cannot hold the mark.
        #[cfg(windows)]
        {
            let mut mark = path.clone().into_os_string();
            mark.push(":Zone.Identifier");
            let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
        }
        Ok(path)
    }

    pub(crate) fn draw_attached(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.tab_mut().panels.attached.take() else { return };
        let mut open = true;
        let (mut run, mut save, mut close) = (false, false, false);
        let program = is_program(&ask.name);
        egui::Window::new("Attached file")
            .id(self.panel_id("attached-window"))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_pos(egui::pos2(170.0, 190.0))
            .show(ctx, |ui| {
                ui.set_width(320.0);
                ui.strong(&ask.name);
                ui.add_space(4.0);
                ui.label(if program {
                    "This could be a program, so Pagify does not open it. You can save it."
                } else {
                    "A file inside a PDF can be harmful. Open it only if you trust who sent this document."
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    run = !program && ui.button("Open").clicked();
                    save = ui.button("Save As…").clicked();
                    close = ui.button("Cancel").clicked();
                });
            });
        if !open || close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        let done = if run {
            self.write_attached(&ask, None).and_then(|path| open_with_its_program(&path)).map(|()| format!("{} opened.", ask.name))
        } else if save {
            match rfd::FileDialog::new().set_title("Save the attached file").set_file_name(&ask.name).save_file() {
                Some(to) => self.write_attached(&ask, Some(to)).map(|path| format!("saved as {}.", path.display())),
                None => Ok("nothing was saved.".into()),
            }
        } else {
            self.tab_mut().panels.attached = Some(ask);
            return;
        };
        match done {
            Ok(said) => self.say_info(said),
            Err(e) => self.say_error(e),
        }
    }
}

#[cfg(windows)]
fn open_with_its_program(path: &Path) -> Result<(), String> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let file = HSTRING::from(path.as_os_str());
    // Safety: every string lives past the call.
    let answer = unsafe { ShellExecuteW(None, w!("open"), &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // Up to 32 is a reason it did not.
    if answer.0 as usize > 32 { Ok(()) } else { Err("Windows has no program that opens it. Save it instead.".into()) }
}

#[cfg(not(windows))]
fn open_with_its_program(path: &Path) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let none = || "This computer has no program that opens it. Save it instead.".to_owned();
    let mut asked = std::process::Command::new(opener).arg(path).spawn().map_err(|_| none())?;
    // It says so at once when there is none. Some stay until the program they start is closed.
    for _ in 0..20 {
        if let Ok(Some(done)) = asked.try_wait() {
            return if done.success() { Ok(()) } else { Err(none()) };
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::thread::spawn(move || asked.wait());
    Ok(())
}
