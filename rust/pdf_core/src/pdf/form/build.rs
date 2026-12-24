//! Building a form: its fields put on the pages, changed, moved and taken off.

use serde::{Deserialize, Serialize};

use super::super::form_script::{bounds, call_of, Sum};
use super::super::page_marks::picture_art;
use super::*;

/// Which place of a field is meant: its page, and where it comes among that page's marks.
pub type Spot = (usize, usize);

/// Everything about a field that is set here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub kind: FieldKind,
    pub name: String,
    pub hint: String,
    pub required: bool,
    pub read_only: bool,
    pub prints: bool,
    /// Of the words; 0 to fit.
    pub size: f32,
    pub ink: [u8; 3],
    pub paper: Option<[u8; 3]>,
    pub edge: Option<[u8; 3]>,
    /// How thick the edge is.
    pub line: f32,
    /// 0 left, 1 middle, 2 right.
    pub align: u8,
    /// What it holds until somebody fills it in, and again once it is reset.
    pub start: Vec<String>,
    pub longest: Option<usize>,
    pub lines: bool,
    pub password: bool,
    /// A box for each letter.
    pub comb: bool,
    /// What each is kept as, and what it is shown as.
    pub choices: Vec<(String, String)>,
    pub editable: bool,
    pub several: bool,
    pub format: Format,
    pub least: Option<f64>,
    pub most: Option<f64>,
    pub total: Option<Total>,
    /// The sign in a ticked box, as ZapfDingbats has it.
    pub sign: char,
    /// What a ticked box or circle stands for.
    pub on: String,
    /// The words on a button.
    pub label: String,
    pub press: Option<Press>,
}

impl Setup {
    pub fn new(kind: FieldKind, name: &str) -> Setup {
        let ticks = matches!(kind, FieldKind::Check | FieldKind::Radio);
        let button = kind == FieldKind::Button;
        Setup {
            kind,
            name: name.into(),
            hint: String::new(),
            required: false,
            read_only: false,
            prints: true,
            size: if ticks { 0.0 } else { 10.0 },
            ink: [0; 3],
            paper: button.then_some([225, 228, 233]),
            edge: Some([90, 90, 90]),
            line: 1.0,
            align: 0,
            start: Vec::new(),
            longest: None,
            lines: false,
            password: false,
            comb: false,
            choices: Vec::new(),
            editable: false,
            several: false,
            format: Format::Plain,
            least: None,
            most: None,
            total: None,
            sign: if kind == FieldKind::Radio { 'l' } else { '4' },
            on: "Yes".into(),
            label: String::new(),
            press: None,
        }
    }

    /// Put right, or why it cannot be.
    pub fn checked(mut self) -> std::result::Result<Setup, String> {
        self.name = self.name.trim().into();
        self.on = self.on.trim().into();
        if self.name.is_empty() {
            return Err("give the field a name.".into());
        }
        if matches!(self.kind, FieldKind::Check | FieldKind::Radio) && (self.on.is_empty() || self.on == OFF) {
            return Err("say what the field stands for once it is ticked. \u{201C}Off\u{201D} is what it is when it is not.".into());
        }
        self.choices.retain(|(kept, shown)| !(kept.trim().is_empty() && shown.trim().is_empty()));
        for (n, (kept, _)) in self.choices.iter().enumerate() {
            if self.choices[..n].iter().any(|(other, _)| other == kept) {
                return Err(format!("two of the choices are kept as \u{201C}{kept}\u{201D}. Each needs a value of its own."));
            }
        }
        if self.longest == Some(0) {
            self.longest = None;
        }
        if self.comb && self.longest.is_none() {
            return Err("a box for each letter needs a limit: say how many letters.".into());
        }
        if self.least.zip(self.most).is_some_and(|(l, m)| l > m) {
            return Err("the smallest number allowed is larger than the largest.".into());
        }
        if matches!(self.total, Some(Total::Of(_, ref names)) if names.is_empty()) {
            return Err("choose the fields that this one is worked out from.".into());
        }
        if !matches!(self.kind, FieldKind::Check | FieldKind::Radio) {
            let mut field = self.field(Vec::new());
            field.read_only = false;
            if field.can_fill() {
                self.start = field.accept(&self.start).map_err(|why| format!("what it starts with does not fit: {why}"))?;
            }
        }
        Ok(self)
    }

    fn field(&self, value: Vec<String>) -> Field {
        Field {
            name: self.name.clone(),
            hint: self.hint.clone(),
            kind: self.kind,
            value,
            default: self.start.clone(),
            choices: self.choices.clone(),
            longest: self.longest,
            read_only: self.read_only,
            required: self.required,
            lines: self.lines,
            password: self.password,
            editable: self.editable,
            several: self.several,
            keeps_one: self.kind == FieldKind::Radio,
            format: self.format.clone(),
            press: self.press.clone(),
            widgets: Vec::new(),
            size: self.size,
            programmed: false,
            range: self.range(),
        }
    }

    /// As it is drawn.
    fn found(&self, value: Vec<String>, font: &str) -> Found {
        Found {
            field: self.field(value),
            number: 0,
            widgets: Vec::new(),
            looks: self.looks(font),
            align: self.align.into(),
            comb: self.comb,
        }
    }

    fn looks(&self, font: &str) -> String {
        let font = if font.is_empty() { "Helv" } else { font };
        format!("/{font} {} Tf {}", short(self.size.into()), colour(self.ink).trim_end())
    }

