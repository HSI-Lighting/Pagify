//! Articles: the boxes a long text is read through, one after the other, in a
//! reader that follows them (ISO 32000-1 12.4.3).
//!
//! A box is kept on its page as a comment of [`CommentKind::Article`], so that it
//! can be picked up, moved, renamed and undone like any other. What a reader
//! follows is written here at every save: a thread for each title, listed in the
//! catalogue, with a bead for each box. Boxes that share a title are one article,
//! read in page order.

use super::comment::{Kept, COMMENT_KEY};
use super::measure::{as_array, as_dict, dict, four, name, number, pages_of, read_text, text};
use super::{write_object, Dict, File, Object};
use crate::document::{Annotation, CommentKind};
use crate::error::Result;

/// Says a thread is one written here, to be written afresh by the next save.
const OURS: &[u8] = b"PagifyArticle";

/// One article: its title, and each box as its page's object number and rectangle.
type Article = (String, Vec<(u32, [f64; 4])>);

fn reference(number: u32) -> Object {
    Object::Reference(number, 0)
}

/// The articles the boxes on the pages make.
fn drawn(file: &File<'_>, pages: &[super::flatten::PageAt]) -> Vec<Article> {
    let mut articles: Vec<Article> = Vec::new();
    for page in pages {
        for annot in as_array(file, page.dict.get(b"Annots")).unwrap_or_default() {
            let Some(annot) = as_dict(file, Some(&annot)) else { continue };
            let held = |key: &[u8]| read_text(&file.resolve(annot.get(key)?).ok()?);
            let kept = held(COMMENT_KEY.as_bytes()).and_then(|kept| serde_json::from_str::<Kept>(&kept).ok());
            let Some(Annotation::Comment { what: CommentKind::Article, text, .. }) = kept.map(|k| k.mark) else { continue };
            let Some(rect) = four(file, annot.get(b"Rect")) else { continue };
            let title = held(b"Contents").unwrap_or(text);
            match articles.iter_mut().find(|(known, _)| *known == title) {
                Some((_, beads)) => beads.push((page.number, rect)),
                None => articles.push((title, vec![(page.number, rect)])),
            }
        }
    }
    articles
}

/// A thread's beads, as their object numbers and dictionaries, first to last.
fn beads_of(file: &File<'_>, thread: &Dict) -> Vec<(u32, Dict)> {
    let mut beads: Vec<(u32, Dict)> = Vec::new();
    let mut at = thread.get(b"F").and_then(Object::as_reference).map(|(n, _)| n);
    while let Some(n) = at.filter(|n| !beads.iter().any(|(seen, _)| seen == n)) {
        let Some(bead) = as_dict(file, Some(&reference(n))) else { break };
        at = bead.get(b"N").and_then(Object::as_reference).map(|(n, _)| n);
        beads.push((n, bead));
    }
    beads
}

