//! Filling in a form on the page, and its answers as a whole: cleared, brought in,
//! written out, and several forms gathered in one sheet.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use pagify_shell::verbs::FormTool;
use pdf_core::command::Command;
use pdf_core::pdf::form::{self, Field, FieldKind, FormEdit, Press, Setup, Spot, Widget};
use pdf_core::pdf::form_script::Format;
use pdf_core::pdf::form_data::{self, Answers, DataKind};
use pdf_core::pdf::File;

use crate::combine::{file_buttons, name_of, Outcome, Source};
use crate::overlay::PageView;
use crate::{enter_applies, theme, AppPoint, PagifyApp, NEW_LINE};

/// A document's form, as it was last read.
#[derive(Default)]
pub(crate) struct FormState {
    pub(crate) fields: Vec<Field>,
    /// How each place of them is set up.
    pub(crate) setups: Vec<(Spot, Setup)>,
    /// While the fields themselves are worked on, and not filled in.
    pub(crate) building: Option<Box<crate::form_build::Building>>,
    /// The document it was read from, or changed to since by filling in a field here:
    /// the places are the same.
    at: Option<u64>,
    /// The document it was read from.
    read_at: Option<u64>,
    reading: Option<(u64, mpsc::Receiver<Result<Read, String>>)>,
    pub(crate) entry: Option<Entry>,
    pub(crate) finding: Option<crate::form_whole::Finding>,
    pub(crate) order: Option<crate::form_whole::Order>,
    /// Said once that the form has a program of its own.
    said_programmed: bool,
    said_adobe_only: bool,
}

type Read = (Vec<Field>, Vec<(Spot, Setup)>, bool);

/// The field being filled in.
pub(crate) struct Entry {
    pub(crate) name: String,
    /// Which of its places on the pages.
    place: usize,
    pub(crate) text: String,
    /// The choices taken, of a list.
    picked: Vec<String>,
    /// The choice the arrows are on.
    row: Option<usize>,
    was: Vec<String>,
    focused: bool,
    /// Refused as it stands: leaving it again lets it go.
    refused: Option<String>,
}

/// Where to go once a field is done with.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Stay,
    Next,
    Before,
}

/// Several forms to one sheet: the window.
#[derive(Default)]
pub(crate) struct SheetAsk {
    pub(crate) files: Vec<PathBuf>,
}

impl FormState {
    /// The field under a point, and which of its places.
    fn under(&self, page: usize, at: AppPoint) -> Option<(usize, usize)> {
        let (x, y) = (at.x as f32, at.y as f32);
        let inside = |w: &Widget| w.page == page && x >= w.rect[0] && x <= w.rect[2] && y >= w.rect[1] && y <= w.rect[3];
        self.fields
            .iter()
            .enumerate()
            .filter(|(_, f)| answers_a_click(f))
            .find_map(|(n, f)| f.widgets.iter().position(inside).map(|place| (n, place)))
    }

    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub(crate) fn is_now(&self, now: u64) -> bool {
        self.at == Some(now)
    }

    /// Fields moved here, in the document as it is `now`.
    pub(crate) fn moved(&mut self, places: &[(Spot, [f32; 4])], now: u64) {
        for w in self.fields.iter_mut().flat_map(|f| &mut f.widgets) {
            if let Some((_, r)) = places.iter().find(|(at, _)| *at == (w.page, w.order)) {
                w.rect = *r;
            }
        }
        self.at = Some(now);
    }

    /// The place to fill in after this one, or before it, as Tab goes.
    fn step(&self, name: &str, place: usize, on: bool) -> Option<(usize, usize)> {
        let mut all: Vec<((usize, usize), (usize, usize))> = Vec::new();
        for (n, f) in self.fields.iter().enumerate().filter(|(_, f)| f.can_fill()) {
            all.extend(f.widgets.iter().enumerate().map(|(p, w)| ((w.page, w.order), (n, p))));
        }
        all.sort_unstable();
        let at = all.iter().position(|(_, (n, p))| self.fields[*n].name == name && *p == place)?;
        let to = if on { (at + 1) % all.len() } else { (at + all.len() - 1) % all.len() };
        Some(all[to].1)
    }
}

fn answers_a_click(f: &Field) -> bool {
    let pressed = (f.kind == FieldKind::Button && f.press.is_some()) || f.kind == FieldKind::Signature;
    f.can_fill() || (pressed && !f.read_only)
}

/// `1 answer`, `2 answers`.
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The first few names, and how many more.
fn some_of(names: &[String]) -> String {
    let shown = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 4 { format!("{shown} and {} more", names.len() - 4) } else { shown }
}