    fn range(&self) -> String {
        if self.least.is_none() && self.most.is_none() {
            return String::new();
        }
        let part = |v: Option<f64>| format!("{}, {}", v.is_some(), plain(v.unwrap_or(0.0)));
        format!("AFRange_Validate({}, {});", part(self.least), part(self.most))
    }

    /// Of `Ff`: the bits that are said here, and those of them that are on.
    fn flags(&self) -> (i64, i64) {
        let mut mask = 0;
        let mut on = 0;
        let mut bit = |n: u32, set: bool| {
            mask |= 1 << (n - 1);
            on |= i64::from(set) << (n - 1);
        };
        bit(1, self.read_only);
        bit(2, self.required);
        match self.kind {
            FieldKind::Text => {
                bit(13, self.lines);
                bit(14, self.password);
                bit(25, self.comb);
            }
            FieldKind::Combo => {
                bit(18, true);
                bit(19, self.editable);
            }
            FieldKind::List => bit(22, self.several),
            FieldKind::Button => bit(17, true),
            FieldKind::Radio => bit(16, true),
            FieldKind::Check | FieldKind::Signature => {}
        }
        (mask, on)
    }

    /// What of it changes how the field is drawn.
    fn seen(&self) -> Setup {
        let plain = Setup::new(self.kind, "");
        Setup {
            name: String::new(),
            hint: String::new(),
            required: false,
            read_only: false,
            prints: true,
            press: None,
            total: None,
            least: None,
            most: None,
            ..Setup { on: plain.on, ..self.clone() }
        }
    }
}

/// One thing done to a form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FormEdit {
    /// Put a field on these pages. Of a name the form has, it is another place of that field.
    Add { setup: Setup, places: Vec<(usize, [f32; 4])> },
    /// Many at once, each of a name of its own.
    AddAll { fields: Vec<(Setup, Vec<(usize, [f32; 4])>)> },
    Set { at: Spot, setup: Setup },
    /// Move and resize.
    Place { places: Vec<(Spot, [f32; 4])> },
    Remove { spots: Vec<Spot> },
    /// What is said of each field to somebody pointing at it.
    Hints { hints: Vec<(String, String)> },
    /// Tab goes through this page line by line.
    InOrder { page: usize },
    /// The totals are worked out in this order, and any that is not named after them.
    Totals { names: Vec<String> },
    /// The picture on a button; none takes it off.
    Picture { at: Spot, picture: Option<(u32, u32, Vec<u8>)> },
}

impl FormEdit {
    /// The pages it changes; none for what is not seen.
    pub fn pages(&self) -> Vec<usize> {
        let mut pages: Vec<usize> = match self {
            FormEdit::Add { places, .. } => places.iter().map(|(p, _)| *p).collect(),
            FormEdit::AddAll { fields } => fields.iter().flat_map(|(_, places)| places).map(|(p, _)| *p).collect(),
            // A field may have places on other pages too.
            FormEdit::Set { .. } | FormEdit::Hints { .. } | FormEdit::Totals { .. } => Vec::new(),
            FormEdit::Place { places } => places.iter().map(|((p, _), _)| *p).collect(),
            FormEdit::Remove { spots } => spots.iter().map(|(p, _)| *p).collect(),
            FormEdit::InOrder { page } => vec![*page],
            FormEdit::Picture { at, .. } => vec![at.0],
        };
        pages.sort_unstable();
        pages.dedup();
        pages
    }

    /// The rectangles in it, each with its page.
    pub fn rects(&mut self) -> Vec<(usize, &mut [f32; 4])> {
        match self {
            FormEdit::Add { places, .. } => places.iter_mut().map(|(p, r)| (*p, r)).collect(),
            FormEdit::AddAll { fields } => fields.iter_mut().flat_map(|(_, places)| places).map(|(p, r)| (*p, r)).collect(),
            FormEdit::Place { places } => places.iter_mut().map(|((p, _), r)| (*p, r)).collect(),
            _ => Vec::new(),
        }
    }
}

fn refused(why: impl Into<String>) -> PdfError {
    PdfError::InvalidArgument(why.into())
}

/// A name as a file spells it: `mid size` is `mid#20size`.
fn spelling(name: &str) -> Vec<u8> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+');
    name.bytes().flat_map(|b| if plain(b) { vec![b] } else { format!("#{b:02X}").into_bytes() }).collect()
}

fn refer(n: u32) -> Object {
    Object::Reference(n, 0)
}

fn rgb(c: [u8; 3]) -> Object {
    Object::Array(c.into_iter().map(super::super::measure::share).collect())
}

fn reader_of<'f, 'a>(file: &'f File<'a>) -> Reader<'f, 'a> {
    Reader::new(file).unwrap_or(Reader { file, form: Dict::default() })
}

/// How each place of each field is set up.
pub fn setups(file: &File<'_>) -> Result<Vec<(Spot, Setup)>> {
    let reader = reader_of(file);
    let found = reader.fields()?;
    Ok(found.iter().flat_map(|f| f.widgets.iter().map(|w| (w.at, setup(&reader, f, w)))).collect())
}

