//! What is done with all the fields of a form at once: finding the blanks of a printed
//! form and making fields of them, and the order its totals are worked out in.

use std::sync::mpsc;

use pagify_shell::form_find::{blanks, Blank};
use pdf_core::pdf::form::{self, FieldKind, FormEdit, Setup};
use pdf_core::pdf::form_script::{Format, Total};
use pdf_core::pdf::File;

use crate::field_settings::sum_called;
use crate::PagifyApp;

/// The blanks of every page, or `None` where there are no words to go by at all.
type Search = Result<Option<Vec<(usize, Blank)>>, String>;

/// A search of the pages under way, and the document it is of.
pub(crate) struct Finding {
    of: u64,
    found: mpsc::Receiver<Search>,
}

/// The window with the order the totals are worked out in.
#[derive(Clone)]
pub(crate) struct Order {
    pub(crate) totals: Vec<(String, Total)>,
    was: Vec<String>,
    pub(crate) picked: usize,
}

fn search(session: &pagify_shell::Session) -> Search {
    let said = |e: pdf_core::PdfError| e.to_string();
    let mut fields = Vec::new();
    if session.has_form() {
        let bytes = session.plain_bytes().map_err(said)?;
        fields = form::read(&File::parse(&bytes).map_err(said)?).map_err(said)?;
        session.place_fields(&mut fields);
    }
    let mut all = Vec::new();
    let mut words = false;
    for page in 0..session.page_count().map_err(said)? {
        let taken = fields.iter().flat_map(|f| &f.widgets).filter(|w| w.page == page).map(|w| w.rect).collect();
        all.extend(blanks(session, page, taken).map_err(said)?.into_iter().map(|b| (page, b)));
        words = words || !all.is_empty() || session.raw_characters(page).is_ok_and(|c| !c.text.trim().is_empty());
    }
    Ok(words.then_some(all))
}

/// The name of a field from the words beside it, which nothing has yet.
fn named(b: &Blank, taken: &dyn Fn(&str) -> bool) -> String {
    let words: Vec<&str> = b.label.split(|c: char| c == '.' || c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect();
    // Of a sentence, what is just before the line; of a box to tick, what it starts with.
    let ends = b.kind != FieldKind::Check;
    let mut from = 0..words.len();
    while from.len() > 1 && words[from.clone()].join(" ").chars().count() > 50 {
        if ends { from.start += 1 } else { from.end -= 1 }
    }
    let name: String = words[from].join(" ").chars().take(50).collect();
    if !taken(&name) {
        return name;
    }
    (2..).map(|n| format!("{name} {n}")).find(|n| !taken(n)).unwrap_or_default()
}

/// The field for a blank. The page has its own lines and boxes, so it draws none.
fn field_for(b: &Blank, name: String) -> Setup {
    let r = b.rects[0];
    let base = Setup::new(b.kind, &name);
    Setup {
        hint: b.label.clone(),
        edge: None,
        paper: None,
        size: if b.kind == FieldKind::Text { ((r[3] - r[1]) * 0.7).round().clamp(5.0, 10.0) } else { base.size },
        lines: b.lines,
        comb: b.comb.is_some(),
        longest: b.comb,
        format: if b.date { Format::Date("dd/mm/yyyy".into()) } else { Format::Plain },
        on: if b.kind == FieldKind::Radio { "Choice1".into() } else { base.on.clone() },
        ..base
    }
}

/// Whether a total is worked out from this field.
fn uses(total: &Total, field: &str) -> bool {
    let Total::Of(_, names) = total else { return false };
    names.iter().any(|n| n == field || field.strip_prefix(n.as_str()).is_some_and(|rest| rest.starts_with('.')))
}

/// A total further down that this one is worked out from, and so comes too late for it.
pub(crate) fn too_late<'a>(totals: &'a [(String, Total)], n: usize) -> Option<&'a str> {
    totals[n + 1..].iter().map(|(name, _)| name.as_str()).find(|name| uses(&totals[n].1, name))
}

/// Each total after those it is worked out from, and otherwise as they were.
pub(crate) fn sorted(mut left: Vec<(String, Total)>) -> Vec<(String, Total)> {
    let mut out = Vec::new();
    while !left.is_empty() {
        let free = |n: &usize| !left.iter().enumerate().any(|(m, (name, _))| m != *n && uses(&left[*n].1, name));
        // Of those that go round in a circle, whichever comes first.
        let next = (0..left.len()).find(free).unwrap_or(0);
        out.push(left.remove(next));
    }
    out
}

impl PagifyApp {
    fn fields_may_change(&mut self) -> bool {
        let refusal = match &self.tab().doc {
            None => "nothing open.",
            Some(d) if d.session.signature_count() > 0 => "this document is signed, and changing its fields would break the signature.",
            Some(_) => return true,
        };
        self.say_error(refusal);
        false
    }

    /// Look through every page for blanks, away from the window.
    pub(crate) fn find_fields(&mut self) {
        if !self.fields_may_change() {
            return;
        }
        if self.tab().panels.form.finding.is_some() {
            return self.say_info("still looking for places to fill in.");
        }
        if !self.leave_settings() || !self.leave_field() {
            return;
        }
        let of = self.undo_generation();
        let Some(session) = self.tab().doc.as_ref().map(|d| d.session.clone()) else { return };
        let (tx, found) = mpsc::channel();
        let look = move || drop(tx.send(search(&session)));
        if cfg!(test) {
            look();
        } else {
            std::thread::spawn(look);
        }
        self.say_info("looking for places to fill in\u{2026}");
        self.tab_mut().panels.form.finding = Some(Finding { of, found });
    }

