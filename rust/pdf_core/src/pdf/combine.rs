//! Several files' pages as one new file.
//!
//! Written object by object rather than through PDFium's page importer, which
//! leaves behind everything that is not on a page: the bookmarks, the form the
//! fields belong to, which layers are off, and where a link inside a file goes.
//! The files themselves are only read.
// ponytail: files attached to a document as a whole, its page labels and its tags
// for screen readers stay behind. Carry them here if somebody misses them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::flatten::PageAt;
use super::lift::whole_file;
use super::measure::{as_array, as_dict, dict, inherited, name, pages_of, read_text, text};
use super::{write_object, write_stream, Dict, File, Object};
use crate::error::{PdfError, Result};

/// One file, and what is wanted of it.
pub struct Part {
    pub bytes: Vec<u8>,
    /// Its pages, from 0, in the order they go in. A page named twice goes in once.
    pub pages: Vec<usize>,
    /// The bookmark its first page gets, with the file's own underneath.
    pub title: String,
}

const CATALOGUE: u32 = 1;
const TREE: u32 = 2;

fn reference(number: u32) -> Object {
    Object::Reference(number, 0)
}

fn count(n: i64) -> Object {
    Object::Number(n.to_string().into_bytes())
}

/// A bookmark, ready to be written.
struct Mark {
    entries: Dict,
    under: Vec<Mark>,
}

/// The new file: each object's body once it is known.
struct Out {
    objects: Vec<Option<Vec<u8>>>,
}

impl Out {
    fn reserve(&mut self) -> u32 {
        self.objects.push(None);
        self.objects.len() as u32
    }

    fn put(&mut self, number: u32, object: &Object) {
        let mut body = Vec::new();
        write_object(&mut body, object);
        self.objects[number as usize - 1] = Some(body);
    }

    /// `marks` as a chain under `parent`: its first, its last, and how many there are.
    fn chain(&mut self, marks: Vec<Mark>, parent: u32) -> Option<(u32, u32, i64)> {
        let numbers: Vec<u32> = marks.iter().map(|_| self.reserve()).collect();
        for (i, Mark { mut entries, under }) in marks.into_iter().enumerate() {
            entries.set(b"Parent", reference(parent));
            if i > 0 {
                entries.set(b"Prev", reference(numbers[i - 1]));
            }
            if let Some(next) = numbers.get(i + 1) {
                entries.set(b"Next", reference(*next));
            }
            if let Some((first, last, inside)) = self.chain(under, numbers[i]) {
                entries.set(b"First", reference(first));
                entries.set(b"Last", reference(last));
                // Negative: shown closed.
                entries.set(b"Count", count(-inside));
            }
            self.put(numbers[i], &Object::Dict(entries));
        }
        Some((*numbers.first()?, *numbers.last()?, numbers.len() as i64))
    }
}

/// Copies one file's objects into the new one.
struct Source<'f, 'a> {
    file: &'f File<'a>,
    root: Dict,
    pages: Vec<PageAt>,
    /// Places the file gives a name to.
    places: BTreeMap<String, Object>,
    /// Its object to the new one. `None` for what stays behind.
    numbers: BTreeMap<u32, Option<u32>>,
    waiting: VecDeque<(u32, Object)>,
}

impl<'f, 'a> Source<'f, 'a> {
    fn new(file: &'f File<'a>) -> Result<Self> {
        let root = as_dict(file, file.trailer().get(b"Root")).unwrap_or_default();
        let mut places = BTreeMap::new();
        if let Some(old) = as_dict(file, root.get(b"Dests")) {
            places.extend(old.0.into_iter().map(|(k, v)| (k.iter().map(|b| *b as char).collect(), v)));
        }
        let mut nodes: Vec<Object> =
            as_dict(file, root.get(b"Names")).and_then(|n| n.get(b"Dests").cloned()).into_iter().collect();
        let mut seen = BTreeSet::new();
        while let Some(node) = nodes.pop() {
            if node.as_reference().is_some_and(|(n, _)| !seen.insert(n)) {
                continue;
            }
            let Some(node) = as_dict(file, Some(&node)) else { continue };
            nodes.extend(as_array(file, node.get(b"Kids")).unwrap_or_default());
            for pair in as_array(file, node.get(b"Names")).unwrap_or_default().chunks_exact(2) {
                if let Some(key) = file.resolve(&pair[0]).ok().and_then(|k| read_text(&k)) {
                    places.insert(key, pair[1].clone());
                }
            }
        }
        Ok(Source { file, root, pages: pages_of(file)?, places, numbers: BTreeMap::new(), waiting: VecDeque::new() })
    }