fn setup(reader: &Reader<'_, '_>, f: &Found, w: &Drawn) -> Setup {
    let looks = Looks::of(&f.looks);
    let mk = as_dict(reader.file, w.dict.get(b"MK")).unwrap_or_default();
    let numbers = |a: Option<&Object>| -> Vec<f64> { as_array(reader.file, a).unwrap_or_default().iter().filter_map(Object::as_f64).collect() };
    let colour = |c: &[f64]| -> Option<[u8; 3]> {
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        match *c {
            [g] => Some([byte(g); 3]),
            [r, g, b] => Some([byte(r), byte(g), byte(b)]),
            [c, m, y, k] => Some([byte((1.0 - c) * (1.0 - k)), byte((1.0 - m) * (1.0 - k)), byte((1.0 - y) * (1.0 - k))]),
            _ => None,
        }
    };
    let ink: Vec<f64> = looks.colour.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    let style = as_dict(reader.file, w.dict.get(b"BS")).unwrap_or_default();
    let old = as_array(reader.file, w.dict.get(b"Border")).and_then(|b| b.get(2)?.as_f64());
    let line = reader.held(&style, b"W").and_then(|w| w.as_f64()).or(old).unwrap_or(1.0);
    let said = reader.words(&mk, b"CA").unwrap_or_default();
    let fresh = Setup::new(f.field.kind, &f.field.name);
    let ticks = matches!(f.field.kind, FieldKind::Check | FieldKind::Radio);
    let field = as_dict(reader.file, Some(&refer(f.number))).unwrap_or_default();
    let (least, most) = bounds(&f.field.range);
    Setup {
        hint: f.field.hint.clone(),
        required: f.field.required,
        read_only: f.field.read_only,
        prints: reader.held(&w.dict, b"F").and_then(|n| n.as_i64()).unwrap_or(0) & 4 != 0,
        size: looks.size as f32,
        ink: colour(&ink).unwrap_or_default(),
        paper: colour(&numbers(mk.get(b"BG"))),
        edge: colour(&numbers(mk.get(b"BC"))),
        line: line as f32,
        align: f.align.clamp(0, 2) as u8,
        start: f.field.default.clone(),
        longest: f.field.longest,
        lines: f.field.lines,
        password: f.field.password,
        comb: f.comb,
        choices: f.field.choices.clone(),
        editable: f.field.editable,
        several: f.field.several,
        format: f.field.format.clone(),
        least,
        most,
        total: Total::of(&reader.on(&[&field, &w.dict], b"C")),
        sign: said.chars().next().filter(|c| ticks && c.is_ascii_graphic()).unwrap_or(fresh.sign),
        on: w.on.as_ref().map_or(fresh.on, |on| spelled(on)),
        label: if ticks { String::new() } else { said },
        press: f.field.press.clone(),
        kind: fresh.kind,
        name: fresh.name,
    }
}

/// The file as it is being changed.
struct Work<'f, 'a> {
    file: &'f File<'a>,
    pages: Vec<super::super::flatten::PageAt>,
    making: Making,
    /// Objects from here on are new.
    first: u32,
    dicts: BTreeMap<u32, Dict>,
    dropped: BTreeSet<u32>,
    form: Dict,
}

impl Work<'_, '_> {
    fn at(&mut self, n: u32) -> &mut Dict {
        let file = self.file;
        self.dicts.entry(n).or_insert_with(|| as_dict(file, Some(&refer(n))).unwrap_or_default())
    }

    fn fresh(&mut self, d: Dict) -> u32 {
        let n = self.making.next;
        self.making.next += 1;
        self.dicts.insert(n, d);
        n
    }

    fn page(&self, page: usize) -> Result<(u32, Dict)> {
        let at = self.pages.get(page).ok_or_else(|| refused(format!("there is no page {}", page + 1)))?;
        Ok((at.number, at.dict.clone()))
    }

    /// The space of the page itself, from what is measured from its top left corner.
    fn rect(&self, page: usize, [l, t, r, b]: [f32; 4]) -> Result<Object> {
        let sheet = sheet_of(self.file, &self.page(page)?.1);
        let [l, t, r, b] = [l.min(r), t.min(b), l.max(r), t.max(b)].map(f64::from);
        if ![l, t, r, b].iter().all(|v| v.is_finite()) || r - l < 1.0 || b - t < 1.0 {
            return Err(refused("that is too small for a field"));
        }
        let near = |v: f64| (v * 1000.0).round() / 1000.0;
        Ok(list(&[l + sheet[0], sheet[3] - b, r + sheet[0], sheet[3] - t].map(near)))
    }

    fn marks(&mut self, page: usize) -> Result<Vec<Object>> {
        let n = self.page(page)?.0;
        let marks = self.at(n).get(b"Annots").cloned();
        Ok(as_array(self.file, marks.as_ref()).unwrap_or_default())
    }

    fn set_marks(&mut self, page: usize, marks: Vec<Object>) -> Result<()> {
        let n = self.page(page)?.0;
        self.at(n).set(b"Annots", Object::Array(marks));
        Ok(())
    }

    /// In a list of fields, another in the place of one; none takes it out.
    fn swap(&mut self, above: Option<u32>, from: u32, to: Option<u32>) {
        let file = self.file;
        let change = |d: &mut Dict, key: &[u8]| {
            let Some(mut all) = as_array(file, d.get(key)) else { return };
            let is = |o: &Object| o.as_reference().is_some_and(|(n, _)| n == from);
            match to {
                Some(to) => all.iter_mut().filter(|o| is(o)).for_each(|o| *o = refer(to)),
                None => all.retain(|o| !is(o)),
            }
            d.set(key, Object::Array(all));
        };
        match above {
            Some(above) => change(self.at(above), b"Kids"),
            None => change(&mut self.form, b"Fields"),
        }
        change(&mut self.form, b"CO");
    }

