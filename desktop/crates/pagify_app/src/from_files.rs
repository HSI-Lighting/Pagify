//! From Files: pictures, text files and Office documents, each made into a PDF of
//! its own beside the original and opened.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::combine::{name_of, Outcome};
use crate::small_tools::{words_pdf, Faces};
use crate::PagifyApp;

const PICTURES: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"];
const TEXTS: &[&str] = &["txt", "log", "csv", "md", "ini", "json", "xml"];
const WORD: &[&str] = &["doc", "docx", "docm", "rtf", "odt"];
const EXCEL: &[&str] = &["xls", "xlsx", "xlsm", "xlsb", "ods"];
const POWERPOINT: &[&str] = &["ppt", "pptx", "pptm", "odp"];
/// A text longer than this is a data file, not something to read on pages.
const LONGEST_TEXT: u64 = 2_000_000;
/// How long an Office program gets for one file.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(180);

/// The program that turns a document into a PDF, and what does it there. The file
/// names go in the environment, so nothing in a name is ever run. Macros are off, and
/// a password it does not have is an error and not a question on a hidden window.
const OFFICE: [(&[&str], &str, &str); 3] = [
    (WORD, "Word", "$a = New-Object -ComObject Word.Application
try { $a.Visible = $false; $a.DisplayAlerts = 0; $a.AutomationSecurity = 3
$d = $a.Documents.Open($env:PAGIFY_FROM, $false, $true, $false, '-'); $d.ExportAsFixedFormat($env:PAGIFY_TO, 17); $d.Close(0) } finally { $a.Quit([ref]0) }"),
    (EXCEL, "Excel", "$a = New-Object -ComObject Excel.Application
try { $a.Visible = $false; $a.DisplayAlerts = $false; $a.AutomationSecurity = 3
$b = $a.Workbooks.Open($env:PAGIFY_FROM, 0, $true, 5, '-'); $b.ExportAsFixedFormat(0, $env:PAGIFY_TO); $b.Close($false) } finally { $a.Quit() }"),
    // One PowerPoint serves everyone who asks for it, so it is only closed when it had nothing open.
    (POWERPOINT, "PowerPoint", "$a = New-Object -ComObject PowerPoint.Application; $had = $a.Presentations.Count
try { $a.AutomationSecurity = 3
$p = $a.Presentations.Open($env:PAGIFY_FROM, -1, 0, 0); $p.SaveAs($env:PAGIFY_TO, 32); $p.Close() } finally { if ($had -eq 0) { $a.Quit() } }"),
];

fn is(path: &Path, kinds: &[&str]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// `Plan.docx` as `Plan.pdf` beside it, or `Plan (2).pdf` when that is taken: nothing
/// that is there already is written over.
fn beside(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    (1..)
        .map(|n| path.with_file_name(if n == 1 { format!("{stem}.pdf") } else { format!("{stem} ({n}).pdf") }))
        .find(|p| !p.exists())
        .expect("some number is free")
}

/// One picture as a page its own shape, no larger than an A4 sheet's long side.
/// A JPEG goes in as it is, so nothing of it is lost and the file stays small.
pub(crate) fn picture_pdf(path: &Path) -> Result<(Vec<u8>, String), String> {
    let cannot = |e: &dyn std::fmt::Display| format!("{} could not be read as a picture: {e}", name_of(path));
    let bytes = std::fs::read(path).map_err(|e| cannot(&e))?;
    let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().map_err(|e| cannot(&e))?;
    let jpeg = reader.format() == Some(image::ImageFormat::Jpeg);
    let several = reader.format() == Some(image::ImageFormat::Tiff)
        && tiff::decoder::Decoder::new(std::io::Cursor::new(&bytes)).is_ok_and(|d| d.more_images());
    let mut decoder = reader.into_decoder().map_err(|e| cannot(&e))?;
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    pdf_core::render::bitmap::validate_dimensions(w, h).map_err(|_| format!("{} is {w} by {h} — too large a picture to read.", name_of(path)))?;
    let turn = image::ImageDecoder::orientation(&mut decoder).unwrap_or(image::metadata::Orientation::NoTransforms);
    let as_it_is = match image::ImageDecoder::original_color_type(&decoder) {
        image::ExtendedColorType::L8 => Some("DeviceGray"),
        image::ExtendedColorType::Rgb8 => Some("DeviceRGB"),
        _ => None,
    }
    .filter(|_| jpeg && turn == image::metadata::Orientation::NoTransforms);
    let (w, h, space, filter, data) = match as_it_is {
        Some(space) => (w, h, space, "DCTDecode", bytes.clone()),
        None => {
            let mut picture = image::DynamicImage::from_decoder(decoder).map_err(|e| cannot(&e))?;
            picture.apply_orientation(turn);
            let picture = picture.to_rgba8();
            // Whatever shows through is paper.
            let rgb: Vec<u8> = picture.pixels().flat_map(|p| [0, 1, 2].map(|c| ((p[c] as u32 * p[3] as u32 + 255 * (255 - p[3] as u32)) / 255) as u8)).collect();
            let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            packed.write_all(&rgb).map_err(|e| cannot(&e))?;
            (picture.width(), picture.height(), "DeviceRGB", "FlateDecode", packed.finish().map_err(|e| cannot(&e))?)
        }
    };
    // 96 dots to the inch, and no more than a sheet.
    let k = (842.0 / (w.max(h) as f32 * 0.75)).min(1.0) * 0.75;
    let (pw, ph) = ((w as f32 * k).max(3.0), (h as f32 * k).max(3.0));
    let draw = format!("q {pw} 0 0 {ph} 0 0 cm /I Do Q");
    let objects: [Vec<u8>; 5] = [
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec(),
        format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {pw} {ph}]/Contents 4 0 R/Resources<</XObject<</I 5 0 R>>>>>>").into_bytes(),
        format!("<</Length {}>>\nstream\n{draw}\nendstream", draw.len()).into_bytes(),
        [
            format!("<</Type/XObject/Subtype/Image/Width {w}/Height {h}/ColorSpace/{space}/BitsPerComponent 8/Filter/{filter}/Length {}>>\nstream\n", data.len()).into_bytes(),
            data,
            b"\nendstream".to_vec(),
        ]
        .concat(),
    ];
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut places = String::new();
    for (n, object) in objects.iter().enumerate() {
        places += &format!("{:010} 00000 n \n", out.len());
        out.extend(format!("{} 0 obj\n", n + 1).bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let table = out.len();
    out.extend(format!("xref\n0 6\n0000000000 65535 f \n{places}trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n").bytes());
    // ponytail: the first page of a many-paged TIFF; read them all when somebody has one.
    let note = if several { format!("Only the first picture in {} was used.", name_of(path)) } else { String::new() };
    Ok((out, note))
}

/// The words in a text file, however it was saved.
pub(crate) fn words(bytes: &[u8]) -> String {
    let wide = |of: fn([u8; 2]) -> u16| String::from_utf16_lossy(&bytes[2..].chunks_exact(2).map(|c| of([c[0], c[1]])).collect::<Vec<_>>());
    match bytes {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.trim_start_matches('\u{FEFF}').to_owned(),
            // ponytail: Western European, near enough to Windows-1252; the system's own code page if others turn up.
            Err(_) => bytes.iter().map(|b| *b as char).collect(),
        },
    }
}

fn text_pdf(path: &Path, faces: &Faces) -> Result<Vec<u8>, String> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LONGEST_TEXT) {
        return Err(format!("{} is too long a text to put on pages.", name_of(path)));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{} could not be read: {e}", name_of(path)))?;
    words_pdf(&words(&bytes), faces)
}

fn write(to: &Path, bytes: Vec<u8>) -> Result<(), String> {
    std::fs::write(to, bytes).map_err(|e| format!("{} could not be written: {e}", to.display()))
}

/// `from` as a PDF at `to`, by the Office program it belongs to.
fn office_pdf(from: &Path, to: &Path) -> Result<(), String> {
    let (_, program, script) = OFFICE.iter().find(|(kinds, ..)| is(from, kinds)).ok_or_else(|| format!("{} is not a file this can turn into a PDF.", name_of(from)))?;
    let mut command = std::process::Command::new("powershell");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", &format!("$ErrorActionPreference = 'Stop'; {script}")])
        .env("PAGIFY_FROM", from)
        .env("PAGIFY_TO", to)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(|e| format!("{program} could not be asked: {e}"))?;
    let started = std::time::Instant::now();
    let done = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(done) => break done,
            None if started.elapsed() > PATIENCE => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} took too long over {}. Open it in {program} to see what it is asking.", name_of(from)));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    };
    if done.success() && to.exists() {
        return Ok(());
    }
    let mut why = Vec::new();
    let _ = child.stderr.take().map(|mut e| std::io::Read::read_to_end(&mut e, &mut why));
    let why = String::from_utf8_lossy(&why);
    Err(if why.contains("80040154") || why.contains("REGDB") {
        format!("{} needs Microsoft {program}, which is not on this computer.", name_of(from))
    } else {
        format!("{program} could not open {}. It may have a password or be damaged.", name_of(from))
    })
}

impl PagifyApp {
    pub(crate) fn from_files(&mut self) {
        let all: Vec<&str> = [PICTURES, TEXTS, WORD, EXCEL, POWERPOINT].concat();
        let office: Vec<&str> = [WORD, EXCEL, POWERPOINT].concat();
        let mut dialog = rfd::FileDialog::new()
            .set_title("Files to make into PDFs")
            .add_filter("Pictures, text and Office files", &all)
            .add_filter("Pictures", PICTURES)
            .add_filter("Text", TEXTS)
            .add_filter("Office", &office);
        if let Some(dir) = self.tab().doc.as_ref().and_then(|d| d.session.path().parent().map(Path::to_path_buf)) {
            dialog = dialog.set_directory(dir);
        }
        match dialog.pick_files() {
            Some(files) => self.make_pdfs(files),
            None => self.say_info("nothing chosen."),
        }
    }

    /// A PDF beside each of `files`, opened when they are all done.
    pub(crate) fn make_pdfs(&mut self, files: Vec<PathBuf>) {
        let faces = self.faces();
        self.go_aside("Making the PDFs\u{2026}", move || {
            let (mut made, mut notes) = (Vec::new(), Vec::new());
            for from in files {
                let to = beside(&from);
                let done = if is(&from, PICTURES) {
                    picture_pdf(&from).and_then(|(bytes, note)| {
                        notes.extend((!note.is_empty()).then_some(note));
                        write(&to, bytes)
                    })
                } else if is(&from, TEXTS) {
                    text_pdf(&from, &faces).and_then(|bytes| write(&to, bytes))
                } else {
                    office_pdf(&from, &to)
                };
                match done {
                    Ok(()) => made.push(to),
                    Err(e) => notes.push(e),
                }
            }
            Ok(Outcome::OpenAll(made, notes))
        });
    }
}
