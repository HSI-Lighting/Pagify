//! Linux's half of [`super`]: the CUPS queues, the options their printer descriptions
//! (PPD) offer, and the PDF a job is sent as. The library is opened when it is first
//! asked for, so Pagify starts on a machine that has no printing at all.
//!
//! There is always one more printer, [`PDF_PRINTER`]: Windows brings one, Linux does not.

use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pagify_shell::print_layout::{self, Options, Paper};
use pagify_shell::Session;
use pdf_core::pdf::print::{Side, Stock};

use super::{render_scale, Orientation, PrinterInfo};

/// The printer that makes a PDF.
pub const PDF_PRINTER: &str = "Print to PDF";

/// The same least width the Windows printing uses, in points.
const THINNEST_PRINTED_LINE_PT: f64 = 0.25;

#[repr(C)]
struct CupsOption {
    name: *mut c_char,
    value: *mut c_char,
}

#[repr(C)]
struct CupsDest {
    name: *mut c_char,
    instance: *mut c_char,
    is_default: c_int,
    num_options: c_int,
    options: *mut CupsOption,
}

type Http = *mut c_void;

/// The few calls used of `libcups.so.2`. Each `Http` is null: the system's own server.
struct Cups {
    get_dests: unsafe extern "C" fn(Http, *mut *mut CupsDest) -> c_int,
    free_dests: unsafe extern "C" fn(c_int, *mut CupsDest),
    copy_info: unsafe extern "C" fn(Http, *mut CupsDest) -> *mut c_void,
    free_info: unsafe extern "C" fn(*mut c_void),
    get_ppd: unsafe extern "C" fn(Http, *const c_char) -> *const c_char,
    print_file: unsafe extern "C" fn(Http, *const c_char, *const c_char, *const c_char, c_int, *mut CupsOption) -> c_int,
    last_error: unsafe extern "C" fn() -> *const c_char,
}

fn cups() -> Option<&'static Cups> {
    static CUPS: OnceLock<Option<Cups>> = OnceLock::new();
    CUPS.get_or_init(|| unsafe {
        // Safety: the signatures are the ones `cups/cups.h` gives for this library's version 2.
        // It is never closed.
        let lib: &'static libloading::Library = Box::leak(Box::new(libloading::Library::new("libcups.so.2").ok()?));
        Some(Cups {
            get_dests: *lib.get(b"cupsGetDests2\0").ok()?,
            free_dests: *lib.get(b"cupsFreeDests\0").ok()?,
            copy_info: *lib.get(b"cupsCopyDestInfo\0").ok()?,
            free_info: *lib.get(b"cupsFreeDestInfo\0").ok()?,
            get_ppd: *lib.get(b"cupsGetPPD2\0").ok()?,
            print_file: *lib.get(b"cupsPrintFile2\0").ok()?,
            last_error: *lib.get(b"cupsLastErrorString\0").ok()?,
        })
    })
    .as_ref()
}

impl Cups {
    fn problem(&self) -> String {
        unsafe { text((self.last_error)()) }.unwrap_or_else(|| "no reason given".into())
    }

    /// Run `f` over every queue, saved instances ("Canon/draft") included.
    fn with_dests<T>(&self, f: impl FnOnce(&mut [CupsDest]) -> T) -> T {
        unsafe {
            let mut dests = std::ptr::null_mut();
            let count = (self.get_dests)(std::ptr::null_mut(), &mut dests);
            let given = if dests.is_null() || count <= 0 {
                f(&mut [])
            } else {
                f(std::slice::from_raw_parts_mut(dests, count as usize))
            };
            (self.free_dests)(count, dests);
            given
        }
    }

