//! Compare: an old and a new version of a document as one new PDF, a summary first
//! and then their pages side by side with what differs marked.
//!
//! Words are compared first, across the whole of both files, so that words pushed
//! onto the next page are not a change. What is not words (lines, pictures, letters
//! drawn as shapes) is compared by looking at the two pages.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use pagify_shell::Session;
use pdf_core::document::layout::Glyph;
use pdf_core::pdf::sheets::{Item, Sheet};

use crate::combine::{name_of, Outcome, Source};
use crate::small_tools::Faces;
use crate::{theme, PagifyApp};

#[derive(Debug, Clone)]
pub(crate) struct Compare {
    /// The old file and the new one.
    pub files: [Option<PathBuf>; 2],
    /// Lines and pictures too, not only words.
    pub pictures: bool,
    pub problem: Option<String>,
}

/// Left, top, right, bottom, in points on the page.
type Area = [f32; 4];

#[derive(Debug, Clone, PartialEq)]
struct Word {
    text: String,
    page: usize,
    area: Area,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Replaced,
    Inserted,
    Deleted,
}

impl Kind {
    fn color(self) -> [u8; 3] {
        match self {
            Kind::Replaced => [255, 226, 77],
            Kind::Inserted => [150, 200, 255],
            Kind::Deleted => [255, 160, 160],
        }
    }

    fn ink(self) -> [u8; 3] {
        match self {
            Kind::Replaced => [214, 160, 0],
            Kind::Inserted => [20, 100, 220],
            Kind::Deleted => [210, 30, 30],
        }
    }
}

/// One difference: words of the old file and of the new, either of them maybe none.
#[derive(Debug, Clone, PartialEq)]
struct Change {
    old: Range<usize>,
    new: Range<usize>,
}

impl Change {
    fn kind(&self) -> Kind {
        match (self.old.is_empty(), self.new.is_empty()) {
            (true, _) => Kind::Inserted,
            (_, true) => Kind::Deleted,
            _ => Kind::Replaced,
        }
    }
}

/// What came of it, for the message when it is done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub replaced: usize,
    pub inserted: usize,
    pub deleted: usize,
    pub drawn: usize,
    pub pages_added: usize,
    pub pages_removed: usize,
}

impl Counts {
    pub(crate) fn none(&self) -> bool {
        *self == Counts::default()
    }
}