/// `bytes` with a thread for every article drawn on its pages, and none for one
/// that has gone. Threads another program wrote are left alone, and bytes whose
/// threads are already right come back as they went in.
pub(super) fn thread(bytes: Vec<u8>, append: bool) -> Result<Vec<u8>> {
    let held = |key: &[u8]| bytes.windows(key.len()).any(|w| w == key);
    if !held(b"\"article\"") && !held(OURS) && !held(&hex_of("\"article\"")) {
        return Ok(bytes);
    }
    let file = File::parse(&bytes)?;
    let pages = pages_of(&file)?;
    let wanted = drawn(&file, &pages);

    let Some((root_number, _)) = file.trailer().get(b"Root").and_then(Object::as_reference) else { return Ok(bytes) };
    let Some(mut root) = as_dict(&file, Some(&reference(root_number))) else { return Ok(bytes) };
    let (mut threads, mut old) = (Vec::new(), Vec::new());
    for item in as_array(&file, root.get(b"Threads")).unwrap_or_default() {
        match (item.as_reference(), as_dict(&file, Some(&item))) {
            (Some((n, _)), Some(thread)) if thread.get(OURS).is_some() => old.push((n, thread)),
            _ => threads.push(item),
        }
    }

    let mut free: Vec<u32> = Vec::new();
    let mut written: Vec<Article> = Vec::new();
    for (n, thread) in &old {
        let beads = beads_of(&file, thread);
        let title = as_dict(&file, thread.get(b"I"))
            .and_then(|info| read_text(&file.resolve(info.get(b"Title")?).ok()?))
            .unwrap_or_default();
        let places = beads
            .iter()
            .filter_map(|(_, bead)| Some((bead.get(b"P")?.as_reference()?.0, four(&file, bead.get(b"R"))?)))
            .collect();
        written.push((title, places));
        free.push(*n);
        free.extend(beads.iter().map(|(n, _)| *n));
    }
    if written == wanted {
        return Ok(bytes);
    }

    let mut next = file.next_object_number()?;
    let (mut replacements, mut extra): (Vec<(u32, Vec<u8>)>, Vec<(u32, Vec<u8>)>) = (Vec::new(), Vec::new());
    let body = |object: &Object| {
        let mut out = Vec::new();
        write_object(&mut out, object);
        out
    };
    let old_beads = free.clone();
    // The numbers the last save's threads had are used again before new ones are.
    let mut put = |numbers: &[u32], objects: Vec<Object>, replacements: &mut Vec<(u32, Vec<u8>)>| {
        for (n, object) in numbers.iter().zip(objects) {
            if old_beads.contains(n) { &mut *replacements } else { &mut extra }.push((*n, body(&object)));
        }
    };
    let mut on_pages: Vec<(u32, u32)> = Vec::new();
    for (title, boxes) in &wanted {
        let numbers: Vec<u32> = (0..=boxes.len())
            .map(|_| {
                free.pop().unwrap_or_else(|| {
                    next += 1;
                    next - 1
                })
            })
            .collect();
        let (thread, beads) = (numbers[0], &numbers[1..]);
        let mut objects = vec![dict(vec![
            (b"Type", name("Thread")),
            (b"F", reference(beads[0])),
            (b"I", dict(vec![(b"Title", text(title))])),
            (OURS, Object::Bool(true)),
        ])];
        for (i, (page, rect)) in boxes.iter().enumerate() {
            // A ring: the last bead's next is the first.
            objects.push(dict(vec![
                (b"Type", name("Bead")),
                (b"T", reference(thread)),
                (b"N", reference(beads[(i + 1) % beads.len()])),
                (b"V", reference(beads[(i + beads.len() - 1) % beads.len()])),
                (b"P", reference(*page)),
                (b"R", Object::Array(rect.iter().map(|n| number(*n)).collect())),
            ]));
            on_pages.push((*page, beads[i]));
        }
        put(&numbers, objects, &mut replacements);
        threads.push(reference(thread));
    }
    // What is left over is nobody's now.
    replacements.extend(free.iter().map(|n| (*n, b"null".to_vec())));

    for page in &pages {
        let was = as_array(&file, page.dict.get(b"B")).unwrap_or_default();
        let mut beads: Vec<Object> =
            was.iter().filter(|b| b.as_reference().is_none_or(|(n, _)| !old_beads.contains(&n))).cloned().collect();
        beads.extend(on_pages.iter().filter(|(on, _)| *on == page.number).map(|(_, bead)| reference(*bead)));
        if beads == was {
            continue;
        }
        let mut dict = page.dict.clone();
        if beads.is_empty() { dict.remove(b"B") } else { dict.set(b"B", Object::Array(beads)) }
        replacements.push((page.number, body(&Object::Dict(dict))));
    }
    if threads.is_empty() { root.remove(b"Threads") } else { root.set(b"Threads", Object::Array(threads)) }
    replacements.push((root_number, body(&Object::Dict(root))));

    if append {
        file.append_revision(&replacements, &extra)
    } else {
        file.rewrite_adding(&replacements, &extra, &Dict::default())
    }
}

/// `text` as the digits a hex string holds, which is how a kept mark is written.
fn hex_of(text: &str) -> Vec<u8> {
    text.bytes().flat_map(|b| format!("{b:02X}").into_bytes()).collect()
}