    /// Make fields of what was found, once it is.
    pub(crate) fn take_found_fields(&mut self, ctx: &egui::Context) {
        let Some(finding) = &self.tab().panels.form.finding else { return };
        let found = match finding.found.try_recv() {
            Ok(found) => found,
            Err(mpsc::TryRecvError::Empty) => return ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            Err(mpsc::TryRecvError::Disconnected) => Err("the pages could not be read.".into()),
        };
        let same = finding.of == self.undo_generation();
        self.tab_mut().panels.form.finding = None;
        if !same {
            return self.say_error("the document was changed while its pages were being read. Run it again.");
        }
        let found = match found {
            Ok(Some(found)) if !found.is_empty() => found,
            Ok(Some(_)) if !self.tab().panels.form.fields.is_empty() => return self.say_info("no more places to fill in were found."),
            Ok(Some(_)) => return self.say_info("no places to fill in were found: no empty boxes, lines to write on or boxes to tick with words beside them."),
            Ok(None) => return self.say_error("there are no words on these pages to go by. A scanned page is a picture: put its fields on by hand."),
            Err(e) => return self.say_error(e),
        };
        let mut fields: Vec<(Setup, Vec<(usize, [f32; 4])>)> = Vec::new();
        for (page, blank) in &found {
            let taken = self.name_taken();
            let name = named(blank, &|n| taken(n) || fields.iter().any(|(s, _)| s.name == n));
            fields.push((field_for(blank, name), blank.rects.iter().map(|r| (*page, *r)).collect()));
        }
        let many = fields.len();
        let mut pages: Vec<usize> = found.iter().map(|(p, _)| *p).collect();
        pages.dedup();
        if self.building().is_none() {
            self.build_fields(None);
        }
        if self.rebuild(vec![FormEdit::AddAll { fields }]) {
            if !pages.contains(&self.tab().view_state.page) {
                self.go_to(pagify_shell::verbs::PageTarget::Number(pages[0] + 1));
            }
            let s = |n: usize| if n == 1 { "" } else { "s" };
            let on = pages.len();
            self.say_info(format!("{many} field{} made on {on} page{}, named after the words beside them. Drag, double-click or delete any of them. Undo takes them all off.", s(many), s(on)));
        }
    }

    pub(crate) fn open_order(&mut self) {
        if !self.fields_may_change() || !self.leave_settings() || !self.leave_field() {
            return;
        }
        let Some(session) = self.tab().doc.as_ref().map(|d| d.session.clone()) else { return };
        let read = || form::totals(&File::parse(&session.plain_bytes()?)?);
        match read() {
            Ok(totals) if totals.is_empty() => {
                self.say_info("no field of this document is worked out from others. A text field is set to in its settings: choose Edit Fields and double-click it.");
            }
            Ok(totals) => {
                let was = totals.iter().map(|(n, _)| n.clone()).collect();
                self.tab_mut().panels.form.order = Some(Order { totals, was, picked: 0 });
            }
            Err(e) => self.say_error(e.to_string()),
        }
    }

    pub(crate) fn draw_order_window(&mut self, ctx: &egui::Context) {
        self.take_found_fields(ctx);
        let Some(mut order) = self.tab_mut().panels.form.order.take() else { return };
        let (mut done, mut cancel) = (false, false);
        egui::Modal::new(self.panel_id("calculation-order")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Calculation Order");
            ui.add_space(4.0);
            ui.label("These fields are worked out from others, from the top down. One that needs another has to come after it.");
            ui.add_space(8.0);
            let mut wrong = false;
            egui::Frame::group(ui.style()).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(280.0).auto_shrink([false, true]).show(ui, |ui| {
                    for n in 0..order.totals.len() {
                        let (name, total) = &order.totals[n];
                        let row = ui.selectable_label(order.picked == n, format!("{}. {name}", n + 1));
                        if row.clicked() {
                            order.picked = n;
                        }
                        ui.indent(("order", n), |ui| {
                            ui.weak(match total {
                                Total::Of(sum, names) => format!("{} {}", sum_called(*sum), names.join(", ")),
                                Total::Program => "By a program of the form's own".into(),
                            });
                            if let Some(late) = too_late(&order.totals, n) {
                                wrong = true;
                                ui.colored_label(ui.visuals().warn_fg_color, format!("Needs {late}, which is worked out after it."));
                            }
                        });
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let at = order.picked;
                if ui.add_enabled(at > 0, egui::Button::new("Up")).clicked() {
                    order.totals.swap(at, at - 1);
                    order.picked -= 1;
                }
                if ui.add_enabled(at + 1 < order.totals.len(), egui::Button::new("Down")).clicked() {
                    order.totals.swap(at, at + 1);
                    order.picked += 1;
                }
                if ui.add_enabled(wrong, egui::Button::new("Sort for me")).on_hover_text("Put each one after those it is worked out from").clicked() {
                    order.totals = sorted(std::mem::take(&mut order.totals));
                    order.picked = 0;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    cancel = ui.button("Cancel").clicked();
                    done = ui.button("OK").clicked();
                });
            });
        });
        // Not when Enter presses the button that Tab has gone to.
        done |= ctx.memory(|m| m.focused().is_none()) && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        if !done {
            self.tab_mut().panels.form.order = Some(order);
            return;
        }
        let names: Vec<String> = order.totals.iter().map(|(n, _)| n.clone()).collect();
        if names != order.was && self.rebuild(vec![FormEdit::Totals { names }]) {
            self.say_info("the fields are worked out in the new order, and have been again now.");
        }
    }
}