    /// Where a link or bookmark goes, by its page and not by a name the new file
    /// would not know.
    fn place(&self, dest: &Object) -> Object {
        let named = match self.file.resolve(dest) {
            Ok(Object::Name(n)) => self.places.get(&n.iter().map(|b| *b as char).collect::<String>()),
            Ok(other) => read_text(&other).and_then(|key| self.places.get(&key)),
            Err(_) => None,
        };
        let found = self.file.resolve(named.unwrap_or(dest)).unwrap_or(Object::Null);
        let mut found = match found {
            Object::Dict(d) => d.get(b"D").and_then(|d| self.file.resolve(d).ok()).unwrap_or(Object::Null),
            other => other,
        };
        if let Object::Array(items) = &mut found {
            // Some writers give the page's place where its object belongs.
            let page = items.first().and_then(Object::as_i64).and_then(|n| self.pages.get(usize::try_from(n).ok()?));
            if let Some(page) = page {
                items[0] = reference(page.number);
            }
        }
        found
    }

    /// The new number of one of this file's objects, or `None` if it stays behind:
    /// a page that was not chosen, what is on it, or the document it came from.
    fn number(&mut self, out: &mut Out, source: u32) -> Option<u32> {
        if let Some(known) = self.numbers.get(&source) {
            return *known;
        }
        let object = self.file.object(source).ok()?;
        let kind = object.as_dict().and_then(|d| d.get(b"Type")).and_then(Object::as_name);
        let copy = (object != Object::Null && !matches!(kind, Some(b"Page" | b"Pages" | b"Catalog"))).then(|| out.reserve());
        self.numbers.insert(source, copy);
        if let Some(copy) = copy {
            self.waiting.push_back((copy, object));
        }
        copy
    }

    fn object(&mut self, out: &mut Out, object: &Object) -> Object {
        match object {
            Object::Reference(n, _) => self.number(out, *n).map_or(Object::Null, reference),
            Object::Array(items) => Object::Array(items.iter().map(|item| self.object(out, item)).collect()),
            Object::Dict(d) => Object::Dict(self.dict(out, d)),
            other => other.clone(),
        }
    }

    fn dict(&mut self, out: &mut Out, from: &Dict) -> Dict {
        let goes = from.get(b"S").and_then(Object::as_name) == Some(b"GoTo");
        let signature = from.get(b"FT").and_then(Object::as_name) == Some(b"Sig");
        let mut copy = Dict::default();
        for (key, value) in &from.0 {
            let made = match key.as_slice() {
                // Tags, and a signature: neither says anything true about the new file.
                b"StructParent" | b"StructParents" => continue,
                b"V" if signature => continue,
                b"Dest" => self.place(value),
                b"D" if goes => self.place(value),
                _ => value.clone(),
            };
            let mut made = self.object(out, &made);
            if let (b"Kids" | b"Annots", Object::Array(items)) = (key.as_slice(), &mut made) {
                items.retain(|item| *item != Object::Null);
            }
            if made != Object::Null {
                copy.0.push((key.clone(), made));
            }
        }
        copy
    }

    /// Everything the copied objects lead to.
    fn finish(&mut self, out: &mut Out) {
        while let Some((copy, object)) = self.waiting.pop_front() {
            match object {
                Object::Stream(mut d, raw) => {
                    d.remove(b"Length");
                    let d = self.dict(out, &d);
                    out.objects[copy as usize - 1] = Some(write_stream(&d, &self.file.bytes()[raw]));
                }
                other => {
                    let made = self.object(out, &other);
                    out.put(copy, &made);
                }
            }
        }
    }