fn read_form(session: &pagify_shell::Session) -> Result<Read, String> {
    if !session.has_form() {
        return Ok((Vec::new(), Vec::new(), false));
    }
    let bytes = session.plain_bytes().map_err(|e| e.to_string())?;
    let file = File::parse(&bytes).map_err(|e| e.to_string())?;
    let mut fields = form::read(&file).map_err(|e| e.to_string())?;
    let setups = form::setups(&file).map_err(|e| e.to_string())?;
    session.place_fields(&mut fields);
    let adobe_only = fields.is_empty() && form::is_adobe_only(&file);
    Ok((fields, setups, adobe_only))
}

impl PagifyApp {
    /// Read the form again if the document has changed, away from the window.
    pub(crate) fn refresh_form(&mut self, ctx: &egui::Context) {
        self.settle_building();
        let now = self.undo_generation();
        let Some(session) = self.tab().doc.as_ref().map(|d| d.session.clone()) else { return };
        let away = self.waiting.on;
        let state = &mut self.tab_mut().panels.form;
        let mut adobe_only = false;
        if let Some((of, reading)) = &state.reading {
            let read = match reading.try_recv() {
                Ok(read) => read,
                Err(mpsc::TryRecvError::Empty) => return ctx.request_repaint_after(std::time::Duration::from_millis(50)),
                Err(mpsc::TryRecvError::Disconnected) => Err("the form could not be read.".into()),
            };
            let of = *of;
            state.reading = None;
            if of == now {
                (state.read_at, state.at) = (Some(now), Some(now));
                match read {
                    Ok(read) => (state.fields, state.setups, adobe_only) = read,
                    // Nothing to fill in then; everything else about the document works.
                    Err(_) => (state.fields, state.setups) = Default::default(),
                }
                state.repick();
                if state.entry.as_ref().is_some_and(|e| state.field(&e.name).is_none()) {
                    state.entry = None;
                }
            }
        }
        if adobe_only && !std::mem::replace(&mut state.said_adobe_only, true) {
            return self.say_info("this form is of a kind that only Adobe's own programs can show and fill in.");
        }
        if state.read_at == Some(now) || state.reading.is_some() {
            return;
        }
        let (tx, reading) = mpsc::channel();
        let ctx = ctx.clone();
        let read = move || {
            let _ = tx.send(read_form(&session));
            ctx.request_repaint();
        };
        // Here, in the tests that look at it straight after.
        let here = cfg!(test) && !away;
        if here {
            read();
        } else {
            std::thread::spawn(read);
        }
        state.reading = Some((now, reading));
        if here {
            self.refresh_form(&egui::Context::default());
        }
    }

    /// The form as it is now, for a command that needs all of it.
    fn form_now(&mut self) -> Result<Vec<Field>, String> {
        let doc = self.tab().doc.as_ref().ok_or("nothing open.")?;
        let (fields, _, adobe_only) = read_form(&doc.session)?;
        match (fields.iter().any(|f| !matches!(f.kind, FieldKind::Button | FieldKind::Signature)), adobe_only) {
            (true, _) => Ok(fields),
            (_, true) => Err("this form is of a kind that only Adobe's own programs can show and fill in.".into()),
            _ => Err("this document has no form fields to fill in.".into()),
        }
    }

    /// Whether the pointer fills in fields: nothing else is in hand.
    fn fills_in(&self) -> bool {
        let tab = self.tab();
        let state = &tab.panels.form;
        !state.fields.is_empty()
            && state.at == Some(self.undo_generation())
            && state.building.is_none()
            && tab.tool.is_none()
            && tab.tool_state.object_tool.is_none()
            && self.clipboard_state.paste_ghost.is_none()
    }

    /// The fields lit up over the page, those that must be filled in stronger.
    pub(crate) fn draw_form_fields(&self, painter: &egui::Painter, page: usize, view: PageView) {
        if !self.fills_in() || !self.prefs_state.view.fields_lit {
            return;
        }
        let to_sign = |f: &Field| f.kind == FieldKind::Signature && !f.read_only && f.value.is_empty();
        for f in self.tab().panels.form.fields.iter().filter(|f| f.can_fill() || to_sign(f)) {
            for w in f.widgets.iter().filter(|w| w.page == page) {
                let strong = f.required && f.value.is_empty();
                painter.rect_filled(on_screen(w, view), 0.0, egui::Color32::from_rgba_unmultiplied(40, 110, 255, if strong { 70 } else { 32 }));
            }
        }
    }