    /// The description of a queue, as text. One seen on the network and never set up has
    /// none until it is asked what it can do.
    fn description(&self, dest: &mut CupsDest) -> Option<String> {
        let name = dest.name;
        let read = || unsafe {
            let path = PathBuf::from(text((self.get_ppd)(std::ptr::null_mut(), name))?);
            let read = std::fs::read(&path).ok();
            // CUPS makes a copy, or a link to its own, for the caller to delete.
            let _ = std::fs::remove_file(&path);
            Some(String::from_utf8_lossy(&read?).into_owned())
        };
        if let Some(found) = read() {
            return Some(found);
        }
        unsafe {
            let info = (self.copy_info)(std::ptr::null_mut(), dest);
            if info.is_null() {
                return None;
            }
            (self.free_info)(info);
        }
        read()
    }
}

unsafe fn text(from: *const c_char) -> Option<String> {
    (!from.is_null()).then(|| CStr::from_ptr(from).to_string_lossy().into_owned())
}

impl CupsDest {
    fn called(&self) -> String {
        let name = unsafe { text(self.name) }.unwrap_or_default();
        match unsafe { text(self.instance) } {
            Some(instance) => format!("{name}/{instance}"),
            None => name,
        }
    }

    fn options(&self) -> Vec<(String, String)> {
        if self.options.is_null() || self.num_options <= 0 {
            return Vec::new();
        }
        let all = unsafe { std::slice::from_raw_parts(self.options, self.num_options as usize) };
        all.iter().filter_map(|o| unsafe { Some((text(o.name)?, text(o.value)?)) }).collect()
    }
}

/// Every printer this person can print to, the default first and flagged.
pub fn list_printers() -> Result<Vec<PrinterInfo>, String> {
    let mut out: Vec<PrinterInfo> = cups().map_or(Vec::new(), |cups| {
        cups.with_dests(|dests| dests.iter().map(|d| PrinterInfo { name: d.called(), is_default: d.is_default != 0 }).collect())
    });
    out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out.dedup_by(|a, b| a.name == b.name);
    out.push(PrinterInfo { name: PDF_PRINTER.into(), is_default: false });
    // One is always the default: CUPS has none until somebody chooses it.
    for (i, p) in out.iter_mut().enumerate() {
        p.is_default = i == 0;
    }
    Ok(out)
}

/// Something a printer lets you choose: its paper, both sides, trays, staples.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Choice {
    pub key: String,
    pub label: String,
    /// Each value and what it is called.
    pub values: Vec<(String, String)>,
}

/// What a printer's description says of it.
#[derive(Debug, Clone, PartialEq, Default)]
struct Description {
    choices: Vec<Choice>,
    defaults: BTreeMap<String, String>,
    /// Width and height, in points.
    sheets: BTreeMap<String, [f64; 2]>,
    /// Left, bottom, right, top of what can be printed on.
    areas: BTreeMap<String, [f64; 4]>,
}

impl Description {
    fn read(ppd: &str) -> Self {
        let mut out = Description::default();
        let mut open: Option<Choice> = None;
        let mut lines = ppd.lines();
        while let Some(line) = lines.next() {
            let Some((what, value)) = line.strip_prefix('*').and_then(|l| l.split_once(':')) else { continue };
            let value = value.trim();
            // A quoted value goes on until its closing quote, over as many lines as it takes.
            if value.starts_with('"') && value.matches('"').count() < 2 {
                lines.by_ref().find(|l| l.contains('"'));
            }
            let quoted = value.trim_matches('"');
            let (keyword, rest) = what.trim().split_once(char::is_whitespace).unwrap_or((what.trim(), ""));
            let (key, label) = rest.trim().split_once('/').unwrap_or((rest.trim(), ""));
            let label = plain(if label.is_empty() { key } else { label }).trim_start_matches('*').to_owned();
            let numbers = || quoted.split_whitespace().filter_map(|n| n.parse().ok()).collect::<Vec<f64>>();
            match keyword {
                "OpenUI" | "JCLOpenUI" => {
                    open = Some(Choice { key: key.trim_start_matches('*').to_owned(), label, values: Vec::new() });
                }
                "CloseUI" | "JCLCloseUI" => {
                    // The regions repeat the sizes, for a sheet fed by hand.
                    out.choices.extend(open.take().filter(|c| c.values.len() > 1 && c.key != "PageRegion"));
                }
                "PaperDimension" => {
                    if let Ok(size) = <[f64; 2]>::try_from(numbers()) {
                        out.sheets.insert(key.to_owned(), size);
                    }
                }
                "ImageableArea" => {
                    if let Ok(area) = <[f64; 4]>::try_from(numbers()) {
                        out.areas.insert(key.to_owned(), area);
                    }
                }
                _ => {
                    if let Some(of) = keyword.strip_prefix("Default") {
                        out.defaults.insert(of.to_owned(), quoted.to_owned());
                    } else if let Some(open) = open.as_mut().filter(|o| o.key == keyword && !key.is_empty()) {
                        open.values.push((key.to_owned(), label));
                    }
                }
            }
        }
        out
    }