    /// The file's own bookmarks that still have somewhere to go.
    fn marks(&mut self, out: &mut Out, parent: &Dict, depth: usize, seen: &mut BTreeSet<u32>) -> Vec<Mark> {
        let mut marks = Vec::new();
        let mut at = parent.get(b"First").and_then(Object::as_reference);
        while let Some((n, _)) = at.filter(|(n, _)| depth < 64 && seen.insert(*n)) {
            let Some(item) = as_dict(self.file, Some(&reference(n))) else { break };
            at = item.get(b"Next").and_then(Object::as_reference);
            let under = self.marks(out, &item, depth + 1, seen);
            let mut entries = Dict::default();
            for key in [&b"Title"[..], b"C", b"F"] {
                if let Some(value) = item.get(key).and_then(|v| self.file.resolve(v).ok()) {
                    entries.set(key, self.object(out, &value));
                }
            }
            let action = as_dict(self.file, item.get(b"A"));
            let goes = action.as_ref().is_some_and(|a| a.get(b"S").and_then(Object::as_name) == Some(b"GoTo"));
            let dest = item.get(b"Dest").or(action.as_ref().filter(|_| goes).and_then(|a| a.get(b"D"))).cloned();
            let mut leads = false;
            if let Some(dest) = dest {
                let place = self.place(&dest);
                if let Object::Array(items) = self.object(out, &place) {
                    leads = items.first().is_some_and(|page| page.as_reference().is_some());
                    if leads {
                        entries.set(b"Dest", Object::Array(items));
                    }
                }
            } else if let Some(action) = &action {
                let action = self.dict(out, action);
                entries.set(b"A", Object::Dict(action));
                leads = true;
            }
            if leads || !under.is_empty() {
                marks.push(Mark { entries, under });
            }
        }
        marks
    }
}

/// The form the new file gets.
#[derive(Default)]
struct Form {
    fields: Vec<Object>,
    order: Vec<Object>,
    resources: Dict,
    names: BTreeSet<String>,
    asks_for_drawing: bool,
}

impl Form {
    /// The fields on the pages of `source` that are in the new file.
    // ponytail: a script that names a field renamed here loses it, and two files whose
    // forms call different fonts by one name share the first's.
    fn take(&mut self, source: &mut Source<'_, '_>, out: &mut Out, chosen: &[usize]) {
        let file = source.file;
        let Some(form) = as_dict(file, source.root.get(b"AcroForm")) else { return };
        let mut done = BTreeSet::new();
        for &index in chosen {
            for mark in as_array(file, source.pages[index].dict.get(b"Annots")).unwrap_or_default() {
                let Some((mut at, _)) = mark.as_reference() else { continue };
                let Some(mut field) = as_dict(file, Some(&mark)) else { continue };
                if field.get(b"Subtype").and_then(Object::as_name) != Some(b"Widget") {
                    continue;
                }
                for _ in 0..64 {
                    let Some((up, _)) = field.get(b"Parent").and_then(Object::as_reference) else { break };
                    let Some(parent) = as_dict(file, Some(&reference(up))) else { break };
                    (at, field) = (up, parent);
                }
                if !done.insert(at) {
                    continue;
                }
                let Some(copy) = source.number(out, at) else { continue };
                self.fields.push(reference(copy));
                // What it took from the form it was in, it now says itself.
                for key in [&b"DA"[..], b"Q"] {
                    if let (None, Some(value)) = (field.get(key), form.get(key)) {
                        field.set(key, value.clone());
                    }
                }
                let called = field.get(b"T").and_then(|t| read_text(&file.resolve(t).ok()?)).unwrap_or_default();
                let mut own = called.clone();
                let mut n = 2;
                while !self.names.insert(own.clone()) {
                    own = format!("{called}_{n}");
                    n += 1;
                }
                if own != called {
                    field.set(b"T", text(&own));
                }
                if let Some(waiting) = source.waiting.iter_mut().find(|(number, _)| *number == copy) {
                    waiting.1 = Object::Dict(field);
                }
            }
        }
        if done.is_empty() {
            return;
        }
        self.asks_for_drawing |= form.get(b"NeedAppearances") == Some(&Object::Bool(true));
        for item in as_array(file, form.get(b"CO")).unwrap_or_default() {
            // Only a field that came along: asking for its number would bring it.
            if let Some(Some(copy)) = item.as_reference().and_then(|(n, _)| source.numbers.get(&n)) {
                self.order.push(reference(*copy));
            }
        }
        for (category, theirs) in as_dict(file, form.get(b"DR")).unwrap_or_default().0 {
            let Some(theirs) = as_dict(file, Some(&theirs)) else { continue };
            let mut ours = self.resources.get(&category).and_then(Object::as_dict).cloned().unwrap_or_default();
            for (called, value) in &theirs.0 {
                if ours.get(called).is_none() {
                    let value = source.object(out, value);
                    ours.set(called, value);
                }
            }
            self.resources.set(&category, Object::Dict(ours));
        }
    }