    fn above(&mut self, n: u32) -> Option<u32> {
        self.at(n).get(b"Parent").and_then(Object::as_reference).map(|(n, _)| n)
    }

    fn push(d: &mut Dict, file: &File<'_>, key: &[u8], n: u32) {
        let mut all = as_array(file, d.get(key)).unwrap_or_default();
        if !all.iter().any(|o| o.as_reference().is_some_and(|(o, _)| o == n)) {
            all.push(refer(n));
        }
        d.set(key, Object::Array(all));
    }

    /// The field apart from its places, which one with a single place often is not.
    fn apart(&mut self, f: &Found) -> u32 {
        if self.at(f.number).get(b"Kids").is_some() {
            return f.number;
        }
        let above = self.above(f.number);
        let mut own = self.at(f.number).clone();
        let mut field = Dict::default();
        for key in [&b"FT"[..], b"Parent", b"T", b"TU", b"TM", b"Ff", b"V", b"DV", b"DA", b"Q", b"Opt", b"MaxLen", b"I", b"TI", b"RV", b"DS"] {
            if let Some(value) = own.get(key).cloned() {
                field.set(key, value);
                own.remove(key);
            }
        }
        if let Some(events) = as_dict(self.file, own.get(b"AA")) {
            let (of_field, of_place): (Vec<_>, Vec<_>) = events.0.into_iter().partition(|(k, _)| matches!(k.as_slice(), b"K" | b"F" | b"V" | b"C"));
            own.remove(b"AA");
            for (d, events) in [(&mut field, of_field), (&mut own, of_place)] {
                if !events.is_empty() {
                    d.set(b"AA", Object::Dict(Dict(events)));
                }
            }
        }
        field.set(b"Kids", Object::Array(vec![refer(f.number)]));
        let n = self.fresh(field);
        own.set(b"Parent", refer(n));
        *self.at(f.number) = own;
        self.swap(above, f.number, Some(n));
        n
    }

    /// What the field itself says: all of it, or what is not as it was.
    fn write_field(&mut self, n: u32, old: Option<&Setup>, new: &Setup, font: &str) {
        macro_rules! changed { ($($f:ident),+) => { old.is_none_or(|o| $(o.$f != new.$f)||+) } }
        let file = self.file;
        let d = self.at(n);
        let put = |d: &mut Dict, key: &[u8], value: Option<Object>| match value {
            Some(value) => d.set(key, value),
            None => d.remove(key),
        };
        if changed!(hint) {
            put(d, b"TU", (!new.hint.is_empty()).then(|| text(&new.hint)));
        }
        let (mask, on) = new.flags();
        if old.is_none_or(|o| o.flags() != (mask, on)) {
            let had = inherited(file, d, b"Ff").and_then(|f| f.as_i64()).unwrap_or(0);
            // One of the circles stays filled in, as in every other program.
            let more = if old.is_none() && new.kind == FieldKind::Radio { 1 << 14 } else { 0 };
            d.set(b"Ff", number(((had & !mask) | on | more) as f64));
        }
        if changed!(size, ink) {
            d.set(b"DA", text(&new.looks(font)));
        }
        if changed!(align) {
            d.set(b"Q", number(new.align.into()));
        }
        if changed!(longest) {
            put(d, b"MaxLen", new.longest.map(|n| number(n as f64)));
        }
        if changed!(choices) && matches!(new.kind, FieldKind::Combo | FieldKind::List) {
            let one = |(kept, shown): &(String, String)| if kept == shown { text(shown) } else { Object::Array(vec![text(kept), text(shown)]) };
            d.set(b"Opt", Object::Array(new.choices.iter().map(one).collect()));
        }
        if changed!(start) {
            put(d, b"DV", held(new.kind, &new.start));
        }
        if changed!(format, least, most, total) {
            let mut events = as_dict(file, d.get(b"AA")).unwrap_or_default();
            let script = |js: String| (!js.is_empty()).then(|| dict(vec![(b"S", name("JavaScript")), (b"JS", text(&js))]));
            if changed!(format) {
                let (shown, typed) = new.format.scripts();
                put(&mut events, b"F", script(shown));
                put(&mut events, b"K", script(typed));
            }
            if changed!(least, most) {
                put(&mut events, b"V", script(new.range()));
            }
            if changed!(total) && new.total != Some(Total::Program) {
                put(&mut events, b"C", script(new.total.as_ref().map(Total::script).unwrap_or_default()));
            }
            put(d, b"AA", (!events.0.is_empty()).then_some(Object::Dict(events)));
        }
        if changed!(total) {
            match new.total {
                Some(Total::Of(..)) => Self::push(&mut self.form, file, b"CO", n),
                _ => {
                    if let Some(mut order) = as_array(file, self.form.get(b"CO")) {
                        order.retain(|o| o.as_reference().is_none_or(|(o, _)| o != n));
                        self.form.set(b"CO", Object::Array(order));
                    }
                }
            }
        }
    }