    /// Paper and nothing else: the PDF printer, and a queue that will not describe itself.
    fn of_paper_only(margin: f64) -> Self {
        const SHEETS: [(&str, f64, f64); 12] = [
            ("A4", 595.28, 841.89),
            ("A3", 841.89, 1190.55),
            ("A2", 1190.55, 1683.78),
            ("A1", 1683.78, 2383.94),
            ("A0", 2383.94, 3370.39),
            ("A5", 419.53, 595.28),
            ("B4", 728.5, 1031.81),
            ("B5", 515.91, 728.5),
            ("Letter", 612.0, 792.0),
            ("Legal", 612.0, 1008.0),
            ("Tabloid", 792.0, 1224.0),
            ("Executive", 522.0, 756.0),
        ];
        let usual = std::fs::read_to_string("/etc/papersize").unwrap_or_default();
        let usual = SHEETS.iter().find(|s| s.0.eq_ignore_ascii_case(usual.trim())).map_or("A4", |s| s.0);
        let values = SHEETS.iter().map(|s| (s.0.to_owned(), s.0.to_owned())).collect();
        Description {
            choices: vec![Choice { key: "PageSize".into(), label: "Paper size".into(), values }],
            defaults: [("PageSize".to_owned(), usual.to_owned())].into(),
            sheets: SHEETS.iter().map(|s| (s.0.to_owned(), [s.1, s.2])).collect(),
            areas: SHEETS.iter().map(|s| (s.0.to_owned(), [margin, margin, s.1 - margin, s.2 - margin])).collect(),
        }
    }
}

