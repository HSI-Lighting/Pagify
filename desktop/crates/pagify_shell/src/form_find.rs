//! A form made to be printed, read for the places that are to be filled in: empty cells
//! and boxes, lines to write on, and squares and circles to tick.
//!
//! None of it is marked as such in the file. What tells a blank from a decoration is
//! that something beside it says what goes there, so a line or a cell with no such
//! words is left alone.

use pdf_core::document::{DrawnKind, PageCharacters, PageShape, Rect};
use pdf_core::pdf::form::FieldKind;

use crate::office::layout::{bounds, grids, parted, sort_shapes, Grid};
use crate::Session;

type Box4 = [f32; 4];
type Run = (String, Box4);

/// A place on a page that is there to be filled in.
#[derive(Debug, Clone, PartialEq)]
pub struct Blank {
    pub kind: FieldKind,
    /// One, or a circle for each choice.
    pub rects: Vec<Box4>,
    /// The words beside it.
    pub label: String,
    pub date: bool,
    /// Room for more than one line.
    pub lines: bool,
    /// A box for each of so many letters.
    pub comb: Option<usize>,
}

/// What a page has that says where its blanks are.
#[derive(Default)]
struct Sheet {
    width: f32,
    height: f32,
    shapes: Vec<PageShape>,
    words: Vec<Run>,
    /// `_____` and `.....`, and whether they are parted as a date is.
    typed: Vec<(Box4, bool)>,
    /// Letters that are a square or a circle to tick.
    squares: Vec<Box4>,
    circles: Vec<Box4>,
    pictures: Vec<Box4>,
    /// Where the page has fields already.
    taken: Vec<Box4>,
}

/// The blanks of a page, from the top down. None where a field already is.
pub fn blanks(session: &Session, page: usize, taken: Vec<Box4>) -> pdf_core::Result<Vec<Blank>> {
    let size = session.page_sizes()?[page];
    let mut sheet = Sheet { width: size.width_pt, height: size.height_pt, taken, ..Sheet::default() };
    sheet.shapes = session.page_shapes(page)?;
    // ponytail: a page of so many shapes is a drawing, not a form. The busiest
    // form met had 200; a floor plan has 15,000 and a brochure with drawings 2,500.
    if sheet.shapes.len() > 2_000 {
        return Ok(Vec::new());
    }
    sheet.read_letters(&session.raw_characters(page)?);
    let names = session.run_font_names(page).unwrap_or_default();
    for run in session.text_runs(page)? {
        let of_signs = names.get(&run.object).is_some_and(|n| n.to_lowercase().contains("wingdings"));
        if of_signs && matches!(run.text.trim(), "o" | "q" | "\u{A8}") {
            let r = [run.rect.left, run.rect.top, run.rect.right, run.rect.bottom];
            sheet.words.retain(|(_, w)| !holds(&grown(&r, 1.0), middle(w)));
            sheet.squares.push(square(r));
        }
    }
    let drawn = session.drawn_objects(page).unwrap_or_default();
    sheet.pictures = drawn.iter().filter(|d| d.kind == DrawnKind::Picture).map(|d| of(&d.rect)).collect();
    Ok(sheet.blanks())
}

fn of(r: &Rect) -> Box4 {
    [r.left, r.top, r.right, r.bottom]
}
fn wide(r: &Box4) -> f32 {
    r[2] - r[0]
}
fn high(r: &Box4) -> f32 {
    r[3] - r[1]
}
fn middle(r: &Box4) -> (f32, f32) {
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}
fn grown(r: &Box4, by: f32) -> Box4 {
    [r[0] - by, r[1] - by, r[2] + by, r[3] + by]
}
fn holds(r: &Box4, (x, y): (f32, f32)) -> bool {
    x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3]
}
fn meet(a: &Box4, b: &Box4) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}
/// The largest square in the middle of a box.
fn square(r: Box4) -> Box4 {
    let ((x, y), half) = (middle(&r), wide(&r).min(high(&r)) / 2.0);
    [x - half, y - half, x + half, y + half]
}

/// Of a size to be ticked.
fn is_small(r: &Box4) -> bool {
    let (w, h) = (wide(r), high(r));
    w.min(h) >= 5.5 && w.max(h) <= 20.0 && (w - h).abs() <= 0.25 * w.max(h)
}

/// Words that can say what goes somewhere, and not a measure, a mark or a whole paragraph.
fn is_a_name(words: &str) -> bool {
    let letters = words.chars().filter(|c| c.is_alphabetic()).count();
    let digits = words.chars().filter(char::is_ascii_digit).count();
    let word = words.split(|c: char| !c.is_alphabetic()).any(|w| w.chars().count() > 1);
    word && letters > digits && words.chars().count() <= 80
}

