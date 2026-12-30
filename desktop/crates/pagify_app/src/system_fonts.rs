//! Fonts installed on this machine, for the text-edit font picker.
//!
//! A plain filesystem scan of the font directories plus this crate's
//! own name-table read (`pdf_core::pdf::embed::face_name`) — the same reader
//! already trusted for the bundled/`outlinedfont add`-ed fonts, so a system
//! font and a manually-added one are found and embedded identically once
//! picked. No GDI/DirectWrite: those fonts are just files on disk.
//!
//! `.ttc` collections are skipped — `face_name` parses index 0 of whatever it
//! is given, and a collection's header at that offset is not a single font,
//! so it quietly finds no name and the file is left out. Worth widening if a
//! wanted font turns out to live only in one.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct SystemFont {
    pub name: String,
    pub path: PathBuf,
}

/// Every `.ttf`/`.otf` installed, named by its own PostScript or full name and
/// deduplicated by that name (the same face often exists in more than one
/// directory, or under more than one file).
///
/// A slow, one-time scan — reads and parses every font file it finds, which
/// on a few hundred installed fonts is a real, multi-second cost. Call it
/// once and cache the result; nothing here is fit to run per frame.
pub fn list() -> Vec<SystemFont> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in pagify_shell::installed_fonts::files() {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Some(name) = pdf_core::pdf::embed::face_name(&bytes) else { continue };
        if seen.insert(name.clone()) {
            found.push(SystemFont { name, path });
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The file of the font `name`. Where Windows' own fonts are not to be had, the one
/// drawn to the same widths will do.
pub fn file_of<'a>(fonts: &'a [SystemFont], name: &str) -> Option<&'a std::path::Path> {
    let itself = fonts.iter().find(|f| f.name == name).map(|f| f.path.as_path());
    if cfg!(windows) {
        return itself;
    }
    itself.or_else(|| pagify_shell::installed_fonts::like(name, fonts.iter().map(|f| (f.name.as_str(), f.path.as_path()))))
}