/// A description's own words: `<A9>` is a byte given by its number.
fn plain(label: &str) -> String {
    let mut out = String::new();
    let mut rest = label;
    while let Some((before, after)) = rest.split_once('<') {
        out += before;
        let hex = after.split_once('>').filter(|(hex, _)| hex.len() % 2 == 0 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
        rest = match hex {
            Some((hex, after)) => {
                let bytes: Vec<u8> = (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect();
                out += &String::from_utf8_lossy(&bytes);
                after
            }
            None => {
                out.push('<');
                after
            }
        };
    }
    out + rest
}

/// One printer and the settings chosen for it.
#[derive(Clone)]
pub struct PrinterSetup {
    pub name: String,
    about: Description,
    /// A value for each of the printer's choices.
    chosen: BTreeMap<String, String>,
    orientation: Orientation,
    copies: u32,
    collate: bool,
}

impl PrinterSetup {
    /// The printer's own defaults, and over them what this person set for the queue in the
    /// system's settings.
    pub fn new(name: &str) -> Result<Self, String> {
        let (about, set) = if name == PDF_PRINTER {
            (Description::of_paper_only(0.0), Vec::new())
        } else {
            let cups = cups().ok_or("this computer has no printing system (CUPS).")?;
            cups.with_dests(|dests| {
                let dest = dests.iter_mut().find(|d| d.called() == name);
                let dest = dest.ok_or_else(|| format!("the printer \"{name}\" is not there any more."))?;
                let set = dest.options();
                let about = cups.description(dest).map(|ppd| Description::read(&ppd)).filter(|d| !d.sheets.is_empty());
                // A quarter inch: what nearly every printer can reach.
                Ok::<_, String>((about.unwrap_or_else(|| Description::of_paper_only(18.0)), set))
            })?
        };
        Ok(Self::of(name, about, &set))
    }

    fn of(name: &str, about: Description, set: &[(String, String)]) -> Self {
        let chosen = about.choices.iter().filter_map(|c| Some((c.key.clone(), about.defaults.get(&c.key)?.clone()))).collect();
        let mut setup =
            PrinterSetup { name: name.to_owned(), about, chosen, orientation: Orientation::Portrait, copies: 1, collate: true };
        for (key, value) in set {
            // The newer names the desktops' printer settings write for the same things.
            let (key, value) = match (key.as_str(), value.as_str()) {
                ("media", v) => ("PageSize", v.split(',').next().unwrap_or(v)),
                ("sides", "one-sided") => ("Duplex", "None"),
                ("sides", "two-sided-long-edge") => ("Duplex", "DuplexNoTumble"),
                ("sides", "two-sided-short-edge") => ("Duplex", "DuplexTumble"),
                ("copies", v) => {
                    setup.copies = v.parse().unwrap_or(1).clamp(1, 99);
                    continue;
                }
                ("orientation-requested", "4" | "5") | ("landscape", _) => {
                    setup.orientation = Orientation::Landscape;
                    continue;
                }
                other => other,
            };
            setup.choose(key, value);
        }
        setup
    }

    /// What there is to choose, for the properties window.
    pub fn choices(&self) -> &[Choice] {
        &self.about.choices
    }

    pub fn chosen(&self, key: &str) -> &str {
        self.chosen.get(key).map_or("", String::as_str)
    }

    /// Choose one of the values offered; whether it is one.
    pub fn choose(&mut self, key: &str, value: &str) -> bool {
        let known = self.about.choices.iter().any(|c| c.key == key && c.values.iter().any(|v| v.0 == value));
        if known {
            self.chosen.insert(key.to_owned(), value.to_owned());
        }
        known
    }

    /// These settings as bytes, to come back to with [`Self::recall`].
    pub fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&(self.orientation == Orientation::Landscape, self.copies, self.collate, &self.chosen)).unwrap_or_default()
    }

    /// Take up settings kept from before, if this printer still offers every one of them;
    /// whether it does.
    pub fn recall(&mut self, kept: &[u8]) -> bool {
        let Ok((landscape, copies, collate, chosen)) = serde_json::from_slice::<(bool, u32, bool, BTreeMap<String, String>)>(kept) else {
            return false;
        };
        let mut next = self.clone();
        if !chosen.iter().all(|(k, v)| self.chosen(k) == v || next.choose(k, v)) {
            return false;
        }
        next.orientation = if landscape { Orientation::Landscape } else { Orientation::Portrait };
        (next.copies, next.collate) = (copies.max(1), collate);
        *self = next;
        true
    }

    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    pub fn copies(&self) -> u32 {
        self.copies
    }

    pub fn apply(&mut self, orientation: Orientation, copies: u32, collate: bool) -> Result<(), String> {
        (self.orientation, self.copies, self.collate) = (orientation, copies.clamp(1, 9999), collate);
        Ok(())
    }

    /// Dots to the inch, as `600dpi` or `1200x600dpi` says it.
    fn dpi(&self) -> f32 {
        let said = self.chosen.get("Resolution").or_else(|| self.about.defaults.get("Resolution"));
        let first: String = said.map(|s| s.chars().take_while(char::is_ascii_digit).collect()).unwrap_or_default();
        first.parse().ok().filter(|d| (72.0..=4800.0).contains(d)).unwrap_or(600.0)
    }

    /// What CUPS is told besides the file.
    fn job_options(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.chosen.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let more = [
            ("copies", self.copies.to_string()),
            ("Collate", if self.collate { "True" } else { "False" }.into()),
            (
                "multiple-document-handling",
                if self.collate { "separate-documents-collated-copies" } else { "separate-documents-uncollated-copies" }.into(),
            ),
            // The pages are on their sheets already: nothing is to be fitted or turned again.
            ("print-scaling", "none".into()),
            ("nopdfAutoRotate", "true".into()),
        ];
        out.extend(more.map(|(k, v)| (k.to_owned(), v)));
        out
    }
}