fn ends_as_a_label(words: &str) -> bool {
    words.trim_end().ends_with([':', '\u{FF1A}'])
}

impl Sheet {
    fn read_letters(&mut self, letters: &PageCharacters) {
        let mut all: Vec<(char, Box4)> = Vec::new();
        let mut unit = 0;
        for c in letters.text.chars() {
            let at = unit * 4;
            unit += c.len_utf16();
            let Some(b) = letters.boxes.get(at..at + 4) else { break };
            all.push((c, [b[0], b[1], b[2], b[3]]));
        }
        let level = |a: &Box4, b: &Box4| (middle(a).1 - middle(b).1).abs() < 0.5 * high(a).min(high(b)).max(2.0);
        let mut word: Option<Run> = None;
        let mut n = 0;
        while n < all.len() {
            let (c, r) = all[n];
            // Letters stand for these in the fonts that have them.
            let ticks = matches!(c, '\u{2610}' | '\u{25A1}' | '\u{274F}' | '\u{2751}' | '\u{F06F}' | '\u{F071}' | '\u{F0A8}');
            if ticks || matches!(c, '\u{25CB}' | '\u{25EF}') {
                self.words.extend(word.take());
                // A letter's box is as high as its line, 1.15 of the size in most fonts.
                let size = high(&r) / 1.15;
                let side = wide(&r).min(0.85 * size).max(6.0) / 2.0;
                let (x, y) = (middle(&r).0, r[3] - 0.57 * size);
                let into = if ticks { &mut self.squares } else { &mut self.circles };
                into.push([x - side, y - side, x + side, y + side]);
                n += 1;
                continue;
            }
            // `[  ]` and `(  )`.
            if let Some(shut) = match c { '[' => Some(']'), '(' => Some(')'), _ => None } {
                let next = all[n + 1..].iter().position(|(c, _)| !c.is_whitespace()).map(|by| n + 1 + by);
                if let Some(m) = next.filter(|m| all[*m].0 == shut && level(&r, &all[*m].1) && (3.0..=20.0).contains(&(all[*m].1[0] - r[2]))) {
                    self.words.extend(word.take());
                    self.squares.push(square([r[0], r[1], all[m].1[2], r[3]]));
                    n = m + 1;
                    continue;
                }
            }
            if matches!(c, '_' | '.' | '\u{2026}') {
                let (mut end, mut last, mut many, mut parts, mut to) = (n, n, 0, 1, r);
                while let Some((d, q)) = all.get(end).filter(|(_, q)| level(&r, q) || wide(q) == 0.0) {
                    if *d == c {
                        // As far as from one letter of a row to the next, and no further.
                        if q[0] - to[2] > 2.5 * wide(&r).max(4.0) {
                            break;
                        }
                        (many, last, to) = (many + 1, end, *q);
                    } else if matches!(d, '/' | '-') && many > 1 && end == last + 1 {
                        let on = all[end + 1..].iter().find(|(c, _)| !c.is_whitespace());
                        if on.is_none_or(|(d, _)| *d != c) {
                            break;
                        }
                        (parts, last, to) = (parts + 1, end, *q);
                    } else if !d.is_whitespace() || matches!(d, '\n' | '\r') {
                        break;
                    }
                    end += 1;
                }
                let after = all[last + 1..].iter().take_while(|(_, q)| level(&r, q) || wide(q) == 0.0).find(|(c, _)| !c.is_whitespace());
                // Dots that lead to a number are the contents of a book.
                let leads = c != '_' && after.is_some_and(|(c, _)| c.is_ascii_digit());
                let enough = match c { '_' => to[2] - r[0] >= 18.0, '.' => many >= 8, _ => many >= 3 };
                if many >= if c == '\u{2026}' { 3 } else { 4 } {
                    self.words.extend(word.take());
                    if enough && !leads {
                        let size = high(&r) / 1.15;
                        self.typed.push(([r[0], r[3] - 1.1 * size, to[2], r[3] - 0.12 * size], parts > 1));
                    }
                    n = last + 1;
                    continue;
                }
            }
            n += 1;
            // The last are what drawings made of letters come out as.
            if c.is_whitespace() || c.is_control() || matches!(c, '\u{FFFE}' | '\u{FEFF}' | '\u{870}'..='\u{8FF}' | '\u{E000}'..='\u{F8FF}') {
                self.words.extend(word.take());
                continue;
            }
            match &mut word {
                Some((words, q)) if level(q, &r) && r[0] - q[2] < 0.5 * high(&r) && q[0] - r[2] < 0.5 * high(&r) => {
                    words.push(c);
                    *q = [q[0].min(r[0]), q[1].min(r[1]), q[2].max(r[2]), q[3].max(r[3])];
                }
                _ => self.words.extend(word.replace((c.into(), r))),
            }
        }
        self.words.extend(word);
    }