    /// How a place of it looks and what it does, the same way.
    fn write_place(&mut self, d: &mut Dict, old: Option<&Setup>, new: &Setup) -> Result<()> {
        macro_rules! changed { ($($f:ident),+) => { old.is_none_or(|o| $(o.$f != new.$f)||+) } }
        let mut looks = as_dict(self.file, d.get(b"MK")).unwrap_or_default();
        for (changed, key, c) in [(changed!(paper), &b"BG"[..], new.paper), (changed!(edge), b"BC", new.edge)] {
            match c {
                Some(c) if changed => looks.set(key, rgb(c)),
                None if changed => looks.remove(key),
                _ => {}
            }
        }
        match new.kind {
            FieldKind::Check | FieldKind::Radio if changed!(sign) => looks.set(b"CA", text(&new.sign.to_string())),
            FieldKind::Button if changed!(label) => looks.set(b"CA", text(&new.label)),
            _ => {}
        }
        d.set(b"MK", Object::Dict(looks));
        if changed!(line) {
            let mut style = as_dict(self.file, d.get(b"BS")).unwrap_or_default();
            style.set(b"W", number((f64::from(new.line) * 100.0).round() / 100.0));
            if style.get(b"S").is_none() {
                style.set(b"S", name("S"));
            }
            d.set(b"BS", Object::Dict(style));
        }
        if changed!(size, ink) && d.get(b"FT").is_none() {
            d.remove(b"DA");
        }
        if changed!(prints) {
            let had = d.get(b"F").and_then(Object::as_i64).unwrap_or(0);
            d.set(b"F", number(if new.prints { had | 4 } else { had & !4 } as f64));
        }
        if changed!(press) && new.press != Some(Press::Other) {
            match &new.press {
                Some(press) => d.set(b"A", self.action(press)?),
                None => d.remove(b"A"),
            }
        }
        Ok(())
    }

    fn action(&self, press: &Press) -> Result<Object> {
        Ok(match press {
            Press::Reset { names, all_but } => {
                let mut parts = vec![(&b"S"[..], name("ResetForm"))];
                if !names.is_empty() {
                    parts.push((b"Fields", Object::Array(names.iter().map(|n| text(n)).collect())));
                    parts.push((b"Flags", number(f64::from(u8::from(*all_but)))));
                }
                dict(parts)
            }
            Press::Link(to) => dict(vec![(b"S", name("URI")), (b"URI", text(to))]),
            Press::Page(page) => dict(vec![(b"S", name("GoTo")), (b"D", Object::Array(vec![refer(self.page(*page)?.0), name("Fit")]))]),
            Press::Picture => dict(vec![(b"S", name("JavaScript")), (b"JS", text("event.target.buttonImportIcon();"))]),
            Press::Other => return Err(refused("that is not something Pagify can have a button do")),
        })
    }

    fn done(mut self) -> Edited {
        // Fonts every program looks for under these names.
        let mut resources = as_dict(self.file, self.form.get(b"DR")).unwrap_or_default();
        let mut fonts = as_dict(self.file, resources.get(b"Font")).unwrap_or_default();
        for (called, base) in [(&b"Helv"[..], "Helvetica"), (b"ZaDb", "ZapfDingbats")] {
            if fonts.get(called).is_none() {
                let mut font = vec![(&b"Type"[..], name("Font")), (b"Subtype", name("Type1")), (b"BaseFont", name(base))];
                if base == "Helvetica" {
                    font.push((b"Encoding", name("WinAnsiEncoding")));
                }
                let font = self.making.add(body(&dict(font)));
                fonts.set(called, font);
            }
        }
        resources.set(b"Font", Object::Dict(fonts));
        self.form.set(b"DR", Object::Dict(resources));
        if self.form.get(b"DA").is_none() {
            self.form.set(b"DA", text("/Helv 0 Tf 0 g"));
        }
        if self.form.get(b"Fields").is_none() {
            self.form.set(b"Fields", Object::Array(Vec::new()));
        }
        keep_form(self.file, self.form, &mut self.dicts);
        let mut out = Edited { added: self.making.added, dropped: self.dropped.iter().copied().collect(), ..Default::default() };
        for (n, d) in self.dicts.into_iter().filter(|(n, _)| !self.dropped.contains(n)) {
            let to = if n >= self.first { &mut out.added } else { &mut out.replaced };
            to.push((n, body(&Object::Dict(d))));
        }
        out.added.sort_by_key(|(n, _)| *n);
        out
    }
}

/// A value as a field keeps it.
fn held(kind: FieldKind, value: &[String]) -> Option<Object> {
    match value {
        [] if matches!(kind, FieldKind::Check | FieldKind::Radio) => Some(name(OFF)),
        [] => None,
        [on, ..] if matches!(kind, FieldKind::Check | FieldKind::Radio) => Some(Object::Name(spelling(on))),
        [one] => Some(text(one)),
        several => Some(Object::Array(several.iter().map(|v| text(v)).collect())),
    }
}

/// Draw a place of a field, holding what `f` holds.
fn redraw(pen: &mut Pen<'_, '_, '_>, making: &mut Making, f: &Found, d: &mut Dict, on: &str) -> Result<()> {
    if matches!(f.field.kind, FieldKind::Check | FieldKind::Radio) {
        let raw = spelling(on);
        let drawing = pen.tick(making, d, &raw, f.field.kind, &Looks::of(&f.looks).colour)?;
        d.set(b"AP", drawing);
        let ticked = f.field.value.first().is_some_and(|v| v == on);
        d.set(b"AS", Object::Name(if ticked { raw } else { OFF.into() }));
    } else {
        let drawing = pen.draw(making, f, d)?;
        d.set(b"AP", dict(vec![(b"N", drawing)]));
    }
    Ok(())
}