/// The sheet these settings print on.
pub fn paper(setup: &PrinterSetup) -> Result<Paper, String> {
    let size = setup.chosen("PageSize");
    // A size of the person's own is written `Custom.200x300mm`; it has no entry.
    let sheet = setup.about.sheets.get(size).copied().filter(|s| s[0] > 0.0 && s[1] > 0.0);
    let [w, h] = sheet.ok_or_else(|| format!("the printer \"{}\" does not say how big its paper is.", setup.name))?;
    let [l, b, r, t] = setup.about.areas.get(size).copied().unwrap_or([0.0, 0.0, w, h]);
    let dpi = setup.dpi();
    let px = |v: f64| (v.max(0.0) * f64::from(dpi) / 72.0).round() as u32;
    let (l, b, r, t) = (l.clamp(0.0, w), b.clamp(0.0, h), r.clamp(0.0, w), t.clamp(0.0, h));
    // Landscape is the same sheet with its left edge at the top.
    let (physical, offset, printable) = match setup.orientation {
        Orientation::Portrait => ((w, h), (l, h - t), (r - l, t - b)),
        Orientation::Landscape => ((h, w), (b, l), (t - b, r - l)),
    };
    let both = |(x, y): (f64, f64)| (px(x), px(y));
    let paper = Paper { physical: both(physical), offset: both(offset), printable: both(printable), dpi: (dpi, dpi) };
    if paper.printable.0 == 0 || paper.printable.1 == 0 {
        return Err(format!("the printer \"{}\" reports no printable area.", setup.name));
    }
    Ok(paper)
}

/// Send `pages` (zero-based) to the printer in one job, each placed by
/// [`print_layout::place`]. `output` names the file for [`PDF_PRINTER`], which otherwise asks.
pub fn print(
    setup: &PrinterSetup,
    session: &Session,
    title: &str,
    pages: &[usize],
    options: &Options,
    output: Option<&Path>,
) -> Result<(), String> {
    if pages.is_empty() {
        return Err("no pages matched what was asked for.".into());
    }
    let to_pdf = setup.name == PDF_PRINTER;
    let output = match output {
        Some(path) => Some(path.to_owned()),
        None if to_pdf => {
            let stem = Path::new(title).file_stem().map_or("Printed".into(), |s| s.to_string_lossy().into_owned());
            let asked = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).set_file_name(format!("{stem} (printed).pdf")).save_file();
            Some(asked.ok_or("nothing was printed: no file was chosen.")?)
        }
        None => None,
    };

    let job = job(setup, session, pages, options, to_pdf)?;
    if let Some(path) = output {
        // Never over the document being printed, which is still being read.
        if std::fs::canonicalize(&path).is_ok_and(|p| std::fs::canonicalize(session.path()).is_ok_and(|s| s == p)) {
            return Err("that is the document being printed. Choose another name.".into());
        }
        return pagify_shell::state::write_own(&path, &job).map_err(|e| format!("couldn't write {}: {e}", path.display()));
    }
    send(setup, title, &job)
}

