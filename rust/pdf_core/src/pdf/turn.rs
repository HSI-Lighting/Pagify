//! How a page is turned, read and written in the file itself. PDFium answers only
//! for a page it has loaded, and it reads the whole of a page to load it: seconds
//! on a drawing of a million lines, to learn or change one number.

use super::measure::{inherited, pages_of};
use super::{write_object, Dict, File, Object};
use crate::error::{PdfError, Result};

fn turn_of(file: &File<'_>, page: &Dict) -> u8 {
    let degrees = inherited(file, page, b"Rotate").and_then(|r| r.as_f64()).unwrap_or(0.0);
    (degrees as i64 / 90).rem_euclid(4) as u8
}

/// Every page's turn, in quarters clockwise.
pub(crate) fn turns(file: &File<'_>) -> Result<Vec<u8>> {
    Ok(pages_of(file)?.iter().map(|page| turn_of(file, &page.dict)).collect())
}

/// The page objects to replace so that each page in `wanted` is turned by
/// `quarters` more than it was.
pub(crate) fn turn(file: &File<'_>, count: usize, wanted: &[usize], quarters: i32) -> Result<Vec<(u32, Vec<u8>)>> {
    let pages = pages_of(file)?;
    if pages.len() != count {
        return Err(PdfError::InvalidArgument("the file's own list of pages is not the one being shown".into()));
    }
    wanted
        .iter()
        .map(|&index| {
            let page = pages.get(index).ok_or(PdfError::PageOutOfRange { index, count })?;
            let to = (i32::from(turn_of(file, &page.dict)) + quarters).rem_euclid(4);
            let mut dict = page.dict.clone();
            dict.set(b"Rotate", Object::Number((to * 90).to_string().into_bytes()));
            let mut body = Vec::new();
            write_object(&mut body, &Object::Dict(dict));
            Ok((page.number, body))
        })
        .collect()
}

/// How many bytes of drawing `wanted` pages hold, as they are stored.
pub(crate) fn drawing_bytes(file: &File<'_>, wanted: &[usize]) -> Result<usize> {
    let pages = pages_of(file)?;
    let size = |part: &Object| match file.resolve(part) {
        Ok(Object::Stream(_, range)) => range.len(),
        _ => 0,
    };
    Ok(wanted
        .iter()
        .filter_map(|&index| pages.get(index)?.dict.get(b"Contents"))
        .map(|contents| match file.resolve(contents) {
            Ok(Object::Array(parts)) => parts.iter().map(size).sum(),
            _ => size(contents),
        })
        .sum())
}
