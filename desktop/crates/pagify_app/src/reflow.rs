//! The reading view Reflow opens: the page's words as plain paragraphs that wrap
//! to the window, one page at a time. The document is not changed.

use pdf_core::document::layout::{self, PageText, TextBlock};

use crate::{theme, PagifyApp};

/// The view, and the page it was last worked out for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reflow {
    pub size: f32,
    /// Its page, and how often the document had been changed by then.
    of: Option<(usize, u64)>,
    /// Each paragraph and how much bigger than the page's ordinary words it is.
    pub parts: Result<Vec<(f32, String)>, String>,
}

impl Default for Reflow {
    fn default() -> Self {
        Reflow { size: 18.0, of: None, parts: Ok(Vec::new()) }
    }
}

/// A block's lines run together, except after one that stops well short of the
/// block's edge: the end of a paragraph, or a line of a list.
fn flowed(block: &TextBlock) -> String {
    let mut out = String::new();
    let width = block.rect.width().max(1.0);
    for (i, line) in block.lines.iter().enumerate() {
        let words = line.text.trim();
        if i > 0 {
            if block.lines[i - 1].rect.width() < width * 0.8 {
                out.push('\n');
            } else if out.ends_with('-') && words.starts_with(char::is_lowercase) {
                out.pop();
            } else {
                out.push(' ');
            }
        }
        out.push_str(words);
    }
    out
}

fn paragraphs(page: &PageText) -> Vec<(f32, String)> {
    // The size most of the page's letters are set at.
    let mut heights: Vec<(f32, usize)> =
        page.blocks.iter().flat_map(|b| &b.lines).map(|l| (l.rect.height(), l.text.chars().count())).collect();
    heights.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = heights.iter().map(|(_, n)| n).sum::<usize>() / 2;
    let mut seen = 0;
    let usual = heights.iter().find(|(_, n)| { seen += n; seen > half }).map_or(1.0, |(h, _)| h.max(0.1));
    page.blocks
        .iter()
        .map(|b| {
            let tallest = b.lines.iter().map(|l| l.rect.height()).fold(0.0, f32::max) / usual;
            (if tallest < 1.15 { 1.0 } else { tallest.min(2.0) }, flowed(b))
        })
        .filter(|(_, words)| !words.trim().is_empty())
        .collect()
}

impl PagifyApp {
    /// Into the reading view, or back out of it.
    pub(crate) fn reflow(&mut self) {
        if self.tab().doc.is_none() {
            return self.say_error("nothing open.");
        }
        let panels = &mut self.tab_mut().panels;
        panels.reflow = if panels.reflow.is_some() { None } else { Some(Reflow::default()) };
        if self.tab().panels.reflow.is_some() {
            self.ui_state.organize_open = false;
            self.say_info("reading view — Escape or Reflow goes back to the page.");
        }
    }

    /// The paragraphs of the page being read, worked out again only when it or the
    /// document has changed.
    pub(crate) fn refresh_reflow(&mut self) {
        let page = self.tab().view_state.page;
        let Some(doc) = &self.tab().doc else { return };
        let now = Some((page, doc.session.undo_generation()));
        if self.tab().panels.reflow.as_ref().is_none_or(|r| r.of == now) {
            return;
        }
        let parts = doc
            .session
            .with_engine(|s| s.document.page(page)?.glyphs())
            .map(|glyphs| paragraphs(&layout::reconstruct(&glyphs)))
            .map_err(|e| e.to_string());
        if let Some(reflow) = &mut self.tab_mut().panels.reflow {
            (reflow.of, reflow.parts) = (now, parts);
        }
    }

    /// The view, where the pages would be.
    pub(crate) fn draw_reflow(&mut self, ui: &mut egui::Ui) {
        self.refresh_reflow();
        let page = self.tab().view_state.page;
        let count = self.tab().doc.as_ref().map_or(0, |d| d.page_count);
        let panel = self.panel_id("reflow");
        let Some(reflow) = &mut self.tab_mut().panels.reflow else { return };
        let (mut go, mut leave) = (None, false);
        ui.horizontal(|ui| {
            if ui.add_enabled(page > 0, egui::Button::new("Previous page")).clicked() {
                go = Some(page);
            }
            ui.label(format!("Page {} of {count}", page + 1));
            if ui.add_enabled(page + 1 < count, egui::Button::new("Next page")).clicked() {
                go = Some(page + 2);
            }
            ui.separator();
            ui.add(egui::Slider::new(&mut reflow.size, 10.0..=48.0).step_by(1.0).text("Text size"));
            ui.separator();
            leave = ui.button("Back to the page").clicked();
        });
        ui.separator();
        // A page of its own, so each one opens at its top.
        egui::ScrollArea::vertical().id_salt((panel, page)).auto_shrink([false, false]).show(ui, |ui| {
            // A column no wider than is comfortable to read, in the middle.
            let wide = ui.available_width();
            let column = (wide - 32.0).min(900.0);
            ui.horizontal_top(|ui| {
                ui.add_space((wide - column) / 2.0);
                ui.vertical(|ui| {
                    ui.set_max_width(column);
                    ui.add_space(12.0);
                    match &reflow.parts {
                        Err(why) => {
                            ui.colored_label(theme::danger(), format!("This page could not be read: {why}"));
                        }
                        Ok(parts) if parts.is_empty() => {
                            ui.colored_label(theme::ink_faint(), "This page has no text to read. It may be a picture or a drawing.");
                        }
                        Ok(parts) => {
                            for (scale, words) in parts {
                                let mut words = egui::RichText::new(words).size(reflow.size * scale).color(theme::ink());
                                if *scale > 1.0 {
                                    words = words.strong();
                                }
                                ui.add(egui::Label::new(words).wrap());
                                ui.add_space(reflow.size * 0.7);
                            }
                        }
                    }
                });
            });
        });
        if leave {
            self.tab_mut().panels.reflow = None;
        }
        if let Some(number) = go {
            self.act(pagify_shell::verbs::Verb::Page(pagify_shell::verbs::PageTarget::Number(number)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use layout::{Direction, Rect, Source, TextLine};

    fn block(lines: &[(&str, f32, f32)]) -> TextBlock {
        let lines: Vec<TextLine> = lines
            .iter()
            .map(|&(text, width, height)| TextLine {
                rect: Rect { left: 0.0, top: 0.0, right: width, bottom: height },
                text: text.into(),
                direction: Direction::Ltr,
            })
            .collect();
        let rect = lines.iter().map(|l| l.rect).reduce(Rect::union).unwrap();
        TextBlock { rect, lines }
    }

    #[test]
    fn lines_run_together_until_one_stops_short() {
        let text = block(&[("A long line that is bro-", 100.0, 10.0), ("ken here and", 98.0, 10.0), ("ends.", 20.0, 10.0), ("Next.", 25.0, 10.0)]);
        assert_eq!(flowed(&text), "A long line that is broken here and ends.\nNext.");
    }

    #[test]
    fn a_heading_stays_bigger_than_the_words_under_it() {
        let page = PageText {
            blocks: vec![block(&[("Title", 40.0, 20.0)]), block(&[("Many ordinary words follow it here", 100.0, 10.0)])],
            source: Source::Reconstructed,
            confidence: 1.0,
        };
        let scales: Vec<f32> = paragraphs(&page).iter().map(|(s, _)| *s).collect();
        assert_eq!(scales, [2.0, 1.0]);
    }
}
