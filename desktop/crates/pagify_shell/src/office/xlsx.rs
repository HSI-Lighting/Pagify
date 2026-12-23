//! The Excel file: a sheet for each page, its tables in real cells and its numbers as numbers.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::layout::{Align, Block, Cell, Kind, Look, Page, Table};
use super::{frame, hex, rels, xml, Zip, HEAD, REL};

#[derive(Default)]
pub struct Xlsx {
    sheets: Vec<(usize, String)>,
    styles: Styles,
}

/// Each look a cell has, once, by its place in the list.
#[derive(Default)]
struct Styles {
    fonts: Vec<String>,
    fills: Vec<String>,
    formats: Vec<String>,
    cells: Vec<String>,
}

fn place(list: &mut Vec<String>, item: String) -> usize {
    list.iter().position(|i| *i == item).unwrap_or_else(|| {
        list.push(item);
        list.len() - 1
    })
}

#[derive(Default)]
struct Sheet {
    rows: Vec<(f32, BTreeMap<usize, String>)>,
    merged: Vec<String>,
    widths: BTreeMap<usize, f32>,
    /// Rows whose one text is too long for its cell: the row, its style and its length in points.
    long: Vec<(usize, f32, f32)>,
    rtl: bool,
}

const MARKS: [&str; 14] = ["AED", "USD", "EUR", "GBP", "SAR", "QAR", "OMR", "KWD", "BHD", "INR", "$", "\u{20AC}", "\u{A3}", "\u{A5}"];

/// A number as Excel holds it, and how it was written. Only what cannot be anything else:
/// `007` is a code and `12-05` a date or a part.
fn number(text: &str) -> Option<(String, String)> {
    let mut text = text.trim();
    let mut mark = String::new();
    if let Some(m) = MARKS.iter().find(|m| text.starts_with(**m)) {
        let rest = &text[m.len()..];
        text = rest.trim_start();
        mark = format!("\"{m}{}\"", if rest.len() > text.len() { " " } else { "" });
    }
    let (minus, digits) = text.strip_prefix(['-', '\u{2212}']).map_or((false, text), |t| (true, t));
    let (percent, digits) = digits.strip_suffix('%').map_or((false, digits), |t| (true, t.trim_end()));
    let (whole, part) = digits.split_once('.').map_or((digits, None), |(w, p)| (w, Some(p)));
    let all = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let groups: Vec<&str> = whole.split(',').collect();
    let grouped = groups.len() > 1;
    if !groups.iter().all(|g| all(g)) || part.is_some_and(|p| !all(p)) || (whole.len() > 1 && whole.starts_with('0')) {
        return None;
    }
    if grouped && (groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3)) {
        return None;
    }
    let plain: String = groups.concat();
    let after = part.map_or(0, str::len);
    if plain.len() + after > 15 {
        return None;
    }
    let mut value: f64 = format!("{plain}.{}", part.unwrap_or("0")).parse().ok()?;
    if percent {
        value /= 100.0;
    }
    if minus {
        value = -value;
    }
    let mut format = format!("{mark}{}", if grouped { "#,##0" } else { "0" });
    if after > 0 {
        let _ = write!(format, ".{}", "0".repeat(after));
    }
    if percent {
        format.push('%');
    }
    Some((value.to_string(), format))
}