    /// Words put together as they are read.
    fn said_by(&self, which: &[usize]) -> String {
        let mut words: Vec<&Run> = which.iter().map(|n| &self.words[*n]).collect();
        words.sort_by(|a, b| a.1[1].total_cmp(&b.1[1]));
        let mut lines: Vec<Vec<&Run>> = Vec::new();
        for word in words {
            match lines.last_mut().filter(|l| middle(&word.1).1 < l[0].1[3]) {
                Some(line) => line.push(word),
                None => lines.push(vec![word]),
            }
        }
        for line in &mut lines {
            line.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        }
        lines.iter().flatten().map(|(s, _)| s.as_str()).collect::<Vec<_>>().join(" ")
    }

    fn blanks(&self) -> Vec<Blank> {
        let mut squares = self.squares.clone();
        // One circle on a line is the mark of a list.
        let mut circles: Vec<Box4> = self.circles.iter().filter(|r| self.circles.iter().filter(|q| (q[1] - r[1]).abs() < 4.0).count() > 1).copied().collect();
        // Drawn squares and circles are taken out, so that one near a table is not taken for a part of it.
        let mut others = Vec::new();
        for (n, shape) in self.shapes.iter().enumerate() {
            let Some(r) = bounds(shape).map(|r| of(&r)).filter(is_small).filter(|_| shape.stroke.or(shape.fill).is_some()) else {
                others.push(shape.clone());
                continue;
            };
            if self.is_dark(middle(&r)) {
                continue;
            }
            let sides: f32 = shape.contours.iter().flat_map(|c| c.windows(2)).map(|p| ((p[0].x - p[1].x).abs(), (p[0].y - p[1].y).abs())).filter(|(x, y)| x.min(*y) <= 0.7).map(|(x, y)| x.max(y)).sum();
            let into = if sides > 1.4 * (wide(&r) + high(&r)) {
                &mut squares
            } else if shape.curved && shape.contours.len() < 3 && !self.crowded(n, &r) {
                &mut circles
            } else {
                others.push(shape.clone());
                continue;
            };
            // One drawn twice, for its paper and its edge.
            if !into.iter().any(|q| holds(q, middle(&r)) && holds(&r, middle(q))) {
                into.push(r);
            }
        }
        let (lines, drawings) = sort_shapes(&others, self.width, self.height);
        let grids = grids(&lines);
        // A square made of four lines.
        for g in grids.iter().filter(|g| g.xs.len() == 2 && g.ys.len() == 2 && is_small(&of(&g.rect))) {
            if !self.is_dark(middle(&of(&g.rect))) && g.level.iter().any(|l| l.ink.is_some()) {
                squares.push(of(&g.rect));
            }
        }
        squares.retain(|r| !self.words.iter().any(|(_, w)| holds(r, middle(w))));
        let ticked: Vec<Box4> = squares.iter().chain(&circles).copied().collect();
        let small = |r: &Box4| ticked.iter().any(|q| holds(r, middle(q)));

        let mut found: Vec<Blank> = Vec::new();
        // Every place to write on, so that the words before one are not taken for those of the next.
        let mut places: Vec<Box4> = ticked.iter().copied().chain(self.typed.iter().map(|(r, _)| *r)).collect();

        // Lines to write on: those no table is made of.
        let mut write_on: Vec<(Box4, bool)> = self.typed.clone();
        for l in &lines.level {
            let of_table = |g: &Grid| g.level.iter().any(|o| (o.at - l.at).abs() < 0.1 && o.from <= l.from && o.to >= l.to);
            if l.ink.is_some() && l.to - l.from >= 25.0 && !grids.iter().any(of_table) {
                write_on.push(([l.from, l.at - 16.0, l.to, l.at - 0.5], false));
            }
        }
        write_on.sort_by(|a, b| a.0[3].total_cmp(&b.0[3]).then(a.0[0].total_cmp(&b.0[0])));
        let mut above: Vec<(Box4, String)> = Vec::new();
        let bases: Vec<Box4> = write_on.iter().map(|(r, _)| *r).collect();
        for (mut r, parted) in write_on {
            // What stands on the line already: only its name, or it is no blank.
            let on: Vec<usize> = (0..self.words.len()).filter(|n| {
                let (_, w) = &self.words[*n];
                w[2] > r[0] + 1.0 && w[0] < r[2] - 1.0 && w[3] > r[3] - 9.0 && middle(w).1 < r[3]
            }).collect();
            let mut own = None;
            if !on.is_empty() {
                let end = on.iter().map(|n| self.words[*n].1[2]).fold(r[0], f32::max);
                let words = self.said_by(&on);
                if !ends_as_a_label(&words) || r[2] - end < 25.0 {
                    continue;
                }
                (r[0], own) = (end + 3.0, Some(words));
            }
            // Up to the words or the line over it.
            let over = self.words.iter().map(|(_, w)| w).filter(|w| middle(w).1 < r[1].max(r[3] - 9.0)).map(|w| (w, w[3]));
            let over = over.chain(bases.iter().filter(|b| b[3] < r[3] - 4.0).map(|b| (b, b[3] + 0.5)));
            r[1] = over.filter(|(w, _)| w[2] > r[0] && w[0] < r[2]).map(|(_, low)| low.min(r[3] - 1.0)).fold(r[1], f32::max);
            if high(&r) < 7.0 || self.pictures.iter().any(|p| holds(p, middle(&r)) && wide(p) < 0.9 * self.width) {
                continue;
            }
            let label = own.or_else(|| beside(&r, true, 40.0, &self.words, &places)).or_else(|| self.caption(&r));
            // Another line of the same answer.
            let label = label.or_else(|| {
                above.iter().rev().find(|(a, _)| (8.0..36.0).contains(&(r[3] - a[3])) && (a[2] - r[2]).abs() < 4.0 && r[0] < a[0] + 4.0).map(|(_, l)| l.clone())
            });
            let Some(label) = label else { continue };
            above.push((r, label.clone()));
            places.push(r);
            found.push(written(r, label, parted));
        }

        for g in &grids {
            self.cells(g, &grids, &|r| small(r) || drawings.iter().any(|d| holds(r, middle(&of(d)))) || bases.iter().any(|b| holds(r, middle(b))), &mut squares, &mut found);
        }

        // A row of boxes is one answer, a letter in each.
        let mut rows: Vec<Vec<Box4>> = Vec::new();
        squares.sort_by(|a, b| a[0].total_cmp(&b[0]));
        for r in squares {
            let next = |row: &&mut Vec<Box4>| {
                let last = row[row.len() - 1];
                let gap = r[0] - last[2];
                (r[1] - last[1]).abs() < 2.0 && (wide(&r) - wide(&last)).abs() < 2.0 && gap > -2.0 && gap < 0.5 * wide(&r)
            };
            match rows.iter_mut().find(next) {
                Some(row) => row.push(r),
                None => rows.push(vec![r]),
            }
        }
        for row in rows {
            let (first, last) = (row[0], row[row.len() - 1]);
            if row.len() > 2 {
                let gap = (last[0] - first[0]) / (row.len() - 1) as f32 - wide(&first);
                let r = [first[0] - gap / 2.0, first[1], last[2] + gap / 2.0, last[3]];
                let label = label_beside(FieldKind::Text, r, &self.words, &places).unwrap_or_default();
                found.push(Blank { kind: FieldKind::Text, rects: vec![r], label, date: false, lines: false, comb: Some(row.len()) });
                continue;
            }
            for r in row {
                let label = label_beside(FieldKind::Check, r, &self.words, &places).unwrap_or_default();
                found.push(Blank { kind: FieldKind::Check, rects: vec![r], label, date: false, lines: false, comb: None });
            }
        }
        for group in choices(circles) {
            let first = group[0];
            let column = group.len() > 1 && (group[1][0] - first[0]).abs() < 4.0;
            let left = || beside(&first, true, 150.0, &self.words, &places);
            let over = || over(&first, &self.words);
            let label = if column { over().or_else(left) } else { left().or_else(over) }.unwrap_or_default();
            found.push(Blank { kind: FieldKind::Radio, rects: group, label, date: false, lines: false, comb: None });
        }
        found.retain(|b| is_a_name(&b.label));
        found.retain(|b| !b.rects.iter().any(|r| self.taken.iter().any(|t| meet(r, t))));
        // Line by line, which is how Tab goes through them.
        found.sort_by(|a, b| middle(&a.rects[0]).1.total_cmp(&middle(&b.rects[0]).1));
        let mut lines: Vec<Vec<Blank>> = Vec::new();
        for b in found {
            let same = |line: &&mut Vec<Blank>| (middle(&b.rects[0]).1 - middle(&line[0].rects[0]).1) < 0.5 * high(&b.rects[0]).min(high(&line[0].rects[0]));
            match lines.last_mut().filter(same) {
                Some(line) => line.push(b),
                None => lines.push(vec![b]),
            }
        }
        for line in &mut lines {
            line.sort_by(|a, b| a.rects[0][0].total_cmp(&b.rects[0][0]));
        }
        lines.into_iter().flatten().collect()
    }