/// The job as a PDF whose pages are the sheets.
fn job(setup: &PrinterSetup, session: &Session, pages: &[usize], options: &Options, to_pdf: bool) -> Result<Vec<u8>, String> {
    let paper = paper(setup)?;
    let pt = |px: i64| px as f64 * 72.0 / f64::from(paper.dpi.0);
    let mut sides = Vec::new();
    for &page in pages {
        let size = session.page_size(page).map_err(|e| format!("couldn't read page {}: {e}", page + 1))?;
        let placement = print_layout::place(&paper, (size.width_pt, size.height_pt), options);
        let at = placement.dest;
        if at.w <= 0 || at.h <= 0 {
            return Err(format!("page {} has no size to print.", page + 1));
        }
        let (left, top) = (i64::from(paper.offset.0) + i64::from(at.x), i64::from(paper.offset.1) + i64::from(at.y));
        sides.push(Side {
            page,
            rect: [pt(left), pt(top), pt(left + i64::from(at.w)), pt(top + i64::from(at.h))],
            turned: placement.rotation == pdf_core::Rotation::Clockwise90,
        });
    }
    if to_pdf && setup.copies > 1 {
        // Nothing after this makes the copies.
        let once = std::mem::take(&mut sides);
        let n = setup.copies as usize;
        sides = if setup.collate {
            (0..n).flat_map(|_| once.iter().copied()).collect()
        } else {
            once.iter().flat_map(|s| std::iter::repeat_n(*s, n)).collect()
        };
    }
    let (offset, printable) = (paper.offset, paper.printable);
    let stock = Stock {
        width: pt(paper.physical.0.into()),
        height: pt(paper.physical.1.into()),
        printable: [
            pt(offset.0.into()),
            pt(offset.1.into()),
            pt(i64::from(offset.0) + i64::from(printable.0)),
            pt(i64::from(offset.1) + i64::from(printable.1)),
        ],
        upright: !to_pdf,
        thinnest: THINNEST_PRINTED_LINE_PT,
    };
    let bytes = session.current_bytes().map_err(|e| format!("couldn't read the document: {e}"))?;
    // A page that can only go as a picture, at the size it is on paper.
    let mut picture = |page: usize| {
        let side = sides.iter().find(|s| s.page == page).expect("a page being printed");
        let failed = |e: String| pdf_core::PdfError::InvalidArgument(format!("couldn't render page {} for printing: {e}", page + 1));
        let size = session.page_size(page).map_err(|e| failed(e.to_string()))?;
        let across = if side.turned { size.height_pt } else { size.width_pt };
        let wanted = (side.rect[2] - side.rect[0]) as f32 / across * paper.dpi.0 / 72.0;
        let scale = render_scale(wanted, size.width_pt, size.height_pt);
        let raster = session.render_page(page, scale).map_err(|e| failed(e.to_string()))?;
        Ok((raster.width, raster.height, raster.pixels))
    };
    pdf_core::pdf::print::write(&bytes, &stock, &sides, &mut picture).map_err(|e| e.to_string())
}

