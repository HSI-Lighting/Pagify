//! The PowerPoint file: a slide for each page. What is drawn on the page is a picture
//! behind, its photographs stand on that by themselves, and its words are text boxes.

use std::fmt::Write as _;

use super::layout::{is_rtl, text_box, Align, Look, Page, Seg};
use super::{frame, hex, picture, rels, xml, Zip, HEAD, REL};
use pdf_core::document::Rect;

const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
/// PowerPoint's widest slide and its narrowest, in points.
const SIDES: (f32, f32) = (72.0, 4032.0);

#[derive(Default)]
pub struct Pptx {
    /// Each slide and the pictures on it.
    slides: Vec<(String, Vec<String>)>,
    media: Vec<(Vec<u8>, &'static str)>,
    /// One size for them all, which is the first page's.
    size: Option<(f32, f32)>,
}

fn emu(pt: f32) -> i64 {
    (pt * 12700.0).round() as i64
}

/// Where a page's points go on the slide.
struct Fit {
    k: f32,
    x: f32,
    y: f32,
}

impl Fit {
    fn place(&self, r: &Rect) -> String {
        let (x, y) = (emu(r.left * self.k + self.x), emu(r.top * self.k + self.y));
        format!("<a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{}\" cy=\"{}\"/>", emu((r.right - r.left) * self.k).max(1), emu((r.bottom - r.top) * self.k).max(1))
    }
}

struct Slide {
    shapes: String,
    id: usize,
    fit: Fit,
}

impl Slide {
    fn text(&mut self, lines: &[&Seg], pitch: f32, align: Align, rtl: bool, turn: f32) {
        self.id += 1;
        let k = self.fit.k;
        let r = text_box(lines, pitch, turn);
        let rot = if turn == 0.0 { String::new() } else { format!(" rot=\"{}\"", ((turn.rem_euclid(360.0)) * 60000.0).round() as i64) };
        let side = match (align, rtl) {
            (Align::Center, _) => "ctr",
            (Align::Right, _) | (_, true) => "r",
            _ => "l",
        };
        let rtl_mark = if rtl { " rtl=\"1\"" } else { "" };
        let _ = write!(
            self.shapes,
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{0}\" name=\"Text {0}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm{rot}>{1}</a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>\
             <p:txBody><a:bodyPr wrap=\"none\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\" anchor=\"t\"><a:noAutofit/></a:bodyPr><a:lstStyle/><a:p><a:pPr algn=\"{side}\"{rtl_mark}><a:lnSpc><a:spcPts val=\"{2}\"/></a:lnSpc></a:pPr>",
            self.id + 1,
            self.fit.place(&r),
            (pitch * k * 100.0).round() as i64
        );
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                self.shapes += "<a:br/>";
            }
            for (text, look) in line.runs() {
                self.run(&text, &look, k);
            }
        }
        self.shapes += "</a:p></p:txBody></p:sp>";
    }

    fn run(&mut self, text: &str, look: &Look, k: f32) {
        let mark = |on: bool, what: &'static str| if on { what } else { "" };
        let font = xml(&look.font);
        let _ = write!(
            self.shapes,
            "<a:r><a:rPr lang=\"{}\" sz=\"{}\"{}{}{}{}><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:latin typeface=\"{font}\"/><a:ea typeface=\"{font}\"/><a:cs typeface=\"{font}\"/></a:rPr><a:t>{}</a:t></a:r>",
            // Brackets turn the right way round only in a language that is read from the right.
            if is_rtl(text) { "ar-SA" } else { "en-US" },
            // Letters cannot be drawn narrower here, so narrow ones are made smaller to keep to their place.
            ((look.size * look.squeeze.min(1.0) * k * 100.0).round() as i64).clamp(100, 400_000),
            mark(look.bold, " b=\"1\""),
            mark(look.italic, " i=\"1\""),
            mark(look.underline, " u=\"sng\""),
            if look.spread > 0.0 { format!(" spc=\"{}\"", (look.spread * k * 100.0).round() as i64) } else { String::new() },
            hex(look.color),
            xml(text)
        );
    }
}