    /// The empty cells of a table or a box that have something to say what goes there.
    fn cells(&self, g: &Grid, all: &[Grid], busy: &dyn Fn(&Box4) -> bool, squares: &mut Vec<Box4>, found: &mut Vec<Blank>) {
        struct Cell {
            row: usize,
            col: usize,
            r: Box4,
            words: Vec<usize>,
            said: String,
            blank: bool,
        }
        let (cols, rows) = (g.xs.len() - 1, g.ys.len() - 1);
        if cols * rows > 5000 || is_small(&of(&g.rect)) {
            return;
        }
        let mut cells: Vec<Cell> = Vec::new();
        let mut seen = vec![false; cols * rows];
        for (row, col) in (0..rows).flat_map(|row| (0..cols).map(move |col| (row, col))) {
            if seen[row * cols + col] {
                continue;
            }
            let (mut c, mut b) = (col + 1, row + 1);
            while c < cols && parted(&g.upright, g.xs[c], g.ys[row], g.ys[row + 1]).is_none() {
                c += 1;
            }
            while b < rows && parted(&g.level, g.ys[b], g.xs[col], g.xs[col + 1]).is_none() {
                b += 1;
            }
            for (row, col) in (row..b).flat_map(|row| (col..c).map(move |col| (row, col))) {
                seen[row * cols + col] = true;
            }
            let r = [g.xs[col], g.ys[row], g.xs[c], g.ys[b]];
            // Open on a side, it is only room between lines.
            let shut = parted(&g.upright, r[0], r[1], g.ys[row + 1]).is_some()
                && parted(&g.upright, r[2], r[1], g.ys[row + 1]).is_some()
                && parted(&g.level, r[1], r[0], g.xs[col + 1]).is_some()
                && parted(&g.level, r[3], r[0], g.xs[col + 1]).is_some();
            let words: Vec<usize> = (0..self.words.len()).filter(|n| holds(&r, middle(&self.words[*n].1))).collect();
            let blank = shut
                && words.is_empty()
                && !busy(&r)
                && !self.is_dark(middle(&r))
                && wide(&r) * high(&r) < 0.5 * self.width * self.height
                && !self.pictures.iter().any(|p| holds(&r, middle(p)) || (holds(p, middle(&r)) && wide(p) < 0.9 * self.width))
                && !all.iter().any(|o| !std::ptr::eq(o, g) && holds(&r, middle(&of(&o.rect))));
            let said = self.said_by(&words);
            cells.push(Cell { row, col, r, words, said, blank });
        }
        // One row of narrow cells is a letter in each.
        let narrow = |c: &Cell| c.blank && wide(&c.r) <= 26.0 && wide(&c.r) >= 6.0 && high(&c.r) >= 7.0;
        if rows == 1 && cells.iter().filter(|c| narrow(c)).count() > 2 {
            squares.extend(cells.iter().filter(|c| narrow(c)).map(|c| c.r));
            cells.iter_mut().for_each(|c| c.blank &= !(6.0..=26.0).contains(&wide(&c.r)));
        }
        // Its first row says what is in each column.
        let top = || cells.iter().filter(|c| c.row == 0);
        let headed = rows > 1 && top().count() > 2 && top().all(|c| c.col == 0 || (!c.said.is_empty() && !ends_as_a_label(&c.said)));
        // Or a row of its own just over it does.
        let same = |o: &&Grid| o.xs.len() == g.xs.len() && o.xs.iter().zip(&g.xs).all(|(a, b)| (a - b).abs() < 3.0);
        let apart = all.iter().filter(|_| cols > 1 && !headed).filter(same).find(|o| (0.0..25.0).contains(&(g.rect.top - o.rect.bottom)) && o.ys.len() == 2);
        for n in 0..cells.len() {
            let Cell { row, col, r, .. } = cells[n];
            let inner = [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0];
            if cells[n].blank {
                if wide(&r) < 12.0 || high(&r) < 7.0 {
                    continue;
                }
                let level = |c: &&Cell| c.r[1] < middle(&r).1 && c.r[3] > middle(&r).1;
                let left = |c: &&Cell| c.col < col && !c.said.is_empty();
                let near = cells.iter().filter(level).filter(left).max_by_key(|c| c.col).map(|c| c.said.clone());
                let up = cells.iter().filter(|c| c.r[0] < middle(&r).0 && c.r[2] > middle(&r).0);
                let up = up.filter(|c| c.row < row && !c.said.is_empty()).max_by_key(|c| c.row).map(|c| c.said.clone());
                let label = if (headed && row > 0) || apart.is_some() {
                    let over = |o: &Grid| {
                        let r = [r[0], o.rect.top, r[2], o.rect.bottom];
                        self.said_by(&(0..self.words.len()).filter(|n| holds(&r, middle(&self.words[*n].1))).collect::<Vec<_>>())
                    };
                    let head = apart.map(over).or_else(|| cells.iter().find(|c| c.row == 0 && c.r[0] < middle(&r).0 && c.r[2] > middle(&r).0).map(|c| c.said.clone())).unwrap_or_default();
                    let row = cells.iter().filter(level).filter(left).min_by_key(|c| c.col).map(|c| c.said.clone()).unwrap_or_default();
                    Some(if row.chars().any(char::is_alphabetic) { format!("{row} {head}") } else { format!("{head} {row}") })
                } else {
                    near.or(up).or_else(|| label_beside(FieldKind::Text, r, &self.words, &[]).filter(|_| rows == 1))
                };
                let label = label.filter(|l| !l.trim().is_empty());
                if let Some(label) = label {
                    found.push(written(inner, label, false));
                }
                continue;
            }
            // Its name is in the cell with the room for the answer.
            let cell = &cells[n];
            if cell.words.is_empty() || busy(&r) || cell.said.chars().count() > 60 || cells.iter().any(|c| c.row == row && c.col > col && c.blank) {
                continue;
            }
            let boxes = || cell.words.iter().map(|n| self.words[*n].1);
            let (top, low) = (boxes().map(|b| b[1]).fold(f32::MAX, f32::min), boxes().map(|b| b[3]).fold(0.0, f32::max));
            let end = boxes().map(|b| b[2]).fold(0.0, f32::max);
            let one_line = low - top < 1.7 * boxes().map(|b| high(&b)).fold(0.0, f32::max);
            let labelled = ends_as_a_label(&cell.said);
            // Words beside it reach as far down: a row of a table, and not a form.
            let beside_reach = cells.iter().filter(|c| c.row == row).flat_map(|c| &c.words).any(|n| middle(&self.words[*n].1).1 > low);
            let small = boxes().all(|b| high(&b) <= 13.0);
            if one_line && r[3] - low >= 11.0 && low - r[1] < 0.6 * high(&r) && (labelled || (small && !beside_reach)) {
                found.push(written([inner[0], low, inner[2], inner[3]], cell.said.clone(), false));
            } else if one_line && labelled && r[2] - end >= 30.0 {
                found.push(written([end + 3.0, inner[1], inner[2], inner[3]], cell.said.clone(), false));
            }
        }
    }

