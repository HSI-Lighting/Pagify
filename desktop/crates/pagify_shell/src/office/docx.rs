//! The Word file: each page a section of its own size, its text in real paragraphs and
//! tables that can be typed in.

use std::fmt::Write as _;

use super::layout::{text_box, Align, Block, Kind, Look, Page, Para, Seg, Table};
use super::{crop, frame, hex, picture, rels, xml, Zip, HEAD, REL};
use pdf_core::document::Rect;

#[derive(Default)]
pub struct Docx {
    body: String,
    media: Vec<(Vec<u8>, &'static str)>,
    /// The end of the page before, which is written when it is known another follows.
    section: Option<String>,
    /// How many things stand on the pages by a number of their own.
    things: usize,
}

/// Where a drawing stands: in the text, or at a place on the page and behind the text or over it.
enum At {
    Line,
    Behind,
    Over,
}

/// Points as twentieths of one, which Word counts in.
fn tw(pt: f32) -> i32 {
    (pt * 20.0).round() as i32
}
fn emu(pt: f32) -> i64 {
    (pt * 12700.0).round() as i64
}

/// A paragraph next to nothing high, where the file must have one.
const THIN: &str = "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/></w:pPr></w:p>";

/// The most of a page's foot and head left free.
const EDGE: f32 = 3.0;

impl Docx {
    pub fn page(&mut self, page: &Page) -> Result<(), String> {
        if let Some(section) = self.section.take() {
            // The section's end sits on a line too low to see.
            let _ = write!(self.body, "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/>{section}</w:pPr></w:p>");
        }
        let area = page.area;
        let mut hung = String::new();
        if page.placed {
            let whole = Rect { left: 0.0, top: 0.0, right: page.width, bottom: page.height };
            let floor = page.pictures.floor.as_ref().unwrap_or(&page.pictures.bare);
            hung += &self.drawing(crop(floor, page.pictures.scale, &whole)?, &whole, At::Behind);
            for area in &page.loose {
                hung += &self.drawing(picture(page, area, false)?, area, At::Over);
            }
            for (lines, pitch, align, rtl, turn) in page.texts() {
                hung += &self.text(&lines, pitch, align, rtl, turn);
            }
        } else {
            for area in &page.behind {
                hung += &self.drawing(picture(page, area, false)?, area, At::Behind);
            }
            for (seg, turn) in &page.turned {
                hung += &self.text(&[seg], 1.2 * seg.size, Align::Left, seg.rtl(), *turn);
            }
        }
        if !hung.is_empty() {
            let _ = write!(self.body, "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/></w:pPr><w:r>{hung}</w:r></w:p>");
        }
        let mut body = std::mem::take(&mut self.body);
        if !page.placed {
            // Where it comes to more than the page, the spaces give way, the widest first.
            let mut over = page.over() + 12.0;
            let mut blocks = page.blocks.clone();
            while over > 0.0 {
                let Some(most) = blocks.iter_mut().max_by(|a, b| a.gap.total_cmp(&b.gap)).filter(|b| b.gap > 1.0) else { break };
                let less = over.min(0.3 * most.gap);
                most.gap -= less;
                over -= less;
            }
            self.blocks(&mut body, page, &blocks, area.right - area.left)?;
        }
        self.body = body;
        let turn = if page.width > page.height { " w:orient=\"landscape\"" } else { "" };
        // Word's sheets go no further than 22 inches.
        let (width, height) = (page.width.min(1584.0), page.height.min(1584.0));
        self.section = Some(format!(
            "<w:sectPr><w:type w:val=\"nextPage\"/><w:pgSz w:w=\"{}\" w:h=\"{}\"{turn}/>\
             <w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"0\" w:footer=\"0\" w:gutter=\"0\"/></w:sectPr>",
            tw(width),
            tw(height),
            tw(area.top.max(0.0)),
            tw((width - area.right).max(0.0)),
            tw((height - area.bottom).clamp(0.0, EDGE)),
            tw(area.left.max(0.0))
        ));
        Ok(())
    }