    /// The pointer over a field. `true` when the gesture is the field's.
    pub(crate) fn interact_form(&mut self, ui: &mut egui::Ui, response: &egui::Response, page: usize, at: AppPoint, pressed: AppPoint) -> bool {
        // Applied by clicking anywhere else on the page.
        if (response.clicked() || response.drag_started()) && self.tab().panels.form.entry.is_some() && !self.leave_field() {
            return true;
        }
        if !self.fills_in() {
            return false;
        }
        let spot = if ui.input(|i| i.pointer.primary_down()) || response.drag_stopped() { pressed } else { at };
        let Some((n, place)) = self.tab().panels.form.under(page, spot) else { return false };
        let f = &self.tab().panels.form.fields[n];
        let types = f.kind == FieldKind::Text || f.editable;
        ui.output_mut(|o| o.cursor_icon = if types { egui::CursorIcon::Text } else { egui::CursorIcon::PointingHand });
        if !f.hint.is_empty() && !ui.input(|i| i.pointer.any_down()) {
            let hint = f.hint.clone();
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), ui.id().with("field-says"), egui::PopupAnchor::Pointer).show(|ui| {
                ui.set_max_width(320.0);
                ui.label(hint);
            });
        }
        if response.clicked() {
            self.press_field(n, place);
        }
        true
    }

    /// A click on a field, or on a button of the form.
    fn press_field(&mut self, n: usize, place: usize) {
        let f = self.tab().panels.form.fields[n].clone();
        match (f.kind, f.press) {
            (FieldKind::Button, Some(Press::Reset { names, all_but })) => self.clear_form(Some((&names, all_but))),
            (FieldKind::Button, Some(Press::Link(to))) if to.starts_with("https://") || to.starts_with("http://") => match crate::open_in_browser(&to) {
                Ok(()) => self.say_info(format!("opening {to}")),
                Err(e) => self.say_error(format!("could not open {to}: {e}")),
            },
            (FieldKind::Button, Some(Press::Page(to))) => self.go_to(pagify_shell::verbs::PageTarget::Number(to + 1)),
            (FieldKind::Button, Some(Press::Picture)) => {
                let kinds = &["png", "jpg", "jpeg"];
                let picked = rfd::FileDialog::new().set_title("Picture for this field").add_filter("Pictures", kinds).pick_file();
                if let Some(Err(e)) = picked.map(|path| self.put_picture(n, place, &path)) {
                    self.say_error(e);
                }
            }
            (FieldKind::Signature, _) => match f.value.first() {
                Some(who) => self.say_info(format!("signed by {who}. Validate, on the Protect tab, checks the signature.")),
                None => {
                    self.open_sign_window();
                    if let Some(ask) = &mut self.tab_mut().panels.sign_ask {
                        ask.field = f.name;
                    }
                }
            },
            (FieldKind::Button, _) => self.say_info("this button runs something of the form's own, which Pagify does not do."),
            (FieldKind::Check | FieldKind::Radio, _) => {
                self.open_field(n, place);
                self.tick(n, place);
            }
            _ => self.open_field(n, place),
        }
    }

    /// A picture on a button that asks for one, no finer than print shows.
    pub(crate) fn put_picture(&mut self, n: usize, place: usize, path: &Path) -> Result<(), String> {
        let w = self.tab().panels.form.fields.get(n).and_then(|f| f.widgets.get(place)).ok_or("that field has changed. Click it again.")?;
        let (at, [l, t, r, b]) = ((w.page, w.order), w.rect);
        let pdf_core::pdf::page_marks::Brought::Picture { width, height, rgba } = crate::page_marks::picture(path)? else { return Ok(()) };
        let picture = image::RgbaImage::from_raw(width, height, rgba).ok_or("the picture could not be read.")?;
        let most = |points: f32| (points * 300.0 / 72.0).ceil().max(1.0) as u32;
        let picture = image::DynamicImage::from(picture);
        let (wide, high) = (most(r - l), most(b - t));
        let picture = if width > wide || height > high { picture.resize(wide, high, image::imageops::FilterType::Triangle) } else { picture };
        let picture = picture.into_rgba8();
        self.try_build(vec![FormEdit::Picture { at, picture: Some((picture.width(), picture.height(), picture.into_raw())) }])
    }

    /// Turn from filling in to working on the field under a right click.
    pub(crate) fn context_menu_field(&mut self, ui: &mut egui::Ui, page: usize) {
        let Some((_, at)) = self.tab().selection.right_clicked_at.filter(|(p, _)| *p == page) else { return };
        let state = &self.tab().panels.form;
        let (x, y) = (at.x as f32, at.y as f32);
        let under = state.fields.iter().flat_map(|f| &f.widgets).find(|w| w.page == page && x >= w.rect[0] && x <= w.rect[2] && y >= w.rect[1] && y <= w.rect[3]);
        let Some(at) = under.map(|w| (w.page, w.order)) else { return };
        if ui.button("Change this field\u{2026}").clicked() {
            self.build_fields(None);
            if let Some(b) = self.building_mut() {
                b.picked = vec![at];
                self.open_settings();
            }
            ui.close();
        }
        ui.separator();
    }

    fn tick(&mut self, n: usize, place: usize) {
        let f = &self.tab().panels.form.fields[n];
        let Some(on) = f.widgets.get(place).and_then(|w| w.on.clone()) else { return };
        let value = match f.value.first() == Some(&on) {
            true if f.kind == FieldKind::Radio && f.keeps_one => return,
            true => Vec::new(),
            false => vec![on],
        };
        let name = f.name.clone();
        self.answer(vec![(name, value)]);
    }

    fn open_field(&mut self, n: usize, place: usize) {
        let state = &mut self.tab_mut().panels.form;
        let f = &state.fields[n];
        let held = f.value.first().cloned().unwrap_or_default();
        let shown = f.choices.iter().find(|(kept, _)| *kept == held).map(|(_, shown)| shown.clone());
        state.entry = Some(Entry {
            name: f.name.clone(),
            place,
            text: shown.unwrap_or_else(|| held.clone()),
            picked: f.value.clone(),
            row: f.choices.iter().position(|(kept, _)| *kept == held),
            was: f.value.clone(),
            focused: false,
            refused: None,
        });
        let selection = &mut self.tab_mut().selection;
        selection.text_selection = None;
        selection.selected = None;
    }

    /// Put answers in the form, as one step to undo. `false` when it was refused, and said.
    fn answer(&mut self, values: Answers) -> bool {
        if values.is_empty() {
            return true;
        }
        let state = &self.tab().panels.form;
        // Of what goes in, and of what an undo puts back.
        let was = values.iter().filter_map(|(n, _)| state.field(n)).flat_map(|f| &f.value);
        let words: String = values.iter().flat_map(|(_, v)| v).chain(was).map(String::as_str).collect();
        let faces = self.faces_for(&words);
        let Some(doc) = self.tab_mut().doc.as_mut() else { return false };
        if let Err(e) = doc.session.execute(Command::FillForm { values: values.clone(), faces }) {
            self.say_error(e.to_string());
            return false;
        }
        doc.rendered_is_stale();
        let now = self.undo_generation();
        let state = &mut self.tab_mut().panels.form;
        for (name, value) in values {
            state.fields.iter_mut().filter(|f| f.name == name).for_each(|f| f.value.clone_from(&value));
        }
        state.at = Some(now);
        let programmed: Vec<String> = state.fields.iter().filter(|f| f.programmed).map(|f| f.name.clone()).collect();
        if !programmed.is_empty() && !std::mem::replace(&mut state.said_programmed, true) {
            self.say_info(format!("this form works out {} by a program of its own, which Pagify does not run. Check it before you send the form.", some_of(&programmed)));
        }
        true
    }

    /// Fonts to look in for letters that no form's own font has.
    pub(crate) fn faces_for(&mut self, words: &str) -> Vec<String> {
        if pdf_core::pdf::embed::win_ansi(words).is_some() {
            return Vec::new();
        }
        let mut faces = vec![self.default_box_face()];
        // ponytail: the fonts Windows brings for the scripts Arial has not; look through
        // all that are installed if somebody writes in one that is not here.
        for name in ["SegoeUI", "Tahoma", "NirmalaUI", "MicrosoftYaHei", "SimSun", "YuGothic-Regular", "MS-Gothic", "MalgunGothic", "LeelawadeeUI",
            // And Linux's.
            "DejaVuSans", "NotoSansArabic-Regular", "NotoSansDevanagari-Regular", "NotoSansThai-Regular", "DroidSansFallback"] {
            if pdf_core::text::is_registered(name) || self.register_system_face(name) {
                faces.push(name.into());
            }
        }
        faces.extend(self.writing_faces());
        faces.retain(|f| pdf_core::text::is_registered(f));
        faces
    }

    /// Apply the field being filled in. `false` when it cannot hold that, and stays open.
    pub(crate) fn finish_field(&mut self) -> bool {
        let state = &self.tab().panels.form;
        let Some(entry) = &state.entry else { return true };
        let Some(f) = state.field(&entry.name) else {
            self.tab_mut().panels.form.entry = None;
            return true;
        };
        let given = match f.kind {
            FieldKind::Check | FieldKind::Radio => f.value.clone(),
            FieldKind::List => entry.picked.clone(),
            FieldKind::Combo if !f.editable => entry.picked.clone(),
            _ if entry.text == *entry.was.first().unwrap_or(&String::new()) => entry.was.clone(),
            _ => vec![entry.text.clone()],
        };
        let accepted = if given == f.value { Ok(given) } else { f.accept(&given) };
        let (name, text) = (entry.name.clone(), entry.text.clone());
        let done = match accepted {
            Ok(value) if value == f.value => true,
            Ok(value) => self.answer(vec![(name, value)]),
            Err(why) => {
                self.say_error(why);
                false
            }
        };
        let state = &mut self.tab_mut().panels.form;
        if done {
            state.entry = None;
        } else if let Some(entry) = &mut state.entry {
            entry.refused = Some(text);
            entry.focused = false;
        }
        done
    }

    /// The same by going away from it: what was refused already, and not changed since, is let go.
    pub(crate) fn leave_field(&mut self) -> bool {
        let state = &mut self.tab_mut().panels.form;
        if state.entry.as_ref().is_some_and(|e| e.refused.as_ref() == Some(&e.text)) {
            state.entry = None;
            self.say_info("that field was left as it was.");
            return true;
        }
        self.finish_field()
    }

    /// The field being filled in, over its place on the page.
    pub(crate) fn draw_field_entry(&mut self, ui: &mut egui::Ui, page: usize, view: PageView) {
        let state = &self.tab().panels.form;
        let Some(entry) = &state.entry else { return };
        let Some(f) = state.field(&entry.name) else { return };
        let Some(w) = f.widgets.get(entry.place).filter(|w| w.page == page) else { return };
        let (f, place, rect) = (f.clone(), entry.place, on_screen(w, view));
        let id = egui::Id::new(("form-field", &f.name, place));
        let Some(mut entry) = self.tab_mut().panels.form.entry.take() else { return };

        // Back first: without Shift asked for, Tab matches both.
        let (back, tab) = ui.input_mut(|i| {
            (i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab), i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
        });
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let mut then = if tab { Some(Then::Next) } else if back { Some(Then::Before) } else { None };
        let ticks = matches!(f.kind, FieldKind::Check | FieldKind::Radio);
        let mut left = false;
        let mut ticked = false;

        if f.kind == FieldKind::Text || f.editable {
            let size = if f.size > 0.0 { f.size } else if f.lines { 12.0 } else { ((w_height(&f, place) - 4.0) * 0.8).clamp(4.0, 24.0) };
            let size = (size * view.scale).clamp(9.0, 200.0);
            // Turned or tiny fields are typed in level, in a box wide enough to read.
            let room = egui::Rect::from_min_size(rect.min, rect.size().max(egui::vec2(90.0, size * 1.5)));
            let field = if f.lines { egui::TextEdit::multiline(&mut entry.text).return_key(NEW_LINE) } else { egui::TextEdit::singleline(&mut entry.text) };
            let field = field
                .id(id)
                .password(f.password)
                .lock_focus(true)
                .font(egui::FontId::proportional(size))
                .text_color(egui::Color32::BLACK)
                .background_color(egui::Color32::WHITE)
                .margin(egui::Margin::symmetric(2, 0))
                .vertical_align(if f.lines { egui::Align::Min } else { egui::Align::Center })
                .char_limit(f.longest.unwrap_or(usize::MAX));
            let field = ui.put(room, field);
            if !std::mem::replace(&mut entry.focused, true) {
                field.request_focus();
                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(entry.text.chars().count()));
                let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), id);
            } else if enter_applies(ui, &field) {
                then = then.or(Some(Then::Stay));
            } else if field.lost_focus() {
                left = true;
            }
        } else {
            let field = ui.interact(rect, id, if ticks { egui::Sense::click() } else { egui::Sense::focusable_noninteractive() });
            if !std::mem::replace(&mut entry.focused, true) {
                field.request_focus();
            } else {
                // Space and Enter are clicks to a widget that has the keyboard.
                ticked = field.clicked();
                left = !field.has_focus() && !ticked;
            }
            let all = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            ui.memory_mut(|m| m.set_focus_lock_filter(id, all));
            ui.painter().rect_stroke(rect.expand(1.0), 0.0, egui::Stroke::new(1.5, theme::selected()), egui::StrokeKind::Outside);
        }
        if !f.choices.is_empty() && !ticks {
            let (chosen, inside) = choices(ui, id, rect, &f, &mut entry);
            if chosen {
                then = Some(Then::Stay);
            }
            left &= !inside;
        }
        if matches!(f.format, Format::Date(_)) {
            let held = f.format.day(&entry.text);
            let (chosen, inside) = crate::field_settings::calendar(ui, id, rect, held);
            if let Some(day) = chosen {
                // Written as the field has it.
                entry.text = f.accept(std::slice::from_ref(&day)).ok().and_then(|v| v.into_iter().next()).unwrap_or(day);
                then = Some(Then::Stay);
            } else if left && inside {
                entry.focused = false;
            }
            left &= !inside;
        }

        self.tab_mut().panels.form.entry = Some(entry);
        if escape {
            self.tab_mut().panels.form.entry = None;
            return;
        }
        if ticked {
            if let Some(n) = self.tab().panels.form.fields.iter().position(|o| o.name == f.name) {
                self.tick(n, place);
            }
        }
        match then {
            Some(then) => {
                if self.finish_field() && then != Then::Stay {
                    self.go_to_field(&f.name, place, then == Then::Next);
                }
            }
            None if left => {
                self.leave_field();
            }
            None => {}
        }
    }

    fn go_to_field(&mut self, name: &str, place: usize, on: bool) {
        let state = &self.tab().panels.form;
        let Some((n, place)) = state.step(name, place, on) else { return };
        let w = &state.fields[n].widgets[place];
        let (page, [left, top, right, bottom]) = (w.page, w.rect);
        self.open_field(n, place);
        if self.tab().view_state.page != page {
            self.go_to(pagify_shell::verbs::PageTarget::Number(page + 1));
        }
        let rect = pagify_shell::reader::Rect { left, top, right, bottom };
        self.tab_mut().view_state.reveal = Some(crate::Reveal { page, rect });
    }

    pub(crate) fn form_tool(&mut self, tool: FormTool) {
        match tool {
            FormTool::Edit => return self.build_fields(None),
            FormTool::New(kind) => return self.build_fields(Some(kind)),
            FormTool::Tooltips => return self.add_tooltips(),
            FormTool::Settings => return self.ui_state.field_tools = true,
            FormTool::Find => return self.find_fields(),
            FormTool::Order => return self.open_order(),
            _ => {}
        }
        let ready = match tool {
            // Works on files, and with nothing open.
            FormTool::ToSheet => {
                let open = self.tab().doc.as_ref().map(|d| d.session.clone());
                let mine = open.filter(|s| s.has_form()).map(|s| s.path());
                self.ui_state.form_sheet = Some(SheetAsk { files: mine.into_iter().collect() });
                return;
            }
            _ => self.form_now(),
        };
        let done = ready.and_then(|fields| match tool {
            FormTool::Reset => {
                self.ui_state.form_reset = true;
                Ok(())
            }
            FormTool::Import => {
                let dialog = rfd::FileDialog::new().set_title("Import form answers");
                let kinds: Vec<&str> = DataKind::ALL.iter().map(|k| k.extension()).collect();
                match dialog.add_filter("Form answers", &kinds).pick_file() {
                    Some(from) => self.import_answers(&from),
                    None => Ok(()),
                }
            }
            _ => {
                let of = self.tab().doc.as_ref().map(|d| d.session.path()).unwrap_or_default();
                let mut dialog = rfd::FileDialog::new().set_title("Export form answers");
                for (kind, called) in [
                    (DataKind::Fdf, "Form answers for PDF programs (FDF)"),
                    (DataKind::Xfdf, "Form answers as XML for PDF programs (XFDF)"),
                    (DataKind::Csv, "Sheet for Excel (CSV)"),
                    (DataKind::Txt, "Text with tabs (TXT)"),
                    (DataKind::Xml, "XML"),
                ] {
                    dialog = dialog.add_filter(called, &[kind.extension()]);
                }
                let stem = of.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                match dialog.set_file_name(format!("{stem}.fdf")).save_file() {
                    Some(to) => self.export_answers(&fields, &to),
                    None => Ok(()),
                }
            }
        });
        if let Err(e) = done {
            self.say_error(e);
        }
    }

    /// Set the form back to what it started as: all of it, or as a button of it says.
    fn clear_form(&mut self, which: Option<(&[String], bool)>) {
        let fields = match self.form_now() {
            Ok(fields) => fields,
            Err(e) => return self.say_error(e),
        };
        let values = form::cleared(&fields, which);
        let many = values.len();
        if many == 0 {
            self.say_info("there is nothing in the form to clear.");
        } else if self.answer(values) {
            self.say_info(format!("{} cleared. `undo` brings the answers back.", count(many, "field")));
        }
    }

    pub(crate) fn import_answers(&mut self, from: &Path) -> Result<(), String> {
        let fields = self.form_now()?;
        let bytes = std::fs::read(from).map_err(|e| format!("{} could not be read: {e}", name_of(from)))?;
        let of = self.tab().doc.as_ref().map(|d| name_of(&d.session.path())).unwrap_or_default();
        let taken = form::take(&fields, form_data::read(&bytes, &of).map_err(|e| e.to_string())?);
        if taken.matched == 0 {
            return Err(format!("none of the answers in {} are for a field of this form.", name_of(from)));
        }
        let many = taken.values.len();
        if !self.answer(taken.values) {
            return Ok(());
        }
        let mut said = match many {
            0 => "the form has these answers already.".to_owned(),
            _ => format!("{} put in the form. `undo` takes them out.", count(many, "answer")),
        };
        if !taken.unknown.is_empty() {
            said += &format!(" This form has no field for {}.", some_of(&taken.unknown));
        }
        if !taken.refused.is_empty() {
            let why: Vec<String> = taken.refused.iter().map(|(n, why)| format!("{n} ({})", why.trim_end_matches('.'))).collect();
            said += &format!(" Left out: {}.", some_of(&why));
        }
        self.say_info(said);
        Ok(())
    }

    pub(crate) fn export_answers(&mut self, fields: &[Field], to: &Path) -> Result<(), String> {
        let given = to.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let kind = DataKind::ALL.into_iter().find(|k| k.extension() == given);
        let kind = kind.ok_or("give the file a name that ends in .fdf, .xfdf, .xml, .txt or .csv.")?;
        let of = self.tab().doc.as_ref().map(|d| name_of(&d.session.path())).unwrap_or_default();
        std::fs::write(to, form_data::write(kind, fields, &of)).map_err(|e| format!("{} could not be written: {e}", name_of(to)))?;
        self.say_info(format!("the answers are in {}.", to.display()));
        Ok(())
    }

    /// The question before Reset Form, and the window of Form to sheet.
    pub(crate) fn draw_form_windows(&mut self, ctx: &egui::Context) {
        if self.ui_state.form_reset {
            let (mut yes, mut no) = (false, false);
            egui::Modal::new(egui::Id::new("form-reset")).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.heading("Reset Form");
                ui.add_space(8.0);
                ui.label("Every answer in this form will be cleared, also those that were saved in it. Undo brings them back until you close the file.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    yes = ui.button("Clear the form").clicked();
                    no = ui.button("Cancel").clicked();
                });
            });
            no |= ctx.input(|i| i.key_pressed(egui::Key::Escape));
            if yes || no {
                self.ui_state.form_reset = false;
            }
            if yes && !no {
                self.clear_form(None);
            }
        }

        let Some(mut ask) = self.ui_state.form_sheet.take() else { return };
        if self.ui_state.aside.is_some() {
            self.ui_state.form_sheet = Some(ask);
            return;
        }
        let open: Vec<PathBuf> = self.tabs.iter().filter_map(|t| t.doc.as_ref()).filter(|d| d.session.has_form()).map(|d| d.session.path()).collect();
        let (mut add, mut new, mut old, mut cancel) = (Vec::new(), false, false, false);
        egui::Modal::new(egui::Id::new("form-sheet")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Form to Sheet");
            ui.add_space(4.0);
            ui.weak("One row for each form, with a column for each field. Excel opens the file.");
            ui.add_space(8.0);
            ui.horizontal(|ui| add = file_buttons(ui, Some(open)));
            ui.add_space(6.0);
            let mut off = None;
            egui::ScrollArea::vertical().max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                for (n, file) in ask.files.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.small_button("Remove").clicked() {
                            off = Some(n);
                        }
                        ui.label(name_of(file)).on_hover_text(file.display().to_string());
                    });
                }
                if ask.files.is_empty() {
                    ui.weak("No forms added yet.");
                }
            });
            if let Some(n) = off {
                ask.files.remove(n);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let some = !ask.files.is_empty();
                new = ui.add_enabled(some, egui::Button::new("Make a new sheet\u{2026}")).clicked();
                old = ui.add_enabled(some, egui::Button::new("Add to a sheet\u{2026}")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        for file in add {
            if !ask.files.contains(&file) {
                ask.files.push(file);
            }
        }
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        let dialog = || rfd::FileDialog::new().add_filter("Sheet (CSV)", &["csv"]);
        let to = match (new, old) {
            (true, _) => dialog().set_title("Make a new sheet").set_file_name("form answers.csv").save_file(),
            (_, true) => dialog().set_title("Add to a sheet").pick_file(),
            _ => None,
        };
        if let Some(to) = to {
            // What is open is read as it is now, with what has not been saved.
            match ask.files.iter().map(|f| Ok((name_of(f), self.read_from(f)?))).collect::<Result<Vec<_>, String>>() {
                Ok(sources) => {
                    self.go_aside("Reading the forms\u{2026}", move || forms_to_sheet(sources, &to, old).map(Outcome::Say));
                    return;
                }
                Err(e) => self.say_error(e),
            }
        }
        self.ui_state.form_sheet = Some(ask);
    }
}