    /// Whether what is painted here is too dark to write on.
    fn is_dark(&self, at: (f32, f32)) -> bool {
        // The first of them is the last that was drawn.
        let over = self.shapes.iter().find(|s| s.fill.is_some() && bounds(s).is_some_and(|r| holds(&of(&r), at)));
        over.and_then(|s| s.fill).is_some_and(|c| (u32::from(c.r) * 3 + u32::from(c.g) * 6 + u32::from(c.b)) / 10 < 170)
    }

    /// Whether other shapes stand close about this one: it is a part of a drawing.
    fn crowded(&self, n: usize, r: &Box4) -> bool {
        let near = grown(r, 3.0);
        let about = |s: &PageShape| bounds(s).map(|q| of(&q)).is_some_and(|q| meet(&near, &q) && wide(&q) < 60.0 && high(&q) < 60.0 && !(holds(&q, middle(r)) && holds(r, middle(&q))));
        self.shapes.iter().enumerate().any(|(m, s)| m != n && about(s))
    }

    /// The words close under a line, as under one to sign on.
    fn caption(&self, r: &Box4) -> Option<String> {
        let under = |w: &Box4| w[1] > r[3] - 4.0 && middle(w).1 > r[3] && w[1] < r[3] + 9.0 && w[2] > r[0] - 15.0 && w[0] < r[2] + 15.0;
        let which: Vec<usize> = (0..self.words.len()).filter(|n| under(&self.words[*n].1)).collect();
        let span = which.iter().map(|n| self.words[*n].1).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
        let words = self.said_by(&which);
        // A line across the page parts one thing from the next, and a number under a short one is a footnote's.
        let is = wide(r) < 0.6 * self.width && wide(&span) < wide(r) + 20.0 && words.chars().count() <= 60 && !words.starts_with(|c: char| c.is_ascii_digit());
        is.then_some(words)
    }
}

