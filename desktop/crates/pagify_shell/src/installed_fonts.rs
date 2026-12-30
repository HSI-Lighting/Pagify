//! The font files on this machine, wherever its system keeps them.

use std::path::{Path, PathBuf};

/// Every `.ttf` and `.otf` installed. `.ttc` collections are left out: one file of several
/// fonts, and what reads these takes the first for the only one.
pub fn files() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in dirs() {
        gather(&dir, if cfg!(windows) { 0 } else { 8 }, &mut found);
    }
    found
}

/// Windows' own folder and the one for fonts installed "for me only".
#[cfg(windows)]
fn dirs() -> Vec<PathBuf> {
    [("WINDIR", "Fonts"), ("LOCALAPPDATA", "Microsoft/Windows/Fonts")]
        .into_iter()
        .filter_map(|(root, dir)| Some(Path::new(&std::env::var_os(root)?).join(dir)))
        .collect()
}

/// The person's own, then the system's, then the ones Pagify brings: Pagify Sans (Liberation
/// Sans with Arabic letters, as Arial has), Liberation, Carlito and Caladea, as wide letter for letter as Arial, Times New Roman, Courier New, Calibri
/// and Cambria.
#[cfg(not(windows))]
fn dirs() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let home = var("HOME").map(PathBuf::from);
    let mut dirs = Vec::new();
    dirs.extend(var("XDG_DATA_HOME").map(PathBuf::from).or(home.as_ref().map(|h| h.join(".local/share"))).map(|d| d.join("fonts")));
    dirs.extend(home.map(|h| h.join(".fonts")));
    let shared = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(std::env::split_paths(&shared).map(|d| d.join("fonts")));
    // Always looked in, whatever a desktop has set the list to.
    dirs.extend(["/usr/local/share/fonts", "/usr/share/fonts"].map(PathBuf::from));
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("fonts")));
    let vendored = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party/fonts-linux"));
    dirs.extend(beside.filter(|d| d.is_dir()).or(Some(vendored.to_owned())));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

fn gather(dir: &Path, deeper: usize, found: &mut Vec<PathBuf>) {
    let mut inside: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    inside.sort();
    for path in inside {
        let kind = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        if matches!(kind.as_deref(), Some("ttf" | "otf")) {
            found.push(path);
        } else if deeper > 0 && path.is_dir() {
            gather(&path, deeper - 1, found);
        }
    }
}

/// The fonts drawn to the same widths as one that is not here, by [`family`].
fn twins(family: &str) -> &'static [&'static str] {
    match family {
        "helvetica" | "arial" => &["arial", "pagifysans", "liberationsans"],
        "times" | "timesroman" | "timesnewroman" => &["timesnewroman", "liberationserif"],
        "courier" | "couriernew" => &["couriernew", "liberationmono"],
        "calibri" => &["carlito"],
        "cambria" => &["caladea"],
        "arialnarrow" => &["liberationsansnarrow"],
        _ => &[],
    }
}

/// `Arial-BoldMT`, `Arial,Bold` and `Arial Bold` are one: the family, bold, and slanted.
fn family(name: &str) -> (String, bool, bool) {
    let mut plain: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    let mut took = |words: &[&str]| {
        words.iter().fold(false, |any, w| {
            let has = plain.contains(w);
            plain = plain.replace(w, "");
            any | has
        })
    };
    // Left as they are: weights of their own, not a bold.
    let other = ["semibold", "demibold", "extrabold", "ultrabold"].iter().any(|w| name.to_lowercase().replace([' ', '-'], "").contains(w));
    let bold = !other && took(&["bold"]);
    let slanted = took(&["italic", "oblique"]);
    took(&["regular"]);
    let short = plain.strip_suffix("psmt").or(plain.strip_suffix("mt")).unwrap_or(&plain).to_owned();
    (short, bold, slanted)
}

/// The file that is `name`, or is drawn to the same widths. `among` is each font's
/// PostScript name and file.
pub fn like<'a, T>(name: &str, among: impl Iterator<Item = (&'a str, T)>) -> Option<T> {
    let wanted = family(name);
    let families: Vec<&str> = std::iter::once(wanted.0.as_str()).chain(twins(&wanted.0).iter().copied()).collect();
    let rank = |other: &str| {
        let (of, bold, slanted) = family(other);
        ((bold, slanted) == (wanted.1, wanted.2)).then(|| families.iter().position(|f| *f == of)).flatten()
    };
    among.filter_map(|(other, file)| Some((rank(other)?, file))).min_by_key(|(rank, _)| *rank).map(|(_, file)| file)
}

/// What PDFium asks for a font a file names and does not hold.
#[cfg(target_os = "linux")]
pub(crate) fn for_pdfium(name: &str, weight: i32, slanted: bool) -> Option<&'static [u8]> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static READ: Mutex<Option<HashMap<String, Option<&'static [u8]>>>> = Mutex::new(None);

    let (plain, bold, slants) = family(name);
    let wanted = format!("{plain}{}{}", if bold || weight >= 600 { "bold" } else { "" }, if slants || slanted { "italic" } else { "" });
    let mut read = READ.lock().ok()?;
    let read = read.get_or_insert_with(HashMap::new);
    if let Some(known) = read.get(&wanted) {
        return *known;
    }
    let path = like(&wanted, crate::preview::installed_fonts().iter().map(|(name, path)| (name.as_str(), path)));
    // Kept for good: PDFium reads from it whenever it likes.
    let bytes = path.and_then(|p| std::fs::read(p).ok()).map(|b| &*Box::leak(b.into_boxed_slice()));
    read.insert(wanted, bytes);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_that_is_not_here_is_given_the_one_as_wide() {
        let here = ["LiberationSans", "LiberationSans-Bold", "LiberationSerif-BoldItalic", "LiberationMono", "Carlito", "Verdana"];
        let find = |name: &str| like(name, here.iter().map(|n| (*n, *n)));
        for (asked, given) in [
            ("ArialMT", Some("LiberationSans")),
            ("Arial,Bold", Some("LiberationSans-Bold")),
            ("Helvetica-Bold", Some("LiberationSans-Bold")),
            ("TimesNewRomanPS-BoldItalicMT", Some("LiberationSerif-BoldItalic")),
            ("CourierNewPSMT", Some("LiberationMono")),
            ("Calibri", Some("Carlito")),
            ("Calibri-Bold", None),
            ("HelveticaNeue", None),
            ("Verdana", Some("Verdana")),
        ] {
            assert_eq!(find(asked), given, "{asked}");
        }
        // The real one before its twin.
        assert_eq!(like("Helvetica", ["LiberationSans", "ArialMT"].iter().map(|n| (*n, *n))), Some("ArialMT"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_fonts_pagify_brings_are_found() {
        let names = crate::preview::installed_fonts();
        for name in ["PagifySans", "LiberationSerif-Bold", "LiberationMono-Italic", "Carlito", "Caladea-BoldItalic"] {
            assert!(names.contains_key(name), "{name} is not among {}", names.len());
        }
        assert!(for_pdfium("Helvetica", 700, false).is_some());
    }
}