    fn written(self) -> Option<Object> {
        if self.fields.is_empty() {
            return None;
        }
        let mut form = Dict(vec![(b"Fields".to_vec(), Object::Array(self.fields))]);
        if !self.order.is_empty() {
            form.set(b"CO", Object::Array(self.order));
        }
        if !self.resources.0.is_empty() {
            form.set(b"DR", Object::Dict(self.resources));
        }
        if self.asks_for_drawing {
            form.set(b"NeedAppearances", Object::Bool(true));
        }
        Some(Object::Dict(form))
    }
}

/// The layers of every file, and which of them are off.
#[derive(Default)]
struct Layers {
    all: Vec<Object>,
    lists: BTreeMap<&'static [u8], Vec<Object>>,
}

impl Layers {
    fn take(&mut self, source: &mut Source<'_, '_>, out: &mut Out) {
        let file = source.file;
        let Some(layers) = as_dict(file, source.root.get(b"OCProperties")) else { return };
        let all = as_array(file, layers.get(b"OCGs")).unwrap_or_default();
        let shown = as_dict(file, layers.get(b"D")).unwrap_or_default();
        let list = |key: &[u8]| as_array(file, shown.get(key)).unwrap_or_default();
        let off = if shown.get(b"BaseState").and_then(Object::as_name) == Some(b"OFF") {
            let on = list(b"ON");
            all.iter().filter(|layer| !on.contains(layer)).cloned().collect()
        } else {
            list(b"OFF")
        };
        for layer in &all {
            self.all.push(source.object(out, layer));
        }
        for (key, items) in [
            (&b"OFF"[..], off),
            (b"Order", list(b"Order")),
            (b"RBGroups", list(b"RBGroups")),
            (b"Locked", list(b"Locked")),
            (b"AS", list(b"AS")),
        ] {
            let items: Vec<Object> = items.iter().map(|item| source.object(out, item)).collect();
            self.lists.entry(key).or_default().extend(items);
        }
    }

    fn written(self) -> Option<Object> {
        if self.all.is_empty() {
            return None;
        }
        let shown = self.lists.into_iter().filter(|(_, items)| !items.is_empty());
        let shown = Dict(shown.map(|(key, items)| (key.to_vec(), Object::Array(items))).collect());
        Some(dict(vec![(b"OCGs", Object::Array(self.all)), (b"D", Object::Dict(shown))]))
    }
}