/// A place to write in, to sign in, or to put a date in, as its label says.
fn written(r: Box4, label: String, parted: bool) -> Blank {
    let label = label.trim_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '*' | '_' | '.' | '\u{FF1A}')).to_owned();
    let low = label.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // Of a sentence, only its end says what is asked for.
    let words = if words.len() > 6 { &words[words.len() - 2..] } else { &words[..] };
    let says = |any: &[&str]| words.iter().any(|w| any.contains(w));
    let date = parted || says(&["date", "dated", "dob", "\u{62A}\u{627}\u{631}\u{64A}\u{62E}", "\u{627}\u{644}\u{62A}\u{627}\u{631}\u{64A}\u{62E}"]);
    let signs = !date && says(&["signature", "signatures", "signed", "sign", "\u{62A}\u{648}\u{642}\u{64A}\u{639}", "\u{627}\u{644}\u{62A}\u{648}\u{642}\u{64A}\u{639}"]);
    let kind = if signs { FieldKind::Signature } else { FieldKind::Text };
    Blank { kind, rects: vec![r], label, date, lines: !date && !signs && high(&r) > 34.0, comb: None }
}

/// Circles that are choices of one thing: those in a row, or else those in a column.
fn choices(mut circles: Vec<Box4>) -> Vec<Vec<Box4>> {
    circles.sort_by(|a, b| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
    let mut rows: Vec<Vec<Box4>> = Vec::new();
    for r in circles {
        match rows.iter_mut().find(|row| (row[0][1] - r[1]).abs() < 4.0) {
            Some(row) => row.push(r),
            None => rows.push(vec![r]),
        }
    }
    let mut out: Vec<Vec<Box4>> = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let alone = row.len() == 1;
        let on = |g: &&mut Vec<Box4>| {
            let last = g[g.len() - 1];
            (last[0] - row[0][0]).abs() < 4.0 && row[0][1] - last[1] < 36.0 && (g.len() == 1 || (g[0][0] - last[0]).abs() < 4.0)
        };
        match out.iter_mut().find(on).filter(|_| alone) {
            Some(group) => group.extend(row),
            None => out.push(row),
        }
    }
    out
}