/// `0, 27` as `AB1`.
fn name(row: usize, mut col: usize) -> String {
    let mut letters = String::new();
    loop {
        letters.insert(0, (b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    format!("{letters}{}", row + 1)
}

/// Everything a cell says, line by line, and how its first words look.
fn said(blocks: &[Block]) -> (String, Option<Look>, Align) {
    let (mut text, mut look, mut align) = (String::new(), None, Align::Left);
    for block in blocks {
        let next = match &block.kind {
            Kind::Para(p) => {
                if look.is_none() {
                    align = p.align;
                    look = p.runs().into_iter().next().map(|(_, l)| l);
                }
                p.text()
            }
            Kind::Table(t) => {
                let lines: Vec<String> = t
                    .rows
                    .iter()
                    .map(|(_, cells)| {
                        let parts: Vec<String> = cells
                            .iter()
                            .map(|c| {
                                let (text, its, _) = said(&c.blocks);
                                look = look.take().or(its);
                                text
                            })
                            .filter(|t| !t.is_empty())
                            .collect();
                        parts.join(" ")
                    })
                    .collect();
                lines.join("\n")
            }
            _ => continue,
        };
        if !text.is_empty() && !next.is_empty() {
            text.push('\n');
        }
        text += &next.replace('\t', " ");
    }
    (text, look, align)
}

impl Styles {
    fn of(&mut self, look: Option<&Look>, fill: Option<[u8; 3]>, sides: usize, align: Align, wrap: bool, format: &str) -> usize {
        let font = look.map_or(0, |l| {
            let mut font = String::from("<font>");
            font += if l.bold { "<b/>" } else { "" };
            font += if l.italic { "<i/>" } else { "" };
            font += if l.underline { "<u/>" } else { "" };
            // White words are only to be read on the colour they stood on.
            let ink = if fill.is_none() && l.color.iter().all(|c| *c > 200) { [0; 3] } else { l.color };
            let _ = write!(font, "<sz val=\"{}\"/><color rgb=\"FF{}\"/><name val=\"{}\"/></font>", ((l.size * l.squeeze.min(1.0) * 2.0).round() / 2.0).clamp(1.0, 409.0), hex(ink), xml(&l.font));
            place(&mut self.fonts, font) + 1
        });
        let fill = fill.map_or(0, |f| place(&mut self.fills, format!("<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FF{}\"/></patternFill></fill>", hex(f))) + 2);
        let format = if format.is_empty() { 0 } else { place(&mut self.formats, format.into()) + 164 };
        let side = match align {
            Align::Center => " horizontal=\"center\"",
            Align::Right => " horizontal=\"right\"",
            _ => "",
        };
        let wrap = if wrap { " wrapText=\"1\"" } else { "" };
        place(
            &mut self.cells,
            format!(
                "<xf numFmtId=\"{format}\" fontId=\"{font}\" fillId=\"{fill}\" borderId=\"{sides}\" xfId=\"0\" applyNumberFormat=\"1\" applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\" applyAlignment=\"1\">\
                 <alignment vertical=\"center\"{side}{wrap}/></xf>"
            ),
        ) + 1
    }
}

impl Sheet {
    fn put(&mut self, col: usize, text: &str, style: usize, value: Option<&str>) {
        let row = self.rows.len() - 1;
        let at = name(row, col);
        let cell = match value {
            Some(v) => format!("<c r=\"{at}\" s=\"{style}\"><v>{v}</v></c>"),
            None if text.is_empty() => format!("<c r=\"{at}\" s=\"{style}\"/>"),
            // Excel's own limit on one cell.
            None => format!("<c r=\"{at}\" s=\"{style}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", xml(&text.chars().take(32_767).collect::<String>())),
        };
        self.rows[row].1.insert(col, cell);
    }

    fn blocks(&mut self, blocks: &[Block], styles: &mut Styles) {
        for block in blocks {
            // A space on the page stays a space, one row high.
            if block.gap > 14.0 && !self.rows.is_empty() {
                self.rows.push((15.0, BTreeMap::new()));
            }
            match &block.kind {
                Kind::Para(p) => {
                    let look = p.runs().into_iter().next().map(|(_, l)| l);
                    let size = look.as_ref().map_or(10.0, |l| l.size);
                    self.rows.push(((size * 1.35).max(15.0), BTreeMap::new()));
                    let texts: Vec<String> = match p.lines.as_slice() {
                        [line] => line.iter().map(|s| s.text()).collect(),
                        _ => vec![p.text()],
                    };
                    if let [text] = texts.as_slice() {
                        self.long.push((self.rows.len() - 1, text.chars().count() as f32 * size * 0.5, size));
                    }
                    let mut col = 0;
                    for text in &texts {
                        let number = number(text);
                        // A text goes on over the next cell. A number does not: Excel shows ## for it.
                        let wide = text.chars().count() as f32 * size * 0.6 + 8.0;
                        if number.is_some() && wide > self.widths.get(&col).copied().unwrap_or(48.0) {
                            self.widths.insert(col, wide);
                        }
                        let style = styles.of(look.as_ref(), p.shade, 0, Align::Left, false, number.as_ref().map_or("", |n| &n.1));
                        self.put(col, text, style, number.as_ref().map(|n| n.0.as_str()));
                        // The next part goes past the columns this one lies over.
                        let mut left = text.chars().count() as f32 * size * 0.55;
                        while left > 0.0 {
                            left -= self.widths.get(&col).copied().unwrap_or(60.0);
                            col += 1;
                        }
                        col = col.max(1);
                    }
                }
                Kind::Table(t) => self.table(t, styles),
                Kind::Picture { .. } | Kind::Rule { .. } => {}
            }
        }
    }

    fn table(&mut self, table: &Table, styles: &mut Styles) {
        let cells: Vec<&Cell> = table.rows.iter().flat_map(|(_, c)| c).collect();
        // A frame round things, or columns of them, is not a table: what is in it goes one after the other.
        let holds = |c: &&Cell| c.blocks.iter().any(|b| matches!(&b.kind, Kind::Table(t) if t.real));
        // Nor is a few boxes with rows of things in them.
        let stacked = |c: &&Cell| c.blocks.iter().any(|b| matches!(&b.kind, Kind::Table(t) if t.rows.len() > 1));
        let few = cells.iter().filter(|c| !c.blocks.is_empty()).count() < 7;
        if cells.len() == 1 || few && cells.iter().any(stacked) || !table.real && (table.rows.len() == 1 || cells.iter().any(holds)) {
            return cells.iter().for_each(|c| self.blocks(&c.blocks, styles));
        }
        // Columns with nothing in them, not even a line, are only the space between others.
        for (i, wide) in table.cols.iter().enumerate() {
            let col = if self.rtl { table.cols.len() - 1 - i } else { i };
            let most = self.widths.entry(col).or_default();
            *most = most.max(*wide);
        }
        let start = self.rows.len();
        for (height, _) in &table.rows {
            self.rows.push((height.clamp(12.0, 400.0), BTreeMap::new()));
        }
        let end = self.rows.split_off(start);
        let mut kept = end;
        for (r, (_, cells)) in table.rows.iter().enumerate() {
            let mut need = 8.0f32;
            for cell in cells {
                let (text, look, align) = said(&cell.blocks);
                let size = look.as_ref().map_or(10.0, |l| l.size);
                let wide: f32 = table.cols[cell.col..cell.col + cell.span].iter().sum();
                let lines: f32 = text.lines().map(|l| (l.chars().count() as f32 * size * 0.55 / wide.max(10.0)).ceil()).sum();
                need = need.max(lines * size * 1.35 / cell.rows as f32);
                let number = number(&text);
                let sides = (0..4).filter(|i| cell.borders[*i].is_some()).map(|i| 1 << i).sum();
                let style = styles.of(look.as_ref(), cell.shade, sides, align, number.is_none(), number.as_ref().map_or("", |n| &n.1));
                let col = if self.rtl { table.cols.len() - cell.col - cell.span } else { cell.col };
                for down in 0..cell.rows {
                    self.rows.resize_with(start + r + down + 1, Default::default);
                    for over in 0..cell.span {
                        if down + over == 0 {
                            self.put(col, &text, style, number.as_ref().map(|n| n.0.as_str()));
                        } else {
                            self.put(col + over, "", style, None);
                        }
                    }
                    let made = std::mem::take(&mut self.rows[start + r + down].1);
                    kept[r + down].1.extend(made);
                    self.rows.truncate(start);
                }
                if cell.rows * cell.span > 1 {
                    self.merged.push(format!("{}:{}", name(start + r, col), name(start + r + cell.rows - 1, col + cell.span - 1)));
                }
            }
            // As high as on the page, but not where a picture made it high.
            kept[r].0 = kept[r].0.min(2.5 * need + 10.0).max(12.0);
        }
        self.rows.extend(kept);
    }

    fn xml(mut self, styles: &mut Styles) -> String {
        // Long texts go over the width of the sheet, on as many lines as they need.
        let cols = self.widths.keys().last().map_or(8, |c| c + 1).max(2);
        let room: f32 = (0..cols).map(|c| self.widths.get(&c).copied().unwrap_or(60.0).max(20.0)).sum();
        for (row, length, size) in std::mem::take(&mut self.long) {
            if length <= room {
                continue;
            }
            if let Some(cell) = self.rows[row].1.get_mut(&0) {
                // The same style once more, and wrapped.
                let from = cell.find("s=\"").expect("a style") + 3;
                let to = from + cell[from..].find('"').expect("its end");
                let old: usize = cell[from..to].parse().expect("a number");
                let wrapped = styles.cells[old - 1].replace("vertical=\"center\"", "vertical=\"top\" wrapText=\"1\"");
                let new = place(&mut styles.cells, wrapped) + 1;
                cell.replace_range(from..to, &new.to_string());
            }
            self.rows[row].0 = ((1.1 * length / room).ceil() * size * 1.35 + 2.0).min(409.0);
            self.merged.push(format!("{}:{}", name(row, 0), name(row, cols - 1)));
        }
        let mut out = format!("{HEAD}<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetViews><sheetView workbookViewId=\"0\"");
        out += if self.rtl { " rightToLeft=\"1\"/></sheetViews>" } else { "/></sheetViews>" };
        if !self.widths.is_empty() {
            out += "<cols>";
            for (col, wide) in &self.widths {
                let _ = write!(out, "<col min=\"{0}\" max=\"{0}\" width=\"{1:.2}\" customWidth=\"1\"/>", col + 1, (wide / 5.25).clamp(2.0, 100.0));
            }
            out += "</cols>";
        }
        out += "<sheetData>";
        for (i, (height, cells)) in self.rows.iter().enumerate() {
            let _ = write!(out, "<row r=\"{}\" ht=\"{height:.2}\" customHeight=\"1\">", i + 1);
            cells.values().for_each(|c| out += c);
            out += "</row>";
        }
        out += "</sheetData>";
        if !self.merged.is_empty() {
            let _ = write!(out, "<mergeCells count=\"{}\">", self.merged.len());
            for area in &self.merged {
                let _ = write!(out, "<mergeCell ref=\"{area}\"/>");
            }
            out += "</mergeCells>";
        }
        out + "</worksheet>"
    }
}

impl Xlsx {
    pub fn page(&mut self, page: &Page, number: usize) {
        let mut sheet = Sheet { rtl: reads_from_the_right(&page.blocks), ..Default::default() };
        // Once to learn how wide the columns come out, and once more to write on them.
        sheet.blocks(&page.blocks, &mut Styles::default());
        sheet = Sheet { rtl: sheet.rtl, widths: sheet.widths, ..Default::default() };
        sheet.blocks(&page.blocks, &mut self.styles);
        if !page.turned.is_empty() {
            sheet.rows.push((15.0, BTreeMap::new()));
            for (seg, _) in &page.turned {
                sheet.rows.push((15.0, BTreeMap::new()));
                sheet.put(0, &seg.text(), 0, None);
            }
        }
        let made = sheet.xml(&mut self.styles);
        self.sheets.push((number, made));
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        let mut parts = vec![("xl/workbook.xml".to_string(), "spreadsheetml.sheet.main"), ("xl/styles.xml".to_string(), "spreadsheetml.styles")];
        let mut to = Vec::new();
        let mut book = format!("{HEAD}<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"{REL}\"><sheets>");
        for (i, (number, _)) in self.sheets.iter().enumerate() {
            parts.push((format!("xl/worksheets/sheet{}.xml", i + 1), "spreadsheetml.worksheet"));
            to.push(("worksheet", format!("worksheets/sheet{}.xml", i + 1)));
            let _ = write!(book, "<sheet name=\"Page {number}\" sheetId=\"{0}\" r:id=\"rId{0}\"/>", i + 1);
        }
        to.push(("styles", "styles.xml".into()));
        let mut zip = Zip::new();
        frame(&mut zip, "xl/workbook.xml", &parts)?;
        zip.add("xl/workbook.xml", (book + "</sheets></workbook>").as_bytes())?;
        zip.add("xl/_rels/workbook.xml.rels", rels(&to).as_bytes())?;
        for (i, (_, sheet)) in self.sheets.iter().enumerate() {
            zip.add(&format!("xl/worksheets/sheet{}.xml", i + 1), sheet.as_bytes())?;
        }
        let s = &self.styles;
        let formats: String = s.formats.iter().enumerate().map(|(i, f)| format!("<numFmt numFmtId=\"{}\" formatCode=\"{}\"/>", i + 164, xml(f))).collect();
        let formats = if formats.is_empty() { formats } else { format!("<numFmts count=\"{}\">{formats}</numFmts>", s.formats.len()) };
        // Every set of sides a cell can have a line on.
        let borders: String = (0..16)
            .map(|sides| {
                let side = |name: &str, bit: usize| if sides & 1 << bit != 0 { format!("<{name} style=\"thin\"><color auto=\"1\"/></{name}>") } else { format!("<{name}/>") };
                format!("<border>{}{}{}{}<diagonal/></border>", side("left", 0), side("right", 2), side("top", 1), side("bottom", 3))
            })
            .collect();
        zip.add(
            "xl/styles.xml",
            format!(
                "{HEAD}<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">{formats}\
                 <fonts count=\"{}\"><font><sz val=\"10\"/><name val=\"Arial\"/></font>{}</fonts>\
                 <fills count=\"{}\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill>{}</fills>\
                 <borders count=\"16\">{borders}</borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
                 <cellXfs count=\"{}\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>{}</cellXfs></styleSheet>",
                s.fonts.len() + 1,
                s.fonts.concat(),
                s.fills.len() + 2,
                s.fills.concat(),
                s.cells.len() + 1,
                s.cells.concat()
            )
            .as_bytes(),
        )?;
        zip.finish()
    }
}

fn reads_from_the_right(blocks: &[Block]) -> bool {
    fn count(blocks: &[Block], n: &mut (usize, usize)) {
        for block in blocks {
            match &block.kind {
                Kind::Para(p) if p.rtl => n.0 += p.text().len() / 2,
                Kind::Para(p) => n.1 += p.text().len(),
                Kind::Table(t) => t.rows.iter().flat_map(|(_, c)| c).for_each(|c| count(&c.blocks, n)),
                _ => {}
            }
        }
    }
    let mut n = (0, 0);
    count(blocks, &mut n);
    n.0 > n.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_surely_a_number_becomes_one() {
        let is = |text: &str| number(text).map(|(v, f)| format!("{v} {f}"));
        assert_eq!(is("1,234.50").as_deref(), Some("1234.5 #,##0.00"));
        assert_eq!(is("AED 12,000").as_deref(), Some("12000 \"AED \"#,##0"));
        assert_eq!(is("-7").as_deref(), Some("-7 0"));
        assert_eq!(is("5%").as_deref(), Some("0.05 0%"));
        for text in ["007", "0501234567", "12-05", "1,23", "1.2.3", "", "12 pcs", "1234567890123456", "."] {
            assert_eq!(is(text), None, "{text}");
        }
    }

    /// Three amounts of a form came out as `##`, in columns a table above had made narrow.
    #[test]
    fn a_number_on_its_own_gets_a_column_it_fits_in() {
        use super::super::layout::{Look, Para, Seg, Word};
        let said = |text: &str| {
            let look = Look { squeeze: 1.0, font: "Arial".into(), size: 10.0, bold: false, italic: false, underline: false, spread: 0.0, color: [0; 3] };
            let rect = pdf_core::document::Rect { left: 0.0, top: 0.0, right: 50.0, bottom: 10.0 };
            let word = Word { text: text.into(), rect, base: 8.0, look, seq: 0, blank_before: true, object: None };
            let lines = vec![vec![Seg::of(vec![word])]];
            Block { gap: 0.0, kind: Kind::Para(Para { lines, align: Align::Left, rtl: false, indent: 0.0, first: 0.0, pitch: 12.0, shade: None }) }
        };
        let mut sheet = Sheet { widths: BTreeMap::from([(0, 25.0)]), ..Default::default() };
        sheet.blocks(&[said("a text of some length")], &mut Styles::default());
        assert_eq!(sheet.widths[&0], 25.0);
        sheet.blocks(&[said("1,200.00")], &mut Styles::default());
        assert!(sheet.widths[&0] > 50.0);
    }

    #[test]
    fn cells_are_named_as_excel_names_them() {
        assert_eq!([name(0, 0), name(9, 25), name(0, 26), name(0, 702)], ["A1", "Z10", "AA1", "AAA1"]);
    }
}