/// One new file with every part's pages, in order.
///
/// The bytes have to be a file [`File`] reads: PDFium's own writing of it.
pub fn combine(parts: &[Part]) -> Result<Vec<u8>> {
    let mut out = Out { objects: vec![None, None] };
    let (mut kids, mut marks) = (Vec::new(), Vec::new());
    let (mut form, mut layers) = (Form::default(), Layers::default());
    for part in parts {
        let file = File::parse(&part.bytes)?;
        let mut source = Source::new(&file)?;
        let mut chosen: Vec<usize> = Vec::new();
        for &index in &part.pages {
            if index >= source.pages.len() {
                return Err(PdfError::PageOutOfRange { index, count: source.pages.len() });
            }
            if !chosen.contains(&index) {
                chosen.push(index);
            }
        }
        // The chosen pages have their numbers before anything that leads to one is
        // copied; what is on the others has none, so nothing brings it along.
        for (index, page) in source.pages.iter().enumerate() {
            if !chosen.contains(&index) {
                let theirs = as_array(&file, page.dict.get(b"Annots")).unwrap_or_default();
                source.numbers.extend(theirs.iter().filter_map(Object::as_reference).map(|(n, _)| (n, None)));
            }
        }
        for &index in &chosen {
            let number = out.reserve();
            source.numbers.insert(source.pages[index].number, Some(number));
            kids.push(reference(number));
        }
        form.take(&mut source, &mut out, &chosen);
        for &index in &chosen {
            let page = &source.pages[index];
            let (number, resources, mut page) = (page.number, page.resources.clone(), page.dict.clone());
            for key in [&b"MediaBox"[..], b"CropBox", b"Rotate"] {
                if let Some(value) = inherited(&file, &page, key) {
                    page.set(key, value);
                }
            }
            if let Some(resources) = resources {
                page.set(b"Resources", resources);
            }
            // The tree it was in, and the articles that ran through it.
            page.remove(b"Parent");
            page.remove(b"B");
            let mut page = source.dict(&mut out, &page);
            page.set(b"Parent", reference(TREE));
            if let Some(Some(copy)) = source.numbers.get(&number).copied() {
                out.put(copy, &Object::Dict(page));
            }
        }
        layers.take(&mut source, &mut out);
        let outlines = as_dict(&file, source.root.get(b"Outlines")).unwrap_or_default();
        let under = source.marks(&mut out, &outlines, 0, &mut BTreeSet::new());
        if let Some(first) = chosen.first() {
            let first = source.numbers[&source.pages[*first].number].map_or(Object::Null, reference);
            let entries = vec![(&b"Title"[..], text(&part.title)), (b"Dest", Object::Array(vec![first, name("Fit")]))];
            let Object::Dict(entries) = dict(entries) else { unreachable!("made as one") };
            marks.push(Mark { entries, under });
        }
        source.finish(&mut out);
    }
    if kids.is_empty() {
        return Err(PdfError::InvalidArgument("there are no pages to combine".into()));
    }

    let mut root = Dict(vec![(b"Type".to_vec(), name("Catalog")), (b"Pages".to_vec(), reference(TREE))]);
    let outlines = out.reserve();
    if let Some((first, last, n)) = out.chain(marks, outlines) {
        let top = vec![
            (&b"Type"[..], name("Outlines")),
            (b"First", reference(first)),
            (b"Last", reference(last)),
            (b"Count", count(n)),
        ];
        out.put(outlines, &dict(top));
        root.set(b"Outlines", reference(outlines));
        root.set(b"PageMode", name("UseOutlines"));
    }
    for (key, value) in [(&b"AcroForm"[..], form.written()), (b"OCProperties", layers.written())] {
        if let Some(value) = value {
            root.set(key, value);
        }
    }
    out.put(CATALOGUE, &Object::Dict(root));
    let pages = kids.len() as i64;
    out.put(TREE, &dict(vec![(b"Type", name("Pages")), (b"Kids", Object::Array(kids)), (b"Count", count(pages))]));
    let objects: Vec<Vec<u8>> = out.objects.into_iter().map(|body| body.unwrap_or_else(|| b"null".to_vec())).collect();
    Ok(whole_file(&objects))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(objects: &[&str], pages: &[usize], title: &str) -> Part {
        let objects: Vec<Vec<u8>> = objects.iter().map(|o| o.as_bytes().to_vec()).collect();
        Part { bytes: whole_file(&objects), pages: pages.to_vec(), title: title.into() }
    }

    /// Three pages: a named link from the first to the third, a text field on the
    /// first, bookmarks to the second and third, and a layer that is off.
    fn sample(pages: &[usize], title: &str) -> Part {
        part(
            &[
                "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [7 0 R 8 0 R] /DA (/Helv 9 Tf) /DR << /Font << /Helv 9 0 R >> >> >> \
                 /Outlines 10 0 R /Names << /Dests << /Names [(there) [5 0 R /Fit]] >> >> \
                 /OCProperties << /OCGs [13 0 R] /D << /OFF [13 0 R] >> >> >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 200 300] /Rotate 90 >>",
                "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] /StructParents 4 >>",
                "<< /Type /Page /Parent 2 0 R /Annots [8 0 R] /Contents 14 0 R >>",
                "<< /Type /Page /Parent 2 0 R >>",
                "<< /Subtype /Link /Rect [0 0 9 9] /A << /S /GoTo /D (there) >> >>",
                "<< /Subtype /Widget /FT /Tx /T (name) /V (kept) /Rect [0 0 9 9] /P 3 0 R >>",
                "<< /Subtype /Widget /FT /Tx /T (secret) /V (UNCHOSEN) /Rect [0 0 9 9] /P 4 0 R >>",
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
                "<< /Type /Outlines /First 11 0 R /Last 12 0 R /Count 2 >>",
                "<< /Title (Two) /Parent 10 0 R /Next 12 0 R /Dest [4 0 R /Fit] >>",
                "<< /Title (Three) /Parent 10 0 R /Prev 11 0 R /Dest (there) >>",
                "<< /Type /OCG /Name (Hidden) >>",
                "<< /Length 10 >>\nstream\n% UNCHOSEN\nendstream",
            ],
            pages,
            title,
        )
    }

    fn at(file: &File<'_>, from: &Dict, key: &[u8]) -> Dict {
        as_dict(file, from.get(key)).unwrap_or_else(|| panic!("no {}", String::from_utf8_lossy(key)))
    }

    #[test]
    fn what_is_not_on_a_page_comes_along_and_what_was_not_chosen_does_not() {
        let bytes = combine(&[sample(&[0, 2], "First"), sample(&[2, 0], "Second")]).expect("combined");
        assert!(!bytes.windows(8).any(|w| w == b"UNCHOSEN"), "the page left out is not in the file");
        let file = File::parse(&bytes).expect("a file");
        let root = at(&file, file.trailer(), b"Root");
        let pages = pages_of(&file).expect("pages");
        assert_eq!(pages.len(), 4);
        for page in &pages {
            assert_eq!(super::super::measure::four(&file, page.dict.get(b"MediaBox")), Some([0.0, 0.0, 200.0, 300.0]));
            assert_eq!(page.dict.get(b"Rotate").and_then(Object::as_i64), Some(90));
        }

        // The link of the second file goes to the second file's third page.
        let link = as_dict(&file, as_array(&file, pages[3].dict.get(b"Annots")).unwrap().first()).unwrap();
        let place = as_array(&file, at(&file, &link, b"A").get(b"D")).expect("by its page, not its name");
        assert_eq!(place[0].as_reference().unwrap().0, pages[2].number);

        // One bookmark for each file, with the file's own that still lead somewhere.
        let title = |d: &Dict| read_text(d.get(b"Title").unwrap()).unwrap();
        let first = at(&file, &at(&file, &root, b"Outlines"), b"First");
        let second = at(&file, &first, b"Next");
        assert_eq!((title(&first), title(&second)), ("First".into(), "Second".into()));
        let inside = at(&file, &second, b"First");
        assert_eq!(title(&inside), "Three");
        assert!(inside.get(b"Next").is_none(), "nothing leads to a page left out");
        assert_eq!(as_array(&file, inside.get(b"Dest")).unwrap()[0].as_reference().unwrap().0, pages[2].number);

        // Both forms, their fields told apart.
        let form = at(&file, &root, b"AcroForm");
        let names: Vec<String> = as_array(&file, form.get(b"Fields"))
            .unwrap()
            .iter()
            .map(|f| read_text(as_dict(&file, Some(f)).unwrap().get(b"T").unwrap()).unwrap())
            .collect();
        assert_eq!(names, ["name", "name_2"]);
        let field = as_dict(&file, as_array(&file, form.get(b"Fields")).unwrap().get(1)).unwrap();
        assert_eq!(field.get(b"P").and_then(Object::as_reference).unwrap().0, pages[3].number);
        assert!(field.get(b"DA").is_some(), "the look it had from its form");
        assert!(at(&file, &at(&file, &form, b"DR"), b"Font").get(b"Helv").is_some());

        let shown = at(&file, &at(&file, &root, b"OCProperties"), b"D");
        assert_eq!(as_array(&file, shown.get(b"OFF")).unwrap().len(), 2, "a layer that was off is off");
    }

    #[test]
    fn no_pages_is_refused() {
        assert!(combine(&[]).is_err());
        assert!(combine(&[sample(&[3], "past the end")]).is_err());
    }
}