impl Pptx {
    pub fn page(&mut self, page: &Page) -> Result<(), String> {
        let (width, height) = *self.size.get_or_insert_with(|| {
            let k = (SIDES.1 / page.width.max(page.height)).min(1.0).max(SIDES.0 / page.width.min(page.height));
            (page.width * k, page.height * k)
        });
        let k = (width / page.width).min(height / page.height);
        let fit = Fit { k, x: (width - page.width * k) / 2.0, y: (height - page.height * k) / 2.0 };
        let mut slide = Slide { shapes: String::new(), id: 1, fit };
        let mut on = Vec::new();
        let whole = Rect { left: 0.0, top: 0.0, right: page.width, bottom: page.height };
        for (i, area) in std::iter::once(&whole).chain(&page.loose).enumerate() {
            let (bytes, ext) = match (&page.pictures.floor, i) {
                (Some(floor), 0) => super::crop(floor, page.pictures.scale, area)?,
                _ => picture(page, area, false)?,
            };
            self.media.push((bytes, ext));
            on.push(format!("../media/picture{}.{ext}", self.media.len()));
            slide.id += 1;
            let _ = write!(
                slide.shapes,
                "<p:pic><p:nvPicPr><p:cNvPr id=\"{0}\" name=\"{1}\"/><p:cNvPicPr>{4}</p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"rId{2}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>\
                 <p:spPr><a:xfrm>{3}</a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>",
                slide.id + 1,
                if i == 0 { "Page".to_string() } else { format!("Picture {i}") },
                i + 2,
                slide.fit.place(area),
                // The page behind stays where it is when the words on it are dragged.
                if i == 0 { "<a:picLocks noGrp=\"1\" noSelect=\"1\" noMove=\"1\" noResize=\"1\"/>" } else { "" },
            );
        }
        for (lines, pitch, align, rtl, turn) in page.texts() {
            slide.text(&lines, pitch, align, rtl, turn);
        }
        self.slides.push((slide.shapes, on));
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        let (width, height) = self.size.ok_or("no pages to write.")?;
        let space = format!("xmlns:a=\"{A}\" xmlns:r=\"{REL}\" xmlns:p=\"{P}\"");
        let tree = "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>";
        let mut parts = vec![
            ("ppt/presentation.xml".to_string(), "presentationml.presentation.main"),
            ("ppt/slideMasters/slideMaster1.xml".to_string(), "presentationml.slideMaster"),
            ("ppt/slideLayouts/slideLayout1.xml".to_string(), "presentationml.slideLayout"),
            ("ppt/theme/theme1.xml".to_string(), "theme"),
        ];
        let mut to = vec![("slideMaster", "slideMasters/slideMaster1.xml".to_string())];
        let mut list = String::new();
        for i in 1..=self.slides.len() {
            parts.push((format!("ppt/slides/slide{i}.xml"), "presentationml.slide"));
            to.push(("slide", format!("slides/slide{i}.xml")));
            let _ = write!(list, "<p:sldId id=\"{}\" r:id=\"rId{}\"/>", 255 + i, i + 1);
        }
        to.push(("theme", "theme/theme1.xml".into()));
        let mut zip = Zip::new();
        frame(&mut zip, "ppt/presentation.xml", &parts)?;
        zip.add(
            "ppt/presentation.xml",
            format!(
                "{HEAD}<p:presentation {space}><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldIdLst>{list}</p:sldIdLst>\
                 <p:sldSz cx=\"{}\" cy=\"{}\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>",
                emu(width),
                emu(height)
            )
            .as_bytes(),
        )?;
        zip.add("ppt/_rels/presentation.xml.rels", rels(&to).as_bytes())?;
        zip.add(
            "ppt/slideMasters/slideMaster1.xml",
            format!(
                "{HEAD}<p:sldMaster {space}><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg><p:spTree>{tree}</p:spTree></p:cSld>\
                 <p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
                 <p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst></p:sldMaster>"
            )
            .as_bytes(),
        )?;
        zip.add("ppt/slideMasters/_rels/slideMaster1.xml.rels", rels(&[("slideLayout", "../slideLayouts/slideLayout1.xml".into()), ("theme", "../theme/theme1.xml".into())]).as_bytes())?;
        zip.add(
            "ppt/slideLayouts/slideLayout1.xml",
            format!("{HEAD}<p:sldLayout {space} type=\"blank\"><p:cSld name=\"Blank\"><p:spTree>{tree}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>").as_bytes(),
        )?;
        zip.add("ppt/slideLayouts/_rels/slideLayout1.xml.rels", rels(&[("slideMaster", "../slideMasters/slideMaster1.xml".into())]).as_bytes())?;
        zip.add("ppt/theme/theme1.xml", theme().as_bytes())?;
        for (i, (bytes, ext)) in self.media.iter().enumerate() {
            zip.add(&format!("ppt/media/picture{}.{ext}", i + 1), bytes)?;
        }
        for (i, (shapes, pictures)) in self.slides.iter().enumerate() {
            zip.add(
                &format!("ppt/slides/slide{}.xml", i + 1),
                format!("{HEAD}<p:sld {space}><p:cSld><p:spTree>{tree}{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>").as_bytes(),
            )?;
            let mut to = vec![("slideLayout", "../slideLayouts/slideLayout1.xml".to_string())];
            to.extend(pictures.iter().map(|p| ("image", p.clone())));
            zip.add(&format!("ppt/slides/_rels/slide{}.xml.rels", i + 1), rels(&to).as_bytes())?;
        }
        zip.finish()
    }
}

/// The plainest theme PowerPoint will take.
fn theme() -> String {
    let colors: String = [
        ("dk1", "000000"), ("lt1", "FFFFFF"), ("dk2", "44546A"), ("lt2", "E7E6E6"), ("accent1", "4472C4"), ("accent2", "ED7D31"),
        ("accent3", "A5A5A5"), ("accent4", "FFC000"), ("accent5", "5B9BD5"), ("accent6", "70AD47"), ("hlink", "0563C1"), ("folHlink", "954F72"),
    ]
    .iter()
    .map(|(name, color)| format!("<a:{name}><a:srgbClr val=\"{color}\"/></a:{name}>"))
    .collect();
    let font = "<a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/>";
    let fill = "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>".repeat(3);
    let line = "<a:ln w=\"6350\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>".repeat(3);
    let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
    format!(
        "{HEAD}<a:theme xmlns:a=\"{A}\" name=\"Pagify\"><a:themeElements><a:clrScheme name=\"Pagify\">{colors}</a:clrScheme>\
         <a:fontScheme name=\"Pagify\"><a:majorFont>{font}</a:majorFont><a:minorFont>{font}</a:minorFont></a:fontScheme>\
         <a:fmtScheme name=\"Pagify\"><a:fillStyleLst>{fill}</a:fillStyleLst><a:lnStyleLst>{line}</a:lnStyleLst><a:effectStyleLst>{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"
    )
}