/// Do `edit` to the form of a file, which need not have one yet.
///
/// `faces` are fonts to look in for letters that Helvetica does not have.
pub fn edit(file: &File<'_>, edit: &FormEdit, faces: &[String]) -> Result<Edited> {
    if forbids_answers(file) {
        return Err(refused("this document was signed so that nothing in it may be changed"));
    }
    let reader = reader_of(file);
    let found = reader.fields()?;
    let first = file.next_object_number()?;
    let mut work = Work {
        file,
        pages: pages_of(file)?,
        making: Making { next: first, added: Vec::new() },
        first,
        dicts: BTreeMap::new(),
        dropped: BTreeSet::new(),
        form: reader.form.clone(),
    };
    let mut pen = Pen { reader: &reader, faces, plain: None, art: None };
    let gone = || refused("that field is not there any more");
    let at = |spot: Spot| found.iter().find_map(|f| f.widgets.iter().find(|w| w.at == spot).map(|w| (f, w))).ok_or_else(gone);
    match edit {
        FormEdit::Add { setup, places } => add(&mut work, &mut pen, &found, setup, places)?,
        FormEdit::AddAll { fields } => {
            for (n, (setup, places)) in fields.iter().enumerate() {
                if fields[..n].iter().any(|(other, _)| other.name.trim() == setup.name.trim()) {
                    return Err(refused(format!("two of the new fields are called \u{201C}{}\u{201D}", setup.name)));
                }
                add(&mut work, &mut pen, &found, setup, places)?;
            }
        }
        FormEdit::Totals { names } => {
            let mut order: Vec<u32> = names.iter().filter_map(|n| found.iter().find(|f| f.field.name == *n)).map(|f| f.number).collect();
            for (n, _) in reader.in_order(&found) {
                if !order.contains(&found[n].number) {
                    order.push(found[n].number);
                }
            }
            work.form.set(b"CO", Object::Array(order.into_iter().map(refer).collect()));
        }
        FormEdit::Set { at: spot, setup: new } => {
            let (f, w) = at(*spot)?;
            let old = setup(&reader, f, w);
            let new = new.clone().checked().map_err(refused)?;
            if new.kind != old.kind {
                return Err(refused("a field cannot become one of another kind"));
            }
            if new.name != old.name {
                let above = |n: &str| n.rsplit_once('.').map(|(above, _)| above.to_owned());
                if above(&new.name) != above(&old.name) {
                    return Err(refused("a field name cannot have a dot put in it or taken out"));
                }
                if found.iter().any(|o| o.field.name == new.name) {
                    return Err(refused(format!("the form has a field called \u{201C}{}\u{201D} already", new.name)));
                }
                free_name(&found, new.name.rsplit('.').next().unwrap_or(&new.name)).or_else(|e| if new.name.contains('.') { Ok(()) } else { Err(e) })?;
                work.at(f.number).set(b"T", text(new.name.rsplit('.').next().unwrap_or_default()));
            }
            if new.kind == FieldKind::Radio && new.on != old.on && f.widgets.iter().any(|w| w.on.as_ref().is_some_and(|on| spelled(on) == new.on)) {
                return Err(refused(format!("another button of this group stands for \u{201C}{}\u{201D} already", new.on)));
            }
            let font = String::from_utf8_lossy(&Looks::of(&f.looks).font).into_owned();
            work.write_field(f.number, Some(&old), &new, &font);
            // What nobody has filled in yet starts as it now says.
            let value = match &f.field.value {
                held if *held == old.start => new.start.clone(),
                held if held.first() == Some(&old.on) && new.on != old.on => vec![new.on.clone()],
                held => held.clone(),
            };
            if value != f.field.value {
                match held(new.kind, &value) {
                    Some(value) => work.at(f.number).set(b"V", value),
                    None => work.at(f.number).remove(b"V"),
                }
            }
            let again = old.seen() != new.seen() || old.on != new.on || value != f.field.value;
            let drawn = new.found(value, &font);
            for each in &f.widgets {
                let mut d = work.at(each.number).clone();
                work.write_place(&mut d, Some(&old), &new)?;
                if again {
                    let on = if each.at == *spot { new.on.clone() } else { each.on.as_ref().map(|on| spelled(on)).unwrap_or_default() };
                    redraw(&mut pen, &mut work.making, &drawn, &mut d, &on)?;
                }
                *work.at(each.number) = d;
            }
        }
        FormEdit::Place { places } => {
            for (spot, rect) in places {
                let (f, w) = at(*spot)?;
                let mut d = work.at(w.number).clone();
                let size = |r: Option<[f64; 4]>| r.map_or((0.0, 0.0), |r| (r[2] - r[0], r[3] - r[1]));
                let was = size(four(file, d.get(b"Rect")));
                d.set(b"Rect", work.rect(spot.0, *rect)?);
                let now = size(four(file, d.get(b"Rect")));
                if (was.0 - now.0).abs() > 0.01 || (was.1 - now.1).abs() > 0.01 {
                    redraw(&mut pen, &mut work.making, f, &mut d, &w.on.as_ref().map(|on| spelled(on)).unwrap_or_default())?;
                }
                *work.at(w.number) = d;
            }
        }
        FormEdit::Remove { spots } => {
            for page in edit.pages() {
                let marks = work.marks(page)?;
                let kept = marks.into_iter().enumerate().filter(|(n, _)| !spots.contains(&(page, *n))).map(|(_, o)| o).collect();
                work.set_marks(page, kept)?;
            }
            for f in &found {
                let (off, left): (Vec<_>, Vec<_>) = f.widgets.iter().partition(|w| spots.contains(&w.at));
                if off.is_empty() {
                    continue;
                }
                for w in &off {
                    if w.number != f.number {
                        let above = work.above(w.number);
                        work.swap(above, w.number, None);
                    }
                    work.dropped.insert(w.number);
                }
                if left.is_empty() {
                    // And whatever held only this.
                    let mut now = Some(f.number);
                    while let Some(n) = now {
                        let above = work.above(n);
                        work.swap(above, n, None);
                        work.dropped.insert(n);
                        now = above.filter(|a| as_array(file, work.at(*a).get(b"Kids")).is_none_or(|k| k.is_empty()));
                    }
                } else if f.field.kind == FieldKind::Radio && off.iter().any(|w| w.on.as_ref().map(|on| spelled(on)).as_ref() == f.field.value.first()) {
                    work.at(f.number).set(b"V", name(OFF));
                }
            }
        }
        FormEdit::Hints { hints } => {
            for (called, hint) in hints {
                for f in found.iter().filter(|f| f.field.name == *called) {
                    work.at(f.number).set(b"TU", text(hint));
                }
            }
        }
        FormEdit::InOrder { page } => {
            let mut marks = work.marks(*page)?;
            let mut here: Vec<(usize, [f64; 4])> = found
                .iter()
                .flat_map(|f| &f.widgets)
                .filter(|w| w.at.0 == *page)
                .filter_map(|w| Some((w.at.1, four(file, w.dict.get(b"Rect"))?)))
                .collect();
            let turned = inherited(file, &work.page(*page)?.1, b"Rotate").and_then(|r| r.as_i64()).unwrap_or(0).rem_euclid(360);
            // Where it is seen: how far down, how far along, how high.
            let seen = |[l, b, r, t]: [f64; 4]| match turned {
                90 => (l, b, r - l),
                180 => (b, -r, t - b),
                270 => (-r, -t, r - l),
                _ => (-t, l, t - b),
            };
            here.sort_by(|a, b| seen(a.1).0.total_cmp(&seen(b.1).0));
            let mut slots: Vec<usize> = here.iter().map(|(n, _)| *n).collect();
            slots.sort_unstable();
            let mut lines: Vec<Vec<(usize, [f64; 4])>> = Vec::new();
            for one in here {
                let (down, _, tall) = seen(one.1);
                match lines.last_mut().filter(|line| down - seen(line[0].1).0 < tall.min(seen(line[0].1).2) / 2.0) {
                    Some(line) => line.push(one),
                    None => lines.push(vec![one]),
                }
            }
            for line in &mut lines {
                line.sort_by(|a, b| seen(a.1).1.total_cmp(&seen(b.1).1));
            }
            let was = marks.clone();
            for (slot, (from, _)) in slots.into_iter().zip(lines.into_iter().flatten()) {
                marks[slot] = was[from].clone();
            }
            work.set_marks(*page, marks)?;
        }
        FormEdit::Picture { at: spot, picture } => {
            let (f, w) = at(*spot)?;
            if f.field.kind != FieldKind::Button {
                return Err(refused("only a button can have a picture on it"));
            }
            let mut d = work.at(w.number).clone();
            let mut looks = as_dict(file, d.get(b"MK")).unwrap_or_default();
            match picture {
                Some((width, height, rgba)) => {
                    let (art, w, h) = picture_art(*width, *height, rgba, &mut work.making)?;
                    looks.set(b"I", art);
                    looks.set(b"TP", number(1.0));
                    pen.art = Some((w, h));
                }
                None => {
                    looks.remove(b"I");
                    looks.remove(b"TP");
                }
            }
            d.set(b"MK", Object::Dict(looks));
            redraw(&mut pen, &mut work.making, f, &mut d, "")?;
            *work.at(w.number) = d;
        }
    }
    Ok(work.done())
}