    fn blocks(&mut self, out: &mut String, page: &Page, blocks: &[Block], room: f32) -> Result<(), String> {
        for (i, block) in blocks.iter().enumerate() {
            let gap = block.gap;
            match &block.kind {
                Kind::Para(p) => para(out, p, gap),
                Kind::Table(t) => {
                    // Two tables with nothing between them would be one.
                    let after = i > 0 && matches!(blocks[i - 1].kind, Kind::Table(_));
                    if gap >= 1.0 || after {
                        spacer(out, gap.max(1.0));
                    }
                    self.table(out, page, t)?;
                }
                Kind::Picture { area, left, words } => {
                    let drawing = self.drawing(picture(page, area, *words)?, area, At::Line);
                    let _ = write!(
                        out,
                        "<w:p><w:pPr><w:spacing w:before=\"{}\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/><w:ind w:left=\"{}\"/><w:rPr><w:sz w:val=\"2\"/></w:rPr></w:pPr><w:r><w:rPr><w:sz w:val=\"2\"/></w:rPr>{drawing}</w:r></w:p>",
                        tw(gap),
                        tw(left.max(0.0))
                    );
                }
                Kind::Rule { left, width, color } => {
                    let _ = write!(
                        out,
                        "<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"0\" w:color=\"{}\"/></w:pBdr>\
                         <w:spacing w:before=\"{}\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/><w:ind w:left=\"{}\" w:right=\"{}\"/></w:pPr></w:p>",
                        hex(*color),
                        tw(gap),
                        tw(left.max(0.0)),
                        tw((room - left - width).max(0.0))
                    );
                }
            }
        }
        Ok(())
    }

    fn table(&mut self, out: &mut String, page: &Page, table: &Table) -> Result<(), String> {
        let total: f32 = table.cols.iter().sum();
        let _ = write!(
            out,
            "<w:tbl><w:tblPr><w:tblW w:w=\"{}\" w:type=\"dxa\"/><w:tblInd w:w=\"{}\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/>\
             <w:tblCellMar><w:left w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"0\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr><w:tblGrid>",
            tw(total),
            tw(table.left)
        );
        for col in &table.cols {
            let _ = write!(out, "<w:gridCol w:w=\"{}\"/>", tw(*col));
        }
        *out += "</w:tblGrid>";
        // Cells that reach down: at each column, the span and how many rows are still to come.
        let mut reach: Vec<Option<(usize, usize, String)>> = vec![None; table.cols.len()];
        for (height, cells) in &table.rows {
            let _ = write!(out, "<w:tr><w:trPr><w:cantSplit/><w:trHeight w:val=\"{}\" w:hRule=\"atLeast\"/></w:trPr>", tw(*height).max(20));
            let mut col = 0;
            while col < table.cols.len() {
                if let Some((span, left, look)) = reach[col].take() {
                    let _ = write!(out, "<w:tc><w:tcPr>{}<w:vMerge/>{look}</w:tcPr>{THIN}</w:tc>", width(table, col, span));
                    if left > 1 {
                        reach[col] = Some((span, left - 1, look));
                    }
                    col += span;
                    continue;
                }
                let Some(cell) = cells.iter().find(|c| c.col == col) else {
                    let _ = write!(out, "<w:tc><w:tcPr>{}</w:tcPr>{THIN}</w:tc>", width(table, col, 1));
                    col += 1;
                    continue;
                };
                let mut look = String::from("<w:tcBorders>");
                // In the order Word wants them.
                for (side, n) in [("top", 1), ("left", 0), ("bottom", 3), ("right", 2)] {
                    let Some(ink) = cell.borders[n] else { continue };
                    let _ = write!(look, "<w:{side} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"{}\"/>", hex(ink));
                }
                look += "</w:tcBorders>";
                if let Some(shade) = cell.shade {
                    let _ = write!(look, "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>", hex(shade));
                }
                if cell.pad != (0.0, 0.0) {
                    let _ = write!(look, "<w:tcMar><w:left w:w=\"{}\" w:type=\"dxa\"/><w:right w:w=\"{}\" w:type=\"dxa\"/></w:tcMar>", tw(cell.pad.0), tw(cell.pad.1));
                }
                let merge = if cell.rows > 1 { "<w:vMerge w:val=\"restart\"/>" } else { "" };
                let _ = write!(out, "<w:tc><w:tcPr>{}{merge}{look}</w:tcPr>", width(table, col, cell.span));
                let room = table.cols[col..col + cell.span].iter().sum::<f32>() - cell.pad.0 - cell.pad.1;
                self.blocks(out, page, &cell.blocks, room)?;
                // A cell ends with a paragraph, whatever it holds.
                if !matches!(cell.blocks.last().map(|b| &b.kind), Some(Kind::Para(_) | Kind::Picture { .. } | Kind::Rule { .. })) {
                    spacer(out, 1.0);
                }
                *out += "</w:tc>";
                if cell.rows > 1 {
                    reach[col] = Some((cell.span, cell.rows - 1, look));
                }
                col += cell.span;
            }
            *out += "</w:tr>";
        }
        *out += "</w:tbl>";
        Ok(())
    }