pub(crate) fn forms_to_sheet(sources: Vec<(String, Source)>, to: &Path, add: bool) -> Result<String, String> {
    let (mut rows, mut without) = (Vec::new(), Vec::new());
    for (called, source) in sources {
        let (fields, ..) = read_form(&source.session()?)?;
        let answers = form_data::answers(&fields);
        if answers.is_empty() {
            without.push(called);
        } else {
            rows.push((called, answers));
        }
    }
    if rows.is_empty() {
        return Err("none of these files has form fields in it.".into());
    }
    let sheet = if add { std::fs::read(to).map_err(|e| format!("{} could not be read: {e}", name_of(to)))? } else { Vec::new() };
    let hint = "If it is open in Excel, close it there and try again.";
    std::fs::write(to, form_data::add_rows(&sheet, &rows)).map_err(|e| format!("{} could not be written: {e}. {hint}", name_of(to)))?;
    let mut said = format!("{} in {}.", count(rows.len(), "form"), to.display());
    if !without.is_empty() {
        said += &format!(" Left out, with no form in them: {}.", some_of(&without));
    }
    Ok(said)
}

fn on_screen(w: &Widget, view: PageView) -> egui::Rect {
    let [l, t, r, b] = w.rect.map(f64::from);
    egui::Rect::from_two_pos(view.to_screen(AppPoint { x: l, y: t }), view.to_screen(AppPoint { x: r, y: b }))
}