/// Put a field on these pages, or more places of one that the form has.
fn add(work: &mut Work<'_, '_>, pen: &mut Pen<'_, '_, '_>, found: &[Found], setup: &Setup, places: &[(usize, [f32; 4])]) -> Result<()> {
    let file = work.file;
    let setup = setup.clone().checked().map_err(refused)?;
    let same = found.iter().find(|f| f.field.name == setup.name);
    if same.is_some_and(|f| f.field.kind != setup.kind) {
        return Err(refused(format!("the form has a field of another kind called \u{201C}{}\u{201D}", setup.name)));
    }
    if same.is_none() {
        free_name(found, &setup.name)?;
    }
    let field = match same {
        Some(f) => work.apart(f),
        None => {
            let kind = match setup.kind {
                FieldKind::Text => "Tx",
                FieldKind::Combo | FieldKind::List => "Ch",
                FieldKind::Signature => "Sig",
                _ => "Btn",
            };
            let field = Dict(vec![(b"FT".to_vec(), name(kind)), (b"T".to_vec(), text(&setup.name))]);
            let n = work.fresh(field);
            Work::push(&mut work.form, file, b"Fields", n);
            work.write_field(n, None, &setup, "");
            if let Some(value) = held(setup.kind, &setup.start) {
                work.at(n).set(b"V", value);
            }
            n
        }
    };
    let value = same.map_or(setup.start.clone(), |f| f.field.value.clone());
    let mut used: Vec<String> = same.iter().flat_map(|f| &f.widgets).filter_map(|w| w.on.as_ref()).map(|on| spelled(on)).collect();
    for (page, rect) in places {
        let mut setup = setup.clone();
        if setup.kind == FieldKind::Radio && used.contains(&setup.on) {
            setup.on = (used.len() + 1..).map(|n| format!("Choice{n}")).find(|on| !used.contains(on)).unwrap_or_default();
        }
        used.push(setup.on.clone());
        let (number, sheet) = work.page(*page)?;
        let turned = inherited(file, &sheet, b"Rotate").and_then(|r| r.as_i64()).unwrap_or(0).rem_euclid(360);
        let Object::Dict(mut d) = dict(vec![
            (b"Type", name("Annot")),
            (b"Subtype", name("Widget")),
            (b"Parent", refer(field)),
            (b"P", refer(number)),
            (b"Rect", work.rect(*page, *rect)?),
        ]) else {
            unreachable!("made as one")
        };
        if turned != 0 {
            d.set(b"MK", dict(vec![(b"R", super::number(turned as f64))]));
        }
        work.write_place(&mut d, None, &setup)?;
        redraw(pen, &mut work.making, &setup.found(value.clone(), ""), &mut d, &setup.on)?;
        let n = work.fresh(d);
        Work::push(work.at(field), file, b"Kids", n);
        let mut marks = work.marks(*page)?;
        marks.push(refer(n));
        work.set_marks(*page, marks)?;
    }
    Ok(())
}