/// The words that say what a field is for: just left of it, for a box just right of it,
/// or else just above.
pub fn label_beside(kind: FieldKind, r: Box4, runs: &[Run], others: &[Box4]) -> Option<String> {
    match kind {
        FieldKind::Check => beside(&r, false, 150.0, runs, others).or_else(|| beside(&r, true, 150.0, runs, others)).or_else(|| over(&r, runs)),
        _ => beside(&r, true, 150.0, runs, others).or_else(|| over(&r, runs)),
    }
}

/// The words on a field's own line, the first of them no further off than this.
fn beside(&[l, t, r, b]: &Box4, left: bool, reach: f32, runs: &[Run], others: &[Box4]) -> Option<String> {
    // On the line that the field's top, middle or bottom is on.
    let level = |q: &Box4| (q[1] + q[3]) / 2.0 > t - 2.0 && (q[1] + q[3]) / 2.0 < b + 2.0;
    let mut from = if left { l } else { r };
    let mut near: Vec<&Run> = runs.iter().filter(|(s, q)| !s.trim().is_empty() && level(q) && if left { q[2] <= l + 3.0 } else { q[0] >= r - 3.0 }).collect();
    near.sort_by(|a, b| if left { b.1[2].total_cmp(&a.1[2]) } else { a.1[0].total_cmp(&b.1[0]) });
    // The first line only, of a field several lines high.
    let first = near.first()?.1;
    let mut parts: Vec<(&str, Box4)> = Vec::new();
    for (words, q) in near {
        let tall = (q[3] - q[1]).max(4.0);
        let gap = if left { from - q[2] } else { q[0] - from };
        // After a box, the words of the next question may follow close on its own.
        let most = if parts.is_empty() { reach } else { tall * if left { 1.6 } else { 0.55 } };
        let between = |o: &Box4| level(o) && if left { o[0] >= q[2] - 2.0 && o[2] <= from + 2.0 } else { o[2] <= q[0] + 2.0 && o[0] >= from - 2.0 };
        if (q[1] - first[1]).abs() > tall * 0.7 {
            continue;
        }
        if gap > most || others.iter().any(between) {
            break;
        }
        parts.push((words, *q));
        from = if left { q[0] } else { q[2] };
    }
    if left {
        parts.reverse();
    }
    said(&parts)
}