fn w_height(f: &Field, place: usize) -> f32 {
    f.widgets.get(place).map_or(16.0, |w| w.rect[3] - w.rect[1])
}

/// The choices of a field, under it. Whether one was taken for good, and whether the
/// pointer is on them.
fn choices(ui: &mut egui::Ui, id: egui::Id, rect: egui::Rect, f: &Field, entry: &mut Entry) -> (bool, bool) {
    let (up, down, enter, space) = ui.input_mut(|i| {
        let none = egui::Modifiers::NONE;
        let enter = !f.editable && i.consume_key(none, egui::Key::Enter);
        let space = !f.editable && i.consume_key(none, egui::Key::Space);
        (i.consume_key(none, egui::Key::ArrowUp), i.consume_key(none, egui::Key::ArrowDown), enter, space)
    });
    let last = f.choices.len() - 1;
    let was = entry.row;
    if down {
        entry.row = Some(entry.row.map_or(0, |r| (r + 1).min(last)));
    }
    if up {
        entry.row = Some(entry.row.map_or(last, |r| r.saturating_sub(1)));
    }
    // A letter goes to the next choice that starts with it.
    if !f.editable {
        let typed = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Text(t) = e { t.chars().next() } else { None }));
        if let Some(c) = typed.filter(|c| c.is_alphanumeric()) {
            let from = entry.row.map_or(0, |r| r + 1);
            let starts = |n: &usize| f.choices[*n].1.to_lowercase().starts_with(&c.to_lowercase().to_string());
            entry.row = (from..=last).chain(0..from.min(last + 1)).find(starts).or(entry.row);
        }
    }
    let take = |entry: &mut Entry, n: usize| {
        let (kept, shown) = &f.choices[n];
        entry.row = Some(n);
        entry.text.clone_from(shown);
        if !f.several {
            entry.picked = vec![kept.clone()];
        } else if let Some(at) = entry.picked.iter().position(|p| p == kept) {
            entry.picked.remove(at);
        } else {
            entry.picked.push(kept.clone());
        }
    };
    if entry.row != was && !f.several {
        if let Some(n) = entry.row {
            take(entry, n);
        }
    }
    if let Some(n) = entry.row.filter(|_| space && f.several) {
        take(entry, n);
    }
    let mut done = enter;
    let area = egui::Area::new(id.with("choices")).order(egui::Order::Foreground).fixed_pos(rect.left_bottom()).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(rect.width().max(120.0));
            if f.several {
                ui.weak("Click each one you want, then press Enter.");
            }
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                if !f.required && !f.several && ui.selectable_label(entry.picked.is_empty(), "(none)").clicked() {
                    entry.picked.clear();
                    entry.text.clear();
                    entry.row = None;
                    done = true;
                }
                for (n, (kept, shown)) in f.choices.iter().enumerate() {
                    let on = entry.picked.contains(kept);
                    let line = if f.several {
                        let mut ticked = on;
                        ui.checkbox(&mut ticked, shown)
                    } else {
                        ui.selectable_label(on, shown)
                    };
                    if entry.row == Some(n) && (entry.row != was || f.several) {
                        if entry.row != was {
                            line.scroll_to_me(None);
                        }
                        if f.several {
                            ui.painter().rect_stroke(line.rect, 0.0, egui::Stroke::new(1.0, theme::selected()), egui::StrokeKind::Outside);
                        }
                    }
                    if line.clicked() {
                        take(entry, n);
                        done |= !f.several;
                        // The keyboard goes back to the field.
                        entry.focused = false;
                    }
                }
            });
        });
    });
    (done, area.response.contains_pointer())
}