    fn drawing(&mut self, media: (Vec<u8>, &'static str), area: &Rect, at: At) -> String {
        self.media.push(media);
        let n = self.media.len();
        let size = format!("<a:off x=\"0\" y=\"0\"/><a:ext cx=\"{}\" cy=\"{}\"/>", emu(area.right - area.left), emu(area.bottom - area.top));
        let graphic = format!(
            "<a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic>\
             <pic:nvPicPr><pic:cNvPr id=\"{n}\" name=\"Picture {n}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"rId{}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
             <pic:spPr><a:xfrm>{size}</a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData>",
            n + 2
        );
        self.hang(&graphic, area, at)
    }

    /// Something drawn, hung at its place.
    fn hang(&mut self, graphic: &str, area: &Rect, at: At) -> String {
        self.things += 1;
        let n = self.things;
        let (cx, cy) = (emu(area.right - area.left).max(1), emu(area.bottom - area.top).max(1));
        let graphic = format!("<wp:docPr id=\"{n}\" name=\"Item {n}\"/><a:graphic>{graphic}</a:graphic>");
        if let At::Line = at {
            return format!("<w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/>{graphic}</wp:inline></w:drawing>");
        }
        format!(
            "<w:drawing><wp:anchor distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" simplePos=\"0\" relativeHeight=\"{n}\" behindDoc=\"{}\" locked=\"0\" layoutInCell=\"0\" allowOverlap=\"1\">\
             <wp:simplePos x=\"0\" y=\"0\"/><wp:positionH relativeFrom=\"page\"><wp:posOffset>{}</wp:posOffset></wp:positionH><wp:positionV relativeFrom=\"page\"><wp:posOffset>{}</wp:posOffset></wp:positionV>\
             <wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:wrapNone/>{graphic}</wp:anchor></w:drawing>",
            matches!(at, At::Behind) as u8,
            emu(area.left),
            emu(area.top)
        )
    }

    /// A text in a box of its own, where it stands on the page.
    fn text(&mut self, lines: &[&Seg], pitch: f32, align: Align, rtl: bool, turn: f32) -> String {
        let mut area = text_box(lines, pitch, turn);
        // Word sets a middle or a right edge by the box, so the box is made wide enough for any font.
        let more = 0.15 * (area.right - area.left) + 5.0;
        let wrap = if align == Align::Center { "square" } else { "none" };
        if align == Align::Center {
            (area.left, area.right) = (area.left - more, area.right + more);
        }
        let rot = if turn == 0.0 { String::new() } else { format!(" rot=\"{}\"", (turn.rem_euclid(360.0) * 60000.0).round() as i64) };
        let said: Vec<String> = lines.iter().map(|l| runs(&l.runs(), rtl)).collect();
        // In a line read from the right, Word calls the side it starts at left.
        let side = match align {
            Align::Center => "<w:jc w:val=\"center\"/>",
            Align::Right if !rtl => "<w:jc w:val=\"right\"/>",
            _ => "",
        };
        let graphic = format!(
            "<a:graphicData uri=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\"><wps:wsp><wps:cNvSpPr txBox=\"1\"/>\
             <wps:spPr><a:xfrm{rot}><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/></wps:spPr>\
             <wps:txbx><w:txbxContent><w:p><w:pPr>{}<w:spacing w:before=\"0\" w:after=\"0\" w:line=\"{}\" w:lineRule=\"exact\"/>{side}</w:pPr>{}</w:p></w:txbxContent></wps:txbx>\
             <wps:bodyPr wrap=\"{wrap}\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\" anchor=\"t\"><a:noAutofit/></wps:bodyPr></wps:wsp></a:graphicData>",
            emu(area.right - area.left).max(1),
            emu(area.bottom - area.top).max(1),
            if rtl { "<w:bidi/>" } else { "" },
            tw(pitch).max(20),
            said.join("<w:r><w:br/></w:r>")
        );
        self.hang(&graphic, &area, At::Over)
    }

    pub fn finish(mut self) -> Result<Vec<u8>, String> {
        let section = self.section.take().unwrap_or_default();
        let document = format!(
            "{HEAD}<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"{REL}\" \
             xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
             xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\" xmlns:wps=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\"><w:body>{}{}</w:body></w:document>",
            // A table may not be the last thing before the end.
            self.body,
            format_args!("<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/></w:pPr></w:p>{section}")
        );
        let mut zip = Zip::new();
        frame(
            &mut zip,
            "word/document.xml",
            &[
                ("word/document.xml".into(), "wordprocessingml.document.main"),
                ("word/styles.xml".into(), "wordprocessingml.styles"),
                ("word/settings.xml".into(), "wordprocessingml.settings"),
            ],
        )?;
        zip.add("word/document.xml", document.as_bytes())?;
        zip.add(
            "word/styles.xml",
            format!(
                "{HEAD}<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:docDefaults><w:rPrDefault><w:rPr>\
                 <w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\" w:eastAsia=\"Arial\" w:cs=\"Arial\"/><w:sz w:val=\"20\"/><w:szCs w:val=\"20\"/></w:rPr></w:rPrDefault>\
                 <w:pPrDefault><w:pPr><w:spacing w:before=\"0\" w:after=\"0\"/></w:pPr></w:pPrDefault></w:docDefaults>\
                 <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/></w:style></w:styles>"
            )
            .as_bytes(),
        )?;
        zip.add(
            "word/settings.xml",
            format!(
                "{HEAD}<w:settings xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:compat>\
                 <w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/></w:compat></w:settings>"
            )
            .as_bytes(),
        )?;
        let mut to = vec![("styles", "styles.xml".to_string()), ("settings", "settings.xml".to_string())];
        for (i, (bytes, ext)) in self.media.iter().enumerate() {
            zip.add(&format!("word/media/picture{}.{ext}", i + 1), bytes)?;
            to.push(("image", format!("media/picture{}.{ext}", i + 1)));
        }
        zip.add("word/_rels/document.xml.rels", rels(&to).as_bytes())?;
        zip.finish()
    }
}

fn width(table: &Table, col: usize, span: usize) -> String {
    let wide: f32 = table.cols[col..(col + span).min(table.cols.len())].iter().sum();
    let over = if span > 1 { format!("<w:gridSpan w:val=\"{span}\"/>") } else { String::new() };
    format!("<w:tcW w:w=\"{}\" w:type=\"dxa\"/>{over}", tw(wide))
}

fn spacer(out: &mut String, height: f32) {
    let _ = write!(out, "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"{}\" w:lineRule=\"exact\"/></w:pPr></w:p>", tw(height).max(20));
}

fn para(out: &mut String, p: &Para, gap: f32) {
    *out += "<w:p><w:pPr>";
    if let Some(shade) = p.shade {
        let _ = write!(out, "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>", hex(shade));
    }
    if let [line] = p.lines.as_slice() {
        if line.len() > 1 {
            *out += "<w:tabs>";
            for seg in &line[1..] {
                let at = if p.rtl { line[0].rect.right - seg.rect.right } else { seg.rect.left - line[0].rect.left };
                let _ = write!(out, "<w:tab w:val=\"left\" w:pos=\"{}\"/>", tw(p.indent + at.max(1.0)));
            }
            *out += "</w:tabs>";
        }
    }
    if p.rtl {
        *out += "<w:bidi/>";
    }
    let _ = write!(out, "<w:spacing w:before=\"{}\" w:after=\"0\" w:line=\"{}\" w:lineRule=\"exact\"/>", tw(gap), tw(p.pitch).max(20));
    let first = if p.first < -0.5 {
        format!(" w:hanging=\"{}\"", tw(-p.first))
    } else if p.first > 0.5 {
        format!(" w:firstLine=\"{}\"", tw(p.first))
    } else {
        String::new()
    };
    // One line on the page stays one, though the font here be a little wider: it may reach past its edge.
    let past = match p.lines.as_slice() {
        [line] if matches!(p.align, Align::Left | Align::Justify) => format!(" w:right=\"{}\"", -tw(4.0 + 0.12 * line.iter().map(|s| s.rect.right - s.rect.left).sum::<f32>())),
        _ => String::new(),
    };
    let _ = write!(out, "<w:ind w:left=\"{}\"{past}{first}/>", tw(p.indent));
    let side = match p.align {
        Align::Left => "",
        Align::Center => "<w:jc w:val=\"center\"/>",
        // In a paragraph read from the right, Word calls the far side right as well.
        Align::Right => "<w:jc w:val=\"right\"/>",
        Align::Justify => "<w:jc w:val=\"both\"/>",
    };
    let _ = write!(out, "{side}</w:pPr>{}</w:p>", runs(&p.runs(), p.rtl));
}

fn runs(runs: &[(String, Look)], rtl: bool) -> String {
    let mut out = String::new();
    for (text, look) in runs {
        // A tab is not underlined with the words beside it.
        for (i, text) in text.split('\t').enumerate() {
            if i > 0 {
                out += "<w:r><w:tab/></w:r>";
            }
            if text.is_empty() {
                continue;
            }
            let font = xml(&look.font);
            let _ = write!(out, "<w:r><w:rPr><w:rFonts w:ascii=\"{font}\" w:hAnsi=\"{font}\" w:eastAsia=\"{font}\" w:cs=\"{font}\"/>");
            if look.bold {
                out += "<w:b/><w:bCs/>";
            }
            if look.italic {
                out += "<w:i/><w:iCs/>";
            }
            let size = (look.size * 2.0).round() as i32;
            let _ = write!(out, "<w:color w:val=\"{}\"/>", hex(look.color));
            if look.spread > 0.0 {
                let _ = write!(out, "<w:spacing w:val=\"{}\"/>", tw(look.spread));
            }
            if look.squeeze != 1.0 {
                let _ = write!(out, "<w:w w:val=\"{}\"/>", ((look.squeeze * 100.0).round() as i32).clamp(1, 600));
            }
            let _ = write!(out, "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/>");
            if look.underline {
                out += "<w:u w:val=\"single\"/>";
            }
            if rtl {
                out += "<w:rtl/>";
            }
            out += "</w:rPr>";
            let _ = write!(out, "<w:t xml:space=\"preserve\">{}</w:t>", xml(text));
            out += "</w:r>";
        }
    }
    out
}
