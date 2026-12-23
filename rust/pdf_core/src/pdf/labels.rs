//! What each page is called: i, ii, iii, 1, 2, A-1 (ISO 32000-1 12.4.2).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::measure::{as_array, as_dict, dict, name, number, read_text, text};
use super::page_marks::{roman, Edited};
use super::{write_object, File, Object};
use crate::error::{PdfError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LabelStyle {
    /// 1, 2, 3
    Digits,
    /// i, ii, iii
    SmallRoman,
    Roman,
    /// a … z, aa … zz
    SmallLetters,
    Letters,
    /// Only what stands in front.
    None,
}

/// How pages are called from one of them on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Label {
    pub style: LabelStyle,
    pub prefix: String,
    pub first: i64,
}

impl Default for Label {
    fn default() -> Self {
        Label { style: LabelStyle::Digits, prefix: String::new(), first: 1 }
    }
}

impl Label {
    /// The name of the page `n` after the first.
    pub fn at(&self, n: usize) -> String {
        let n = self.first.saturating_add(n as i64);
        let letters = |first: u8| {
            let n = n.max(1) - 1;
            // A page label of a thousand letters is nobody's wish.
            String::from_utf8(vec![first + (n % 26) as u8; (n / 26 + 1).min(100) as usize]).unwrap_or_default()
        };
        let own = match self.style {
            LabelStyle::Digits => n.to_string(),
            LabelStyle::SmallRoman => roman(n),
            LabelStyle::Roman => roman(n).to_uppercase(),
            LabelStyle::SmallLetters => letters(b'a'),
            LabelStyle::Letters => letters(b'A'),
            LabelStyle::None => String::new(),
        };
        format!("{}{own}", self.prefix)
    }
}

/// Each page a new way of counting starts at, and that way. Empty: nothing said.
pub fn read(file: &File<'_>) -> BTreeMap<usize, Label> {
    let mut labels = BTreeMap::new();
    let mut nodes: Vec<Object> =
        as_dict(file, file.trailer().get(b"Root")).and_then(|r| r.get(b"PageLabels").cloned()).into_iter().collect();
    let mut seen = BTreeSet::new();
    while let Some(node) = nodes.pop() {
        if node.as_reference().is_some_and(|(n, _)| !seen.insert(n)) {
            continue;
        }
        let Some(node) = as_dict(file, Some(&node)) else { continue };
        nodes.extend(as_array(file, node.get(b"Kids")).unwrap_or_default());
        for pair in as_array(file, node.get(b"Nums")).unwrap_or_default().chunks_exact(2) {
            let at = file.resolve(&pair[0]).ok().and_then(|n| usize::try_from(n.as_i64()?).ok());
            let (Some(at), Some(d)) = (at, as_dict(file, Some(&pair[1]))) else { continue };
            let held = |key: &[u8]| file.resolve(d.get(key)?).ok();
            let style = match held(b"S").as_ref().and_then(Object::as_name) {
                Some(b"D") => LabelStyle::Digits,
                Some(b"r") => LabelStyle::SmallRoman,
                Some(b"R") => LabelStyle::Roman,
                Some(b"a") => LabelStyle::SmallLetters,
                Some(b"A") => LabelStyle::Letters,
                _ => LabelStyle::None,
            };
            let prefix = held(b"P").and_then(|p| read_text(&p)).unwrap_or_default();
            let first = held(b"St").and_then(|n| n.as_i64()).unwrap_or(1);
            labels.insert(at, Label { style, prefix, first });
        }
    }
    labels
}

/// What each of `count` pages is called, or `None` where the file says nothing.
pub fn names(labels: &BTreeMap<usize, Label>, count: usize) -> Option<Vec<String>> {
    if labels.is_empty() {
        return None;
    }
    Some((0..count).map(|page| labels.range(..=page).next_back().map_or((page + 1).to_string(), |(at, l)| l.at(page - at))).collect())
}

/// `labels` with the pages from `from` to `to` called `label`, and those after
/// them what they were called before. `None` for `label` goes on from the page
/// before.
pub fn with(labels: &BTreeMap<usize, Label>, count: usize, from: usize, to: usize, label: Option<Label>) -> BTreeMap<usize, Label> {
    let was = |page: usize| {
        let (at, l) = labels.range(..=page).next_back().map_or((0, Label::default()), |(at, l)| (*at, l.clone()));
        Label { first: l.first + (page - at) as i64, ..l }
    };
    let mut out = labels.clone();
    out.entry(0).or_default();
    let after = (to + 1 < count).then(|| (to + 1, was(to + 1)));
    out.retain(|page, _| !(from..=to).contains(page));
    match label {
        Some(label) => {
            out.insert(from, label);
        }
        None if from == 0 => {
            out.insert(0, Label::default());
        }
        None => {}
    }
    out.extend(after);
    out
}

/// Say what the pages are called; no labels, and the file says nothing again.
pub fn write(file: &File<'_>, labels: &BTreeMap<usize, Label>) -> Result<Edited> {
    let lost = || PdfError::InvalidArgument("the file has no catalogue".into());
    let (root_number, _) = file.trailer().get(b"Root").and_then(Object::as_reference).ok_or_else(lost)?;
    let mut root = file.object(root_number)?.as_dict().cloned().ok_or_else(lost)?;
    if labels.is_empty() {
        root.remove(b"PageLabels");
    } else {
        let mut nums = Vec::new();
        for (at, label) in labels {
            let mut d = Vec::new();
            let style = match label.style {
                LabelStyle::Digits => "D",
                LabelStyle::SmallRoman => "r",
                LabelStyle::Roman => "R",
                LabelStyle::SmallLetters => "a",
                LabelStyle::Letters => "A",
                LabelStyle::None => "",
            };
            if !style.is_empty() {
                d.push((&b"S"[..], name(style)));
            }
            if !label.prefix.is_empty() {
                d.push((b"P", text(&label.prefix)));
            }
            if label.first != 1 {
                d.push((b"St", number(label.first.max(1) as f64)));
            }
            nums.extend([number(*at as f64), dict(d)]);
        }
        root.set(b"PageLabels", dict(vec![(b"Nums", Object::Array(nums))]));
    }
    let mut body = Vec::new();
    write_object(&mut body, &Object::Dict(root));
    Ok(Edited { replaced: vec![(root_number, body)], ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_named_and_the_rest_keep_their_names() {
        let roman = Label { style: LabelStyle::SmallRoman, ..Default::default() };
        let labels = with(&BTreeMap::new(), 6, 0, 1, Some(roman));
        assert_eq!(names(&labels, 6).unwrap(), ["i", "ii", "3", "4", "5", "6"]);
        let labels = with(&labels, 6, 2, 5, Some(Label::default()));
        assert_eq!(names(&labels, 6).unwrap(), ["i", "ii", "1", "2", "3", "4"]);
        let labels = with(&labels, 6, 3, 3, Some(Label { style: LabelStyle::Letters, prefix: "Plan ".into(), first: 27 }));
        assert_eq!(names(&labels, 6).unwrap(), ["i", "ii", "1", "Plan AA", "3", "4"]);
        // On from the page before.
        assert_eq!(names(&with(&labels, 6, 2, 3, None), 6).unwrap(), ["i", "ii", "iii", "iv", "3", "4"]);

        let bytes = super::super::lift::whole_file(&[b"<< /Type /Catalog >>".to_vec()]);
        let file = File::parse(&bytes).unwrap();
        let edited = write(&file, &labels).unwrap();
        let bytes = file.rewrite(&edited.replaced).unwrap();
        assert_eq!(read(&File::parse(&bytes).unwrap()), labels);
    }
}