/// Letters that stand alone as words: these are written without spaces.
fn stands_alone(c: char) -> bool {
    matches!(c, '\u{2E80}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

/// A page's words, in the order the file has them.
fn words_of(page: usize, glyphs: &[Glyph]) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    // Where the last letter was, while the word it is in can go on.
    let mut last: Option<Area> = None;
    for g in glyphs {
        if g.ch.is_whitespace() || g.ch.is_control() {
            last = None;
            continue;
        }
        let r = [g.rect.left, g.rect.top, g.rect.right, g.rect.bottom];
        let near = last.is_some_and(|l| {
            let by = 0.3 * (l[3] - l[1]).min(l[2] - l[0]).max(2.0);
            l[0] - by < r[2] && r[0] < l[2] + by && l[1] - by < r[3] && r[1] < l[3] + by
        });
        match words.last_mut() {
            Some(word) if near && !stands_alone(g.ch) => {
                word.text.push(g.ch);
                word.area = around(word.area, r);
            }
            _ => words.push(Word { text: g.ch.into(), page, area: r }),
        }
        last = (!stands_alone(g.ch)).then_some(r);
    }
    words
}

fn around(a: Area, b: Area) -> Area {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Which of `a` is which of `b`: the longest run through both in order, or near it.
pub(crate) fn same(a: &[u32], b: &[u32]) -> Vec<(usize, usize)> {
    /// As big a table as is worth filling in.
    const TABLE: usize = 4_000_000;
    let mut out = Vec::new();
    let mut todo = vec![(0..a.len(), 0..b.len())];
    while let Some((mut x, mut y)) = todo.pop() {
        while !x.is_empty() && !y.is_empty() && a[x.start] == b[y.start] {
            out.push((x.start, y.start));
            (x.start, y.start) = (x.start + 1, y.start + 1);
        }
        while !x.is_empty() && !y.is_empty() && a[x.end - 1] == b[y.end - 1] {
            (x.end, y.end) = (x.end - 1, y.end - 1);
            out.push((x.end, y.end));
        }
        if x.is_empty() || y.is_empty() {
            continue;
        }
        let (n, m) = (x.len(), y.len());
        if n * m <= TABLE {
            // The longest from each place to the end.
            let mut table = vec![0u16; (n + 1) * (m + 1)];
            for i in (0..n).rev() {
                for j in (0..m).rev() {
                    table[i * (m + 1) + j] = if a[x.start + i] == b[y.start + j] {
                        table[(i + 1) * (m + 1) + j + 1] + 1
                    } else {
                        table[(i + 1) * (m + 1) + j].max(table[i * (m + 1) + j + 1])
                    };
                }
            }
            let (mut i, mut j) = (0, 0);
            while i < n && j < m {
                if a[x.start + i] == b[y.start + j] {
                    out.push((x.start + i, y.start + j));
                    (i, j) = (i + 1, j + 1);
                } else if table[(i + 1) * (m + 1) + j] >= table[i * (m + 1) + j + 1] {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            continue;
        }
        // Too much for a table: split at what is there once in each.
        // ponytail: with nothing there once, even twelve words long, all of it counts as changed.
        let anchors = [1, 4, 12].into_iter().map(|long| anchors(&a[x.clone()], &b[y.clone()], long)).find(|found| !found.is_empty()).unwrap_or_default();
        if anchors.is_empty() {
            continue;
        }
        let (mut i, mut j) = (x.start, y.start);
        for (p, q) in anchors {
            let (p, q) = (x.start + p, y.start + q);
            todo.push((i..p, j..q));
            out.push((p, q));
            (i, j) = (p + 1, q + 1);
        }
        todo.push((i..x.end, j..y.end));
    }
    out.sort_unstable();
    out
}

/// Runs `long` words long that are in each of the two exactly once, those of them
/// that come in the same order.
fn anchors(a: &[u32], b: &[u32], long: usize) -> Vec<(usize, usize)> {
    fn once(of: &[u32], long: usize) -> HashMap<&[u32], Option<usize>> {
        let mut seen = HashMap::new();
        for (i, run) in of.windows(long).enumerate() {
            seen.entry(run).and_modify(|at| *at = None).or_insert(Some(i));
        }
        seen
    }
    let theirs = once(b, long);
    let mut pairs: Vec<(usize, usize)> =
        once(a, long).into_iter().filter_map(|(run, i)| Some((i?, (*theirs.get(run)?)?))).collect();
    pairs.sort_unstable();
    // The longest rising row of second places.
    let (mut ends, mut before): (Vec<usize>, Vec<Option<usize>>) = (Vec::new(), Vec::new());
    for (k, (_, j)) in pairs.iter().enumerate() {
        let at = ends.partition_point(|&e| pairs[e].1 < *j);
        before.push(at.checked_sub(1).map(|p| ends[p]));
        if at == ends.len() { ends.push(k) } else { ends[at] = k }
    }
    let mut row = Vec::new();
    let mut k = ends.last().copied();
    while let Some(at) = k {
        row.push(pairs[at]);
        k = before[at];
    }
    row.reverse();
    row
}

/// The stretches between what is the same. A word or two the same in the middle of a
/// rewritten sentence is chance, and is taken as rewritten with the rest.
fn changes(same: &[(usize, usize)], old: usize, new: usize) -> Vec<Change> {
    let mut gaps: Vec<Change> = Vec::new();
    let (mut i, mut j) = (0, 0);
    for &(p, q) in same.iter().chain([&(old, new)]) {
        if p > i || q > j {
            let gap = Change { old: i..p, new: j..q };
            match gaps.last_mut() {
                Some(l) if gap.old.start - l.old.end <= 2 && {
                    let kept = gap.old.start - l.old.end;
                    let size = |c: &Change| c.old.len().min(c.new.len());
                    size(l) >= 2 * kept && size(&gap) >= 2 * kept
                } => (l.old.end, l.new.end) = (gap.old.end, gap.new.end),
                _ => gaps.push(gap),
            }
        }
        (i, j) = (p + 1, q + 1);
    }
    gaps
}

/// Which old page goes beside which new one, in order, every page once. `like` says
/// how much two pages have in common.
fn beside(old: usize, new: usize, like: impl Fn(usize, usize) -> f32) -> Vec<(Option<usize>, Option<usize>)> {
    let wide = new + 1;
    let mut best = vec![0f32; (old + 1) * wide];
    let mut score = vec![0f32; old * new];
    for i in (0..old).rev() {
        for j in (0..new).rev() {
            // Two pages with nothing in common still go together when neither has another.
            score[i * new + j] = like(i, j) + 0.001;
            best[i * wide + j] = (best[(i + 1) * wide + j + 1] + score[i * new + j]).max(best[(i + 1) * wide + j]).max(best[i * wide + j + 1]);
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < old || j < new {
        let here = best[i * wide + j];
        if i < old && j < new && here == best[(i + 1) * wide + j + 1] + score[i * new + j] {
            out.push((Some(i), Some(j)));
            (i, j) = (i + 1, j + 1);
        } else if i < old && (j == new || here == best[(i + 1) * wide + j]) {
            out.push((Some(i), None));
            i += 1;
        } else {
            out.push((None, Some(j)));
            j += 1;
        }
    }
    out
}

/// A picture of a page: how many dots to a point, and its dots.
struct Seen {
    scale: f32,
    width: usize,
    height: usize,
    dots: Vec<u8>,
}

fn look(session: &Session, page: usize, size: (f32, f32), longest: f32) -> Result<Seen, String> {
    let scale = (longest / size.0.max(size.1)).min(2.0);
    let raster = session.render_page(page, scale).map_err(|e| e.to_string())?;
    Ok(Seen { scale, width: raster.width as usize, height: raster.height as usize, dots: raster.pixels })
}

/// Where two pictures of a page differ, leaving out what is under `words`.
fn drawn_apart(old: &Seen, new: &Seen, words: &[Area]) -> Vec<(Kind, Area)> {
    const CELL: usize = 8;
    /// How different a colour has to be. Less is only smoothing.
    const APART: u8 = 72;
    let (w, h) = (old.width.min(new.width), old.height.min(new.height));
    let mut covered = vec![false; w * h];
    for area in words {
        let at = |v: f32, by: f32, most: usize| ((v + by) * old.scale).max(0.0).min(most as f32) as usize;
        for y in at(area[1], -1.5, h)..at(area[3], 2.0, h) {
            covered[y * w + at(area[0], -1.5, w)..y * w + at(area[2], 2.0, w)].fill(true);
        }
    }
    let dot = |of: &Seen, x: usize, y: usize| -> [u8; 3] {
        let at = (y * of.width + x) * 4;
        [of.dots[at], of.dots[at + 1], of.dots[at + 2]]
    };
    let apart = |a: [u8; 3], b: [u8; 3]| (0..3).any(|c| a[c].abs_diff(b[c]) > APART);
    // Not there, nor a dot away.
    let missing = |from: &Seen, to: &Seen, x: usize, y: usize| {
        let own = dot(from, x, y);
        (y.saturating_sub(1)..(y + 2).min(h)).all(|v| (x.saturating_sub(1)..(x + 2).min(w)).all(|u| apart(own, dot(to, u, v))))
    };
    let (across, down) = (w.div_ceil(CELL), h.div_ceil(CELL));
    // How many dots of each cell only the old has, and only the new.
    let mut cells = vec![[0usize; 2]; across * down];
    for y in 0..h {
        for x in 0..w {
            if covered[y * w + x] || !apart(dot(old, x, y), dot(new, x, y)) {
                continue;
            }
            let cell = &mut cells[y / CELL * across + x / CELL];
            cell[0] += missing(old, new, x, y) as usize;
            cell[1] += missing(new, old, x, y) as usize;
        }
    }
    let mut out = Vec::new();
    for start in 0..cells.len() {
        if cells[start] == [0, 0] {
            continue;
        }
        let (mut sum, mut todo) = ([0; 2], vec![start]);
        let (mut l, mut t, mut r, mut b) = (across, down, 0, 0);
        while let Some(at) = todo.pop() {
            let cell = std::mem::take(&mut cells[at]);
            if cell == [0, 0] {
                continue;
            }
            sum = [sum[0] + cell[0], sum[1] + cell[1]];
            let (x, y) = (at % across, at / across);
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x + 1), b.max(y + 1));
            // Two cells away is still the same thing.
            for v in y.saturating_sub(2)..(y + 3).min(down) {
                todo.extend((x.saturating_sub(2)..(x + 3).min(across)).map(|u| v * across + u));
            }
        }
        // A speck is not a change.
        if sum[0] + sum[1] < 6 {
            continue;
        }
        let kind = match sum {
            [_, 0] => Kind::Deleted,
            [0, _] => Kind::Inserted,
            _ => Kind::Replaced,
        };
        out.push((kind, [l, t, r, b].map(|v| (v * CELL) as f32 / old.scale)));
    }
    out
}

/// What is left of a page when it is made small, to tell pages without words apart.
fn gist(session: &Session, page: usize, size: (f32, f32)) -> Vec<u8> {
    let Ok(seen) = look(session, page, size, 200.0) else { return Vec::new() };
    let mut ink = vec![(0u32, 0u32); 24 * 24];
    for y in 0..seen.height {
        for x in 0..seen.width {
            let cell = &mut ink[y * 24 / seen.height * 24 + x * 24 / seen.width];
            let at = (y * seen.width + x) * 4;
            *cell = (cell.0 + 255 - seen.dots[at + 1] as u32, cell.1 + 1);
        }
    }
    ink.into_iter().map(|(sum, n)| (sum / n.max(1)) as u8).collect()
}

/// How alike two gists are, 0 to 1.
fn alike(a: &[u8], b: &[u8]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (apart, all) = a.iter().zip(b).fold((0u32, 1u32), |(d, s), (x, y)| (d + x.abs_diff(*y) as u32, s + (*x).max(*y) as u32));
    1.0 - apart as f32 / all as f32
}

/// One of the two files, read.
struct Version {
    name: String,
    session: Session,
    sizes: Vec<(f32, f32)>,
    words: Vec<Word>,
    /// Which of the words are each page's.
    on: Vec<Range<usize>>,
}

fn read(from: Source, name: String) -> Result<Version, String> {
    let session = from.session()?;
    let sizes: Vec<_> = session.page_sizes().map_err(|e| format!("{name}: {e}"))?.iter().map(|s| (s.width_pt, s.height_pt)).collect();
    let (mut words, mut on) = (Vec::new(), Vec::new());
    for page in 0..sizes.len() {
        let glyphs = session.with_engine(|s| s.document.page(page)?.glyphs()).map_err(|e| format!("{name}, page {}: {e}", page + 1))?;
        let start = words.len();
        words.extend(words_of(page, &glyphs));
        on.push(start..words.len());
    }
    Ok(Version { name, session, sizes, words, on })
}

fn some(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The words of `range`, no more than fit in a line or so.
fn quote(words: &[Word], range: &Range<usize>) -> String {
    let mut out = String::new();
    for word in &words[range.clone()] {
        if out.chars().count() + word.text.chars().count() > 90 {
            out.push('\u{2026}');
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.text.chars().take(90));
    }
    format!("\u{201C}{out}\u{201D}")
}

/// `old` and `new` compared, as a new PDF.
pub(crate) fn compare(old: (Source, String), new: (Source, String), pictures: bool, faces: &Faces) -> Result<(Vec<u8>, Counts), String> {
    let sides = [read(old.0, old.1)?, read(new.0, new.1)?];
    let [old, new] = &sides;

    let mut numbers: HashMap<&str, u32> = HashMap::new();
    let mut spelled = |words| -> Vec<u32> {
        let words: &Vec<Word> = words;
        // Safe: the names live as long as both files.
        words.iter().map(|w| w.text.as_str()).map(|t| { let next = numbers.len() as u32; *numbers.entry(t).or_insert(next) }).collect()
    };
    let (a, b) = (spelled(&old.words), spelled(&new.words));
    let alike_words = same(&a, &b);

    // Pages go together by the words they share, and those without any by their looks.
    let mut shared: HashMap<(usize, usize), f32> = HashMap::new();
    for &(i, j) in &alike_words {
        *shared.entry((old.words[i].page, new.words[j].page)).or_default() += 1.0;
    }
    let bare = |v: &Version| -> Vec<Option<Vec<u8>>> { (0..v.sizes.len()).map(|p| (v.on[p].len() < 20).then(|| gist(&v.session, p, v.sizes[p]))).collect() };
    let looks = [bare(old), bare(new)];
    let pairs = beside(old.sizes.len(), new.sizes.len(), |i, j| {
        let looks = match (&looks[0][i], &looks[1][j]) {
            (Some(a), Some(b)) => alike(a, b),
            _ => 0.0,
        };
        shared.get(&(i, j)).copied().unwrap_or_default() + looks
    });

    // Words in the same place on the same page are the same words, whatever order the
    // file has them in.
    let mut found = changes(&alike_words, old.words.len(), new.words.len());
    let partner: HashMap<usize, usize> = pairs.iter().filter_map(|&(i, j)| Some((i?, j?))).collect();
    let place = |w: &Word| ((w.area[0] + w.area[2]) / 2.0, (w.area[1] + w.area[3]) / 2.0);
    let mut waiting: HashMap<(usize, &str), Vec<usize>> = HashMap::new();
    for j in found.iter().flat_map(|c| c.new.clone()) {
        waiting.entry((new.words[j].page, &new.words[j].text)).or_default().push(j);
    }
    let (mut kept_old, mut kept_new) = (vec![false; old.words.len()], vec![false; new.words.len()]);
    for i in found.iter().flat_map(|c| c.old.clone()) {
        let word = &old.words[i];
        let Some(there) = partner.get(&word.page).and_then(|p| waiting.get_mut(&(*p, word.text.as_str()))) else { continue };
        let (x, y) = place(word);
        if let Some(k) = there.iter().position(|&j| { let (u, v) = place(&new.words[j]); (u - x).abs() < 2.0 && (v - y).abs() < 2.0 }) {
            kept_new[there.swap_remove(k)] = true;
            kept_old[i] = true;
        }
    }
    found = found.into_iter().flat_map(|c| without(c, &kept_old, &kept_new)).collect();

    let mut counts = Counts::default();
    for c in &found {
        match c.kind() {
            Kind::Replaced => counts.replaced += 1,
            Kind::Inserted => counts.inserted += 1,
            Kind::Deleted => counts.deleted += 1,
        }
    }
    // Each side's marks by page: words filled, drawings framed.
    let mut marks: [HashMap<usize, Vec<Item>>; 2] = Default::default();
    // The list on the first pages, each with where it comes in the file.
    let mut said: Vec<((usize, usize), Kind, String)> = Vec::new();
    for c in &found {
        let kind = c.kind();
        for (side, version, range) in [(0, old, &c.old), (1, new, &c.new)] {
            // Words next to each other on a line are marked in one piece.
            let mut run: Option<(usize, Area)> = None;
            let mut put = |run: Option<(usize, Area)>| {
                if let Some((page, rect)) = run {
                    marks[side].entry(page).or_default().push(Item::Box { rect, fill: Some(kind.color()), line: None });
                }
            };
            for word in &version.words[range.clone()] {
                match &mut run {
                    Some((page, area)) if *page == word.page && in_line(*area, word.area) => *area = around(*area, word.area),
                    _ => put(run.replace((word.page, word.area))),
                }
            }
            put(run);
        }
        let (i, j) = (old.words.get(c.old.start).map_or(0, |w| w.page), new.words.get(c.new.start).map_or(0, |w| w.page));
        let words = match kind {
            Kind::Replaced => {
                let there = if i == j { String::new() } else { format!(" on page {}", j + 1) };
                format!("Page {}: {} became {}{there}.", i + 1, quote(&old.words, &c.old), quote(&new.words, &c.new))
            }
            Kind::Inserted => format!("New on page {}: {}", j + 1, quote(&new.words, &c.new)),
            Kind::Deleted => format!("Gone from page {}: {}", i + 1, quote(&old.words, &c.old)),
        };
        let row = pairs.iter().position(|p| if kind == Kind::Inserted { p.1 == Some(j) } else { p.0 == Some(i) }).unwrap_or(0);
        said.push(((row, 0), kind, words));
    }
    let mut resized = Vec::new();
    for (row, &(i, j)) in pairs.iter().enumerate() {
        match (i, j) {
            (Some(i), None) => {
                counts.pages_removed += 1;
                said.push(((row, 1), Kind::Deleted, format!("Page {} of the old file is not in the new one.", i + 1)));
            }
            (None, Some(j)) => {
                counts.pages_added += 1;
                said.push(((row, 1), Kind::Inserted, format!("Page {} of the new file is not in the old one.", j + 1)));
            }
            (Some(i), Some(j)) => {
                let (from, to) = (old.sizes[i], new.sizes[j]);
                if (from.0 - to.0).abs() > 2.0 || (from.1 - to.1).abs() > 2.0 {
                    resized.push(((row, 1), Kind::Replaced, format!("Page {} has another size than page {} of the new file. Only its words were compared.", i + 1, j + 1)));
                } else if pictures {
                    let seen = |v: &Version, p: usize| look(&v.session, p, v.sizes[p], 2400.0).map_err(|e| format!("{}, page {}: {e}", v.name, p + 1));
                    let words: Vec<Area> = old.words[old.on[i].clone()].iter().chain(&new.words[new.on[j].clone()]).map(|w| w.area).collect();
                    // One line in the list for each kind: the frames show where.
                    let mut kinds = [(Kind::Replaced, "changed", 0), (Kind::Inserted, "new", 0), (Kind::Deleted, "gone", 0)];
                    for (kind, rect) in drawn_apart(&seen(old, i)?, &seen(new, j)?, &words) {
                        counts.drawn += 1;
                        kinds.iter_mut().filter(|k| k.0 == kind).for_each(|k| k.2 += 1);
                        let frame = Item::Box { rect, fill: None, line: Some((kind.ink(), 1.5)) };
                        marks[0].entry(i).or_default().push(frame.clone());
                        marks[1].entry(j).or_default().push(frame);
                    }
                    for (kind, what, n) in kinds.into_iter().filter(|k| k.2 > 0) {
                        said.push(((row, 2), kind, format!("Page {}: {} {what} in lines and pictures, framed.", j + 1, some(n, "place", "places"))));
                    }
                }
            }
            (None, None) => {}
        }
    }
    let nothing = counts.none() && resized.is_empty();
    said.extend(resized);
    said.sort_by_key(|(at, ..)| *at);

    let mut sheets = summary(&sides, &counts, &said, nothing, faces);
    for (i, j) in pairs {
        sheets.push(side_by_side(&sides, [i, j], &marks, faces));
    }
    let mut files = Vec::new();
    for v in &sides {
        let plain = v.session.plain_bytes().map_err(|e| format!("{}: {e}", v.name))?;
        // Comments and filled fields are not part of a page until they are put there.
        let drawn = pdf_core::pdf::flatten::draw_appearances(&plain).map(|d| d.bytes).unwrap_or(plain);
        files.push(pdf_core::pdf::flatten::flatten_annotations(&drawn).map(|f| f.bytes).unwrap_or(drawn));
    }
    let pdf = pdf_core::pdf::sheets::write(&files, &sheets).map_err(|e| e.to_string())?;
    Ok((pdf, counts))
}

/// Whether `b` carries on the line `a` is on.
fn in_line(a: Area, b: Area) -> bool {
    let high = (a[3] - a[1]).max(b[3] - b[1]);
    let over = a[3].min(b[3]) - a[1].max(b[1]);
    over > 0.3 * high && b[0] - a[2] < high && a[0] - b[2] < high
}

/// `c` with the words that were found after all taken out, in as many pieces as that leaves.
fn without(c: Change, kept_old: &[bool], kept_new: &[bool]) -> Vec<Change> {
    let pieces = |range: Range<usize>, kept: &[bool]| {
        let mut out: Vec<Range<usize>> = Vec::new();
        for k in range.filter(|k| !kept[*k]) {
            match out.last_mut() {
                Some(l) if l.end == k => l.end += 1,
                _ => out.push(k..k + 1),
            }
        }
        out
    };
    let (olds, news) = (pieces(c.old.clone(), kept_old), pieces(c.new.clone(), kept_new));
    let mut out = Vec::new();
    for k in 0..olds.len().max(news.len()) {
        out.push(Change {
            old: olds.get(k).cloned().unwrap_or(c.old.end..c.old.end),
            new: news.get(k).cloned().unwrap_or(c.new.end..c.new.end),
        });
    }
    out
}

const INK: [u8; 3] = [30, 30, 30];
const FAINT: [u8; 3] = [110, 110, 110];

/// The first pages: what was compared, how much differs, and a list of it.
fn summary(sides: &[Version; 2], counts: &Counts, said: &[((usize, usize), Kind, String)], nothing: bool, faces: &Faces) -> Vec<Sheet> {
    /// More than anybody reads. The pages show the rest.
    const MOST: usize = 1000;
    const MARGIN: f32 = 56.0;
    let (width, height) = crate::blank_paper::BlankPaper::default().size_pt();
    let room = width - 2.0 * MARGIN;
    let mut sheets = vec![Sheet { width, height, items: Vec::new() }];
    let mut y = MARGIN + 22.0;
    let mut put = |size: f32, color: [u8; 3], mark: Option<Kind>, words: &str, after: f32| {
        let x = if mark.is_some() { MARGIN + 18.0 } else { MARGIN };
        for (n, line) in faces.wrap(words, size, room - (x - MARGIN)).into_iter().enumerate() {
            if y > height - MARGIN {
                sheets.push(Sheet { width, height, items: Vec::new() });
                y = MARGIN + size;
            }
            let items = &mut sheets.last_mut().expect("one is there").items;
            if let Some(kind) = mark.filter(|_| n == 0) {
                items.push(Item::Box { rect: [MARGIN, y - 8.5, MARGIN + 10.0, y + 1.5], fill: Some(kind.color()), line: Some((kind.ink(), 0.5)) });
            }
            items.push(faces.line(x, y, size, &line, color));
            y += size * 1.4;
        }
        y += after;
    };
    put(22.0, INK, None, "Comparison", 10.0);
    for (called, v) in ["Old", "New"].into_iter().zip(sides) {
        put(11.0, INK, None, &format!("{called} file: {} ({})", v.name, some(v.sizes.len(), "page", "pages")), 0.0);
    }
    put(11.0, FAINT, None, "The old file is on the left of each page that follows, the new one on the right.", 14.0);
    if nothing {
        put(14.0, INK, None, "No differences were found.", 0.0);
        return sheets;
    }
    for (kind, words, n) in [
        (Kind::Replaced, "changed in the words", counts.replaced),
        (Kind::Inserted, "new in the words", counts.inserted),
        (Kind::Deleted, "gone from the words", counts.deleted),
    ] {
        put(11.0, INK, Some(kind), &format!("{} {words}", some(n, "place", "places")), 2.0);
    }
    for (n, words) in [(counts.drawn, "in lines and pictures, framed in the same colours"), (counts.pages_added, "added as a whole page"), (counts.pages_removed, "removed as a whole page")] {
        if n > 0 {
            put(11.0, INK, None, &format!("{} {words}", some(n, "difference", "differences")), 2.0);
        }
    }
    put(14.0, INK, None, " ", 0.0);
    put(14.0, INK, None, "What is different", 6.0);
    for (_, kind, words) in said.iter().take(MOST) {
        put(10.0, INK, Some(*kind), words, 4.0);
    }
    if said.len() > MOST {
        put(10.0, FAINT, None, &format!("And {} more, marked on the pages.", said.len() - MOST), 0.0);
    }
    sheets
}

/// An old page and a new one, or an empty place where there is none.
fn side_by_side(sides: &[Version; 2], pages: [Option<usize>; 2], marks: &[HashMap<usize, Vec<Item>>; 2], faces: &Faces) -> Sheet {
    let size = |side: usize| pages[side].map(|p| sides[side].sizes[p]);
    let either = size(0).or(size(1)).unwrap_or((595.0, 842.0));
    let sizes = [size(0).unwrap_or(either), size(1).unwrap_or(either)];
    // A large drawing is looked at from further away: its headings are larger too.
    let far = (sizes[0].0.max(sizes[1].0) / 600.0).max(1.0);
    let (gap, top) = (18.0 * far, 34.0 * far);
    let (across, down) = (sizes[0].0 + sizes[1].0 + 3.0 * gap, sizes[0].1.max(sizes[1].1) + top + gap);
    // No page may be longer than 14400 points.
    let k = (14_000.0 / across.max(down)).min(1.0);
    let mut items = Vec::new();
    let mut left = gap;
    for side in 0..2 {
        let (w, h) = sizes[side];
        let rect = [left, top, left + w * k, top + h * k];
        let called = ["Old", "New"][side];
        match pages[side] {
            Some(p) => {
                items.push(faces.line(left, top - 10.0 * far, 11.0 * far, &format!("{called} file, page {}", p + 1), FAINT));
                items.push(Item::Page { file: side, page: p, rect });
                let moved = |a: &Area| [left + a[0] * k, top + a[1] * k, left + a[2] * k, top + a[3] * k];
                items.extend(marks[side].get(&p).into_iter().flatten().map(|mark| match mark {
                    Item::Box { rect, fill, line } => Item::Box { rect: moved(rect), fill: *fill, line: *line },
                    other => other.clone(),
                }));
            }
            None => items.push(faces.line(left + 20.0 * far, top + 40.0 * far, 14.0 * far, &format!("Not in the {} file", called.to_lowercase()), FAINT)),
        }
        items.push(Item::Box { rect, fill: None, line: Some(([170; 3], 0.5)) });
        left += w * k + gap;
    }
    Sheet { width: left, height: down * k.min(1.0) + if k < 1.0 { top + gap } else { 0.0 }, items }
}

fn in_words(c: &Counts) -> String {
    if c.none() {
        return "no differences were found.".into();
    }
    let n = c.replaced + c.inserted + c.deleted + c.drawn + c.pages_added + c.pages_removed;
    format!("{} found. The first page lists them.", some(n, "difference", "differences"))
}

impl PagifyApp {
    pub(crate) fn open_compare(&mut self) {
        let new = self.tab().doc.as_ref().map(|d| d.session.path().to_path_buf());
        self.ui_state.compare = Some(Compare { files: [None, new], pictures: true, problem: None });
    }

    /// Compare the two files of `ask` into `dest`, and open it.
    pub(crate) fn compare_to(&mut self, ask: &Compare, dest: PathBuf) -> Result<(), String> {
        let [Some(old), Some(new)] = &ask.files else { return Err("Choose both files.".into()) };
        self.not_one_of(&[old.clone(), new.clone()], &dest)?;
        let read = |path: &Path| Ok::<_, String>((self.read_from(path)?, name_of(path)));
        let (old, new, pictures) = (read(old)?, read(new)?, ask.pictures);
        let faces = self.faces();
        self.go_aside("Comparing the two files\u{2026}", move || {
            let (pdf, counts) = compare(old, new, pictures, &faces)?;
            std::fs::write(&dest, pdf).map_err(|e| format!("{} could not be written: {e}", dest.display()))?;
            Ok(Outcome::Open(dest, in_words(&counts)))
        });
        Ok(())
    }

    pub(crate) fn draw_compare(&mut self, ctx: &egui::Context) {
        if self.ui_state.aside.is_some() {
            return;
        }
        let Some(mut ask) = self.ui_state.compare.take() else { return };
        let (mut go, mut cancel, mut choose) = (false, false, None);
        egui::Modal::new(egui::Id::new("compare")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Compare");
            ui.label("Makes a new PDF with a list of what is different, and then the two files side by side with the differences marked. The files themselves do not change.");
            ui.add_space(8.0);
            for (i, name) in ["Old file", "New file"].into_iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{name}:"));
                    if ui.button("Choose file\u{2026}").clicked() {
                        choose = Some(i);
                    }
                    if let Some(path) = &ask.files[i] {
                        ui.add(egui::Label::new(name_of(path)).truncate()).on_hover_text(path.display().to_string());
                    }
                });
                ui.add_space(4.0);
            }
            if ui.button("Swap the two files").clicked() {
                ask.files.swap(0, 1);
            }
            ui.add_space(6.0);
            ui.checkbox(&mut ask.pictures, "Compare lines and pictures too").on_hover_text("For drawings. Takes longer.");
            if let Some(problem) = &ask.problem {
                ui.add_space(6.0);
                ui.colored_label(theme::danger(), problem);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                go = ui.add_enabled(ask.files.iter().all(Option::is_some), egui::Button::new("Compare\u{2026}")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        if let Some(i) = choose {
            let title = ["The old file", "The new file"][i];
            if let Some(path) = rfd::FileDialog::new().set_title(title).add_filter("PDF", &["pdf"]).pick_file() {
                (ask.files[i], ask.problem) = (Some(path), None);
            }
        }
        if go {
            let stem = |i: usize| ask.files[i].as_ref().and_then(|p| p.file_stem()).unwrap_or_default().to_string_lossy().into_owned();
            if let Some(dest) = self.ask_new_pdf("Save the comparison", &format!("{} compared with {}.pdf", stem(1), stem(0))) {
                ask.problem = self.compare_to(&ask, dest).err();
            }
        }
        self.ui_state.compare = Some(ask);
    }
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