/// Hand the finished file to CUPS, which keeps a copy of its own.
fn send(setup: &PrinterSetup, title: &str, job: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let cups = cups().ok_or("this computer has no printing system (CUPS).")?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let path = std::env::temp_dir().join(format!("pagify-print-{}-{nanos}.pdf", std::process::id()));
    // Only this person's to read, and never a file or a link somebody put there first.
    let written = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).and_then(|mut f| f.write_all(job));
    let c = |s: &str| CString::new(s.replace('\0', " ")).expect("no nulls left");
    let outcome = written.map_err(|e| format!("couldn't write the print job: {e}")).and_then(|()| {
        // An instance is a set of options, all of them in `chosen` already.
        let queue = setup.name.split('/').next().unwrap_or(&setup.name);
        let options: Vec<(CString, CString)> = setup.job_options().iter().map(|(k, v)| (c(k), c(v))).collect();
        let mut raw: Vec<CupsOption> =
            options.iter().map(|(k, v)| CupsOption { name: k.as_ptr().cast_mut(), value: v.as_ptr().cast_mut() }).collect();
        let (queue, file, title) = (c(queue), c(&path.to_string_lossy()), c(title));
        // Safety: CUPS only reads these, and they outlive the call.
        let number = unsafe {
            (cups.print_file)(std::ptr::null_mut(), queue.as_ptr(), file.as_ptr(), title.as_ptr(), raw.len() as c_int, raw.as_mut_ptr())
        };
        if number == 0 { Err(format!("the printer refused the job: {}", cups.problem())) } else { Ok(()) }
    });
    let _ = std::fs::remove_file(&path);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    const PPD: &str = include_str!("../../../tools/fake_cups.ppd");

    fn canon(set: &[(&str, &str)]) -> PrinterSetup {
        let set: Vec<(String, String)> = set.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        PrinterSetup::of("Canon", Description::read(PPD), &set)
    }

    #[test]
    fn a_printers_description_gives_its_choices_its_paper_and_its_margins() {
        let setup = canon(&[]);
        let labels: Vec<_> = setup.choices().iter().map(|c| (c.key.as_str(), c.label.as_str(), c.values.len())).collect();
        assert_eq!(labels, [("PageSize", "Media Size", 2), ("Duplex", "2-Sided Printing", 2)]);
        assert_eq!(setup.choices()[0].values[1].1, "A3 \u{201C}big\u{201D}");
        assert_eq!((setup.chosen("PageSize"), setup.chosen("Duplex")), ("A4", "None"));

        let up = paper(&setup).unwrap();
        assert_eq!(up.dpi, (300.0, 300.0));
        assert_eq!((up.physical, up.offset), ((2479, 3508), (42, 125)));
        let mut across = setup.clone();
        across.apply(Orientation::Landscape, 1, true).unwrap();
        let across = paper(&across).unwrap();
        assert_eq!((across.physical, across.offset), ((3508, 2479), (83, 42)));
        assert_eq!(across.printable, (up.printable.1, up.printable.0));
    }

    #[test]
    fn what_was_set_for_the_queue_and_what_was_kept_are_taken_up() {
        let set = canon(&[("media", "A3"), ("sides", "two-sided-long-edge"), ("copies", "2"), ("job-sheets", "none,none")]);
        assert_eq!((set.chosen("PageSize"), set.chosen("Duplex"), set.copies()), ("A3", "DuplexNoTumble", 2));
        assert!(set.job_options().contains(&("Duplex".into(), "DuplexNoTumble".into())));

        let mut again = canon(&[]);
        assert!(again.recall(&set.bytes()));
        assert_eq!(again.bytes(), set.bytes());
        // Another printer's, or none at all.
        let mut pdf = PrinterSetup::new(PDF_PRINTER).unwrap();
        let before = pdf.bytes();
        for bad in [&set.bytes()[..], b"", b"[true"] {
            assert!(!pdf.recall(bad));
            assert_eq!(pdf.bytes(), before);
        }
    }

    /// Needs a printing system with a printer called `Tester`: `tools/fake_cups.py`, which
    /// says how, and where it leaves the job.
    #[test]
    #[ignore = "needs tools/fake_cups.py"]
    fn a_job_reaches_the_printing_system() {
        let first = list_printers().unwrap().into_iter().next().unwrap();
        assert_eq!((first.name.as_str(), first.is_default), ("Tester", true));
        let mut setup = PrinterSetup::new("Tester").expect("settings");
        assert_eq!(setup.choices().len(), 2, "the description did not arrive: {:?}", setup.choices());
        assert!(setup.choose("PageSize", "A3") && setup.choose("Duplex", "DuplexNoTumble"));
        setup.apply(Orientation::Landscape, 3, false).unwrap();
        let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../rust/pdf_core/fixtures/two-column.pdf");
        let session = Session::open(&page).expect("open");
        print(&setup, &session, "Two columns", &[0], &Options::default(), None).expect("the job");
        assert!(PrinterSetup::new("Nobody").is_err());
    }
}