/// The words just above a field.
fn over(&[l, t, r, _]: &Box4, runs: &[Run]) -> Option<String> {
    let above = |q: &Box4| q[3] <= t + 3.0 && q[3] > t - 18.0 && q[2] > l - 2.0 && q[0] < r + 2.0;
    let mut near: Vec<(&str, Box4)> = runs.iter().filter(|(s, q)| !s.trim().is_empty() && above(q)).map(|(s, q)| (s.as_str(), *q)).collect();
    near.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
    said(&near)
}

/// Runs of words, left to right, as one.
fn said(parts: &[(&str, [f32; 4])]) -> Option<String> {
    let mut out = String::new();
    let mut end = f32::MAX;
    for (words, q) in parts {
        if q[0] - end > (q[3] - q[1]) * 0.12 {
            out.push(' ');
        }
        out.push_str(words);
        end = q[2];
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let out = out.trim_matches(|c: char| matches!(c, ':' | '*' | '_' | '.' | ' ' | '\u{FF1A}')).to_owned();
    (!out.is_empty()).then_some(out)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn found(page: usize) -> Vec<Blank> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../rust/pdf_core/fixtures/paper-form.pdf");
        let session = Session::open(path).expect("fixture");
        blanks(&session, page, Vec::new()).expect("blanks")
    }

    #[test]
    fn a_printed_form_is_read_for_its_blanks() {
        let all = found(0);
        let of = |label: &str| all.iter().filter(|b| b.label == label).collect::<Vec<_>>();
        let one = |label: &str| {
            let here = of(label);
            assert_eq!(here.len(), 1, "{label}: {all:#?}");
            here[0]
        };
        assert_eq!(all.len(), 21, "{all:#?}");
        // Lines, drawn and typed.
        assert_eq!(one("Full name").rects, [[105.0, 76.0, 300.0, 91.5]]);
        assert!(one("Date").date && one("Date of birth").date && !one("Company").date);
        assert_eq!(of("Comments").len(), 3);
        assert_eq!((one("Signature").kind, one("Signature").rects[0][2]), (FieldKind::Signature, 220.0));
        // Boxes to tick, one circle for each choice, and a box for each letter.
        assert!(["Design", "Supply", "Install"].iter().all(|l| one(l).kind == FieldKind::Check));
        assert_eq!((one("Gender").kind, one("Gender").rects.len()), (FieldKind::Radio, 2));
        assert_eq!((one("Passport no").comb, one("Passport no").rects[0]), (Some(8), [120.0, 198.0, 248.0, 214.0]));
        // A table by its row and its column; a cell that says something is left alone.
        one("Downlight Colour");
        one("Spotlight Finish");
        assert!(of("Spotlight Colour").is_empty());
        // With the name in the same box: beside it, or under it.
        assert!(one("Telephone").rects[0][0] > 350.0 && one("Email address").rects[0][1] > 320.0);
        assert!(one("Remarks").lines);
    }

    #[test]
    fn what_only_looks_like_a_blank_is_left_alone() {
        // Rules under headings and over footnotes, a full table and a box with nothing to say for it.
        assert_eq!(found(1), []);
        let taken: Vec<Box4> = found(0).into_iter().flat_map(|b| b.rects).collect();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../rust/pdf_core/fixtures/paper-form.pdf");
        assert_eq!(blanks(&Session::open(path).expect("fixture"), 0, taken).expect("blanks"), [], "a second time");
    }

    #[test]
    fn circles_go_together_by_the_row_or_else_by_the_column() {
        let at = |x: f32, y: f32| [x, y, x + 10.0, y + 10.0];
        assert_eq!(choices(vec![at(10.0, 10.0), at(50.0, 10.0), at(10.0, 30.0), at(50.0, 30.0)]).len(), 2);
        assert_eq!(choices(vec![at(10.0, 10.0), at(10.0, 30.0), at(10.0, 50.0), at(10.0, 200.0)]).iter().map(Vec::len).collect::<Vec<_>>(), [3, 1]);
    }
}