/// Whether a new field can be called this.
fn free_name(found: &[Found], called: &str) -> Result<()> {
    if called.contains('.') {
        return Err(refused("a field name cannot have a dot in it"));
    }
    let inside = format!("{called}.");
    if found.iter().any(|f| f.field.name.starts_with(&inside)) {
        return Err(refused(format!("other fields are kept under the name \u{201C}{called}\u{201D}")));
    }
    Ok(())
}

impl Format {
    /// The two scripts that say this: how it is shown, and what may be typed.
    fn scripts(&self) -> (String, String) {
        let both = |what: &str, shown: &str, typed: &str, args: String| (format!("AF{what}_{shown}({args});"), format!("AF{what}_{typed}({args});"));
        match self {
            Format::Plain => (String::new(), String::new()),
            Format::Number(n) if n.percent => both("Percent", "Format", "Keystroke", format!("{}, {}", n.decimals, n.marks)),
            Format::Number(n) => {
                let args = format!("{}, {}, {}, 0, {}, {}", n.decimals, n.marks, if n.brackets { 2 } else { 0 }, call_of(&n.currency), n.currency_first);
                both("Number", "Format", "Keystroke", args)
            }
            Format::Date(p) => both("Date", "FormatEx", "KeystrokeEx", call_of(p)),
            Format::Time => both("Time", "Format", "Keystroke", "0".into()),
            Format::Special(k) => both("Special", "Format", "Keystroke", k.to_string()),
        }
    }
}

impl Total {
    fn script(&self) -> String {
        let Total::Of(sum, names) = self else { return String::new() };
        let sum = match sum {
            Sum::Sum => "SUM",
            Sum::Product => "PRD",
            Sum::Average => "AVG",
            Sum::Least => "MIN",
            Sum::Most => "MAX",
        };
        format!("AFSimple_Calculate(\"{sum}\", new Array({}));", names.iter().map(|n| call_of(n)).collect::<Vec<_>>().join(", "))
    }
}

/// Put a signature in a place made for one, which then says who signed. Gives the objects
/// changed and the ones added, numbered from `next` on.
pub(crate) fn sign_in(file: &File<'_>, called: &str, signature: u32, next: u32, said: &str, faces: &[String]) -> Result<(Objects, Objects)> {
    let reader = reader_of(file);
    let found = reader.fields()?;
    let f = found.iter().find(|f| f.field.kind == FieldKind::Signature && f.field.name == called);
    let f = f.ok_or_else(|| refused(format!("there is no place to sign called \u{201C}{called}\u{201D}")))?;
    if !f.field.value.is_empty() {
        return Err(refused(format!("\u{201C}{called}\u{201D} is signed already")));
    }
    let mut dicts = BTreeMap::new();
    let mut own = as_dict(file, Some(&refer(f.number))).unwrap_or_default();
    own.set(b"V", refer(signature));
    dicts.insert(f.number, own);
    let mut making = Making { next, added: Vec::new() };
    let mut pen = Pen { reader: &reader, faces, plain: None, art: None };
    let words = Setup { lines: true, size: 0.0, ..Setup::new(FieldKind::Text, called) }.found(vec![said.into()], "");
    for w in &f.widgets {
        // A name with letters nothing here has leaves the place as it was drawn.
        let Ok(drawing) = pen.draw(&mut making, &words, &w.dict) else { continue };
        let mut d = dicts.remove(&w.number).unwrap_or_else(|| w.dict.clone());
        d.set(b"AP", dict(vec![(b"N", drawing)]));
        dicts.insert(w.number, d);
    }
    Ok((dicts.into_iter().map(|(n, d)| (n, body(&Object::Dict(d)))).collect(), making.added))
}

type Objects = Vec<(u32, Vec<u8>)>;
