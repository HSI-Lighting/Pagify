//! What a field of a form is set to: the window for one field, tooltips taken from
//! the words beside each field, and how the field tools behave.

use pdf_core::pdf::form::{Field, FieldKind, FormEdit, Press, Setup, Spot, Widget};
use pdf_core::pdf::form_script::{Format, Number, Sum, Total};

use crate::forms::FormState;
use crate::{enter_applies, theme, PagifyApp};

const MM: f32 = 72.0 / 25.4;

/// The window's hold on one field.
#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) at: Spot,
    /// As the form has it, and as it is being changed to.
    pub(crate) was: Setup,
    pub(crate) now: Setup,
    pub(crate) stood: [f32; 4],
    pub(crate) rect: [f32; 4],
    /// How many radio buttons or places go by its name.
    alike: usize,
    /// Rename all of them, not only this one.
    pub(crate) whole: bool,
    /// The choice being written.
    adding: String,
    /// Refused as it stands: leaving it again lets it go.
    refused: Option<(String, Box<(Setup, [f32; 4])>)>,
    focused: bool,
}

impl Settings {
    pub(crate) fn of(state: &FormState, at: Spot) -> Option<Settings> {
        let (was, stood) = (state.setup_at(at)?.clone(), state.rect_at(at)?);
        let alike = state.setups.iter().filter(|(_, s)| s.name == was.name).count();
        Some(Settings { at, now: was.clone(), was, stood, rect: stood, alike, whole: false, adding: String::new(), refused: None, focused: false })
    }

    fn changed(&self) -> bool {
        self.now != self.was || self.rect != self.stood || !self.adding.trim().is_empty()
    }

    fn add_choice(&mut self) {
        let said = std::mem::take(&mut self.adding);
        // Several at once, as copied from a sheet or a list.
        for shown in said.split(['\n', '\r', '\t']).map(str::trim).filter(|s| !s.is_empty()) {
            if !self.now.choices.iter().any(|(kept, _)| kept == shown) {
                self.now.choices.push((shown.into(), shown.into()));
            }
        }
    }
}

/// The signs a ticked box can have, as ZapfDingbats has them.
const SIGNS: [(char, &str); 6] = [('4', "Tick"), ('8', "Cross"), ('l', "Circle"), ('u', "Diamond"), ('n', "Square"), ('H', "Star")];

const DATES: [&str; 8] = ["dd/mm/yyyy", "mm/dd/yyyy", "yyyy-mm-dd", "dd.mm.yyyy", "dd-mmm-yyyy", "d mmmm yyyy", "mmmm d, yyyy", "dd/mm/yy"];

const SUMS: [(Sum, &str); 5] =
    [(Sum::Sum, "Sum of"), (Sum::Product, "Product of"), (Sum::Average, "Average of"), (Sum::Least, "Smallest of"), (Sum::Most, "Largest of")];

fn kind_called(s: &Setup) -> &'static str {
    match s.kind {
        FieldKind::Text if matches!(s.format, Format::Date(_)) => "Date field",
        FieldKind::Text => "Text field",
        FieldKind::Check => "Check box",
        FieldKind::Radio => "Radio button",
        FieldKind::Combo => "Combo box",
        FieldKind::List => "List box",
        FieldKind::Button if s.press == Some(Press::Picture) => "Image field",
        FieldKind::Button => "Button",
        FieldKind::Signature => "Place to sign",
    }
}

/// One line of words with its label. `true` when Enter was pressed in it.
fn line(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) -> (egui::Response, bool) {
    let label = ui.label(label);
    let field = ui.add(egui::TextEdit::singleline(value).desired_width(210.0).hint_text(hint)).labelled_by(label.id);
    let enter = enter_applies(ui, &field);
    ui.end_row();
    (field, enter)
}

/// A colour that may be none.
fn colour(ui: &mut egui::Ui, label: &str, held: &mut Option<[u8; 3]>, first: [u8; 3]) {
    ui.label(label);
    ui.horizontal(|ui| {
        let mut on = held.is_some();
        if ui.checkbox(&mut on, "").on_hover_text(format!("{} on or off", label.trim_end_matches(':'))).changed() {
            *held = on.then_some(first);
        }
        if let Some(c) = held {
            ui.color_edit_button_srgb(c);
        } else {
            ui.weak("none");
        }
    });
    ui.end_row();
}

/// A number that may be none.
fn bound(ui: &mut egui::Ui, label: &str, held: &mut Option<f64>) {
    ui.label(label);
    ui.horizontal(|ui| {
        let mut on = held.is_some();
        if ui.checkbox(&mut on, "").on_hover_text(format!("{} on or off", label.trim_end_matches(':'))).changed() {
            *held = on.then_some(0.0);
        }
        if let Some(v) = held {
            ui.add(egui::DragValue::new(v));
        } else {
            ui.weak("any");
        }
    });
    ui.end_row();
}

/// Ticks for some of the form's fields.
fn names(ui: &mut egui::Ui, id: &str, of: &[String], held: &mut Vec<String>) {
    egui::ScrollArea::vertical().id_salt(id).max_height(110.0).auto_shrink([false, true]).show(ui, |ui| {
        if of.is_empty() {
            ui.weak("There is no other field yet.");
        }
        for name in of {
            let mut on = held.contains(name);
            if ui.checkbox(&mut on, name).changed() {
                if on { held.push(name.clone()) } else { held.retain(|h| h != name) }
            }
        }
    });
}

impl PagifyApp {
    /// A field that was taken off and put on again under another name.
    fn awaits(&mut self, page: usize) {
        if let Some(b) = self.building_mut() {
            (b.settings, b.awaited) = (None, Some((vec![(page, 1)], true)));
        }
    }

    /// Apply what the settings window has. `false` when it was refused and stays open.
    pub(crate) fn apply_settings(&mut self) -> bool {
        let Some(b) = self.building_mut() else { return true };
        let Some(s) = b.settings.as_mut() else { return true };
        s.add_choice();
        if !s.changed() {
            return true;
        }
        let s = s.clone();
        let done = self.settings_edits(&s).and_then(|(edits, moved)| {
            if moved {
                let page = s.at.0;
                self.try_build(edits).map(|()| self.awaits(page))
            } else {
                self.try_build(edits)
            }
        });
        let Some(held) = self.building_mut().and_then(|b| b.settings.as_mut()) else { return done.is_ok() };
        match done {
            Ok(()) => {
                // Until the form has been read again.
                (held.was, held.stood, held.refused) = (held.now.clone(), held.rect, None);
                true
            }
            Err(e) => {
                held.refused = Some((e.clone(), Box::new((held.now.clone(), held.rect))));
                self.say_error(e);
                false
            }
        }
    }

    /// The edits that make the change, and whether the field is a new one after them.
    fn settings_edits(&self, s: &Settings) -> Result<(Vec<FormEdit>, bool), String> {
        let mut edits = Vec::new();
        if s.now != s.was {
            let name = s.now.name.trim();
            let joins = self.tab().panels.form.fields.iter().any(|f| f.name == name && f.kind == s.now.kind);
            if name != s.was.name && (joins || (s.alike > 1 && !s.whole)) {
                // This one alone goes over to another field, or starts one.
                let setup = s.now.clone().checked()?;
                return Ok((vec![FormEdit::Remove { spots: vec![s.at] }, FormEdit::Add { setup, places: vec![(s.at.0, s.rect)] }], true));
            }
            edits.push(FormEdit::Set { at: s.at, setup: s.now.clone() });
        }
        if s.rect != s.stood {
            edits.push(FormEdit::Place { places: vec![(s.at, s.rect)] });
        }
        Ok((edits, false))
    }

    /// The same by going away from it: what was refused already, and not changed since,
    /// is let go. `false` when the window stays.
    pub(crate) fn leave_settings(&mut self) -> bool {
        let Some(s) = self.building().and_then(|b| b.settings.as_ref()) else { return true };
        let let_go = s.refused.as_ref().is_some_and(|(_, was)| (&was.0, was.1) == (&s.now, s.rect));
        if !let_go && !self.apply_settings() {
            return false;
        }
        if let Some(b) = self.building_mut() {
            b.settings = None;
        }
        if let_go {
            self.say_info("the field was left as it was.");
        }
        true
    }

    pub(crate) fn draw_settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut s) = self.building_mut().and_then(|b| b.settings.take()) else { return };
        let state = &self.tab().panels.form;
        let sums: Vec<String> = others(&state.fields, &s.was.name, |f| f.kind == FieldKind::Text);
        let all: Vec<String> = others(&state.fields, &s.was.name, |f| !matches!(f.kind, FieldKind::Button | FieldKind::Signature));
        let last = self.tab().doc.as_ref().map_or(1, |d| d.page_count);
        let (mut open, mut apply, mut remove) = (true, false, false);
        let room = ctx.content_rect();
        egui::Window::new(kind_called(&s.now))
            .id(self.panel_id("field-settings"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_size([340.0, 420.0])
            .default_pos(egui::pos2(room.right() - 372.0, room.top() + 184.0))
            .show(ctx, |ui| {
                ui.set_width(340.0);
                egui::ScrollArea::vertical().max_height((room.height() - 330.0).max(200.0)).show(ui, |ui| {
                    apply |= draw_settings(ui, &mut s, &sums, &all, last);
                });
                if let Some((why, _)) = &s.refused {
                    ui.colored_label(theme::danger(), why);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    apply |= ui.button("Apply").clicked();
                    remove = ui.button("Remove").on_hover_text("Take the field off the page").clicked();
                });
            });
        let Some(b) = self.building_mut() else { return };
        b.settings = Some(s);
        if remove {
            self.remove_fields();
        } else if apply {
            self.apply_settings();
        } else if !open {
            self.leave_settings();
        }
    }

    /// A tooltip for every field that has none: the words beside it on the page, or else
    /// its own name.
    // ponytail: reads the words of every page with a field on the spot, as Word Count
    // does; move to the worker if a form is met where that is felt.
    pub(crate) fn add_tooltips(&mut self) {
        let state = &self.tab().panels.form;
        let bare: Vec<&Field> = state.fields.iter().filter(|f| f.hint.trim().is_empty() && !f.widgets.is_empty()).collect();
        if state.fields.is_empty() {
            return self.say_error("this document has no form fields to add tooltips to.");
        }
        if bare.is_empty() {
            return self.say_info("every field has a tooltip already.");
        }
        let Some(doc) = &self.tab().doc else { return };
        let mut pages = std::collections::BTreeMap::new();
        let mut found = 0;
        let hints: Vec<(String, String)> = bare
            .iter()
            .map(|f| {
                let w = &f.widgets[0];
                let runs = pages.entry(w.page).or_insert_with(|| {
                    let runs = doc.session.text_runs(w.page).unwrap_or_default();
                    runs.into_iter().map(|r| (r.text, [r.rect.left, r.rect.top, r.rect.right, r.rect.bottom])).collect::<Vec<_>>()
                });
                let others: Vec<[f32; 4]> = state.fields.iter().flat_map(|f| &f.widgets).filter(|o| o.page == w.page && o.order != w.order).map(|w| w.rect).collect();
                let label = label_beside(f.kind, w, runs, &others);
                found += usize::from(label.is_some());
                (f.name.clone(), label.unwrap_or_else(|| f.name.clone()))
            })
            .collect();
        let many = hints.len();
        if self.leave_settings() && self.rebuild(vec![FormEdit::Hints { hints }]) {
            let named = many - found;
            let rest = if named == 0 { String::new() } else { format!(" {named} had no words beside them and got the name of the field.") };
            self.say_info(format!("{many} tooltips added.{rest} Double-click a field in Edit Fields to change its own."));
        }
    }

    /// How the field tools behave.
    pub(crate) fn draw_field_tool_settings(&mut self, ctx: &egui::Context) {
        if !self.ui_state.field_tools {
            return;
        }
        let was = self.prefs_state.view;
        let mut close = false;
        egui::Modal::new(egui::Id::new("field-tools")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading("Tool Settings");
            ui.add_space(8.0);
            let view = &mut self.prefs_state.view;
            ui.checkbox(&mut view.fields_lit, "Highlight the fields of a form");
            ui.weak("A light blue over each field that can be filled in. It is never printed.");
            ui.add_space(6.0);
            ui.checkbox(&mut view.keep_field_tool, "Keep the field tool in hand");
            ui.weak("Put down one field after another without going back to the ribbon. Escape puts the tool down.");
            ui.add_space(10.0);
            close = ui.button("Close").clicked();
        });
        if self.prefs_state.view != was {
            self.prefs_state.view.keep();
        }
        if close || ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::Enter)) {
            self.ui_state.field_tools = false;
        }
    }
}

/// The names of the form's other fields that this holds for.
fn others(fields: &[Field], but: &str, which: impl Fn(&Field) -> bool) -> Vec<String> {
    let mut names: Vec<String> = fields.iter().filter(|f| f.name != but && which(f)).map(|f| f.name.clone()).collect();
    names.dedup();
    names
}

/// What is in the window. `true` when Enter was pressed in a box of it.
fn draw_settings(ui: &mut egui::Ui, s: &mut Settings, sums: &[String], all: &[String], last: usize) -> bool {
    let mut enter = false;
    let now = &mut s.now;
    let radio = now.kind == FieldKind::Radio;
    let row = |ui: &mut egui::Ui, id: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
        egui::Grid::new(("field-settings", id)).num_columns(2).min_col_width(96.0).show(ui, |ui| add(ui));
    };
    row(ui, "top", &mut |ui| {
        let (field, e) = line(ui, if radio { "Group:" } else { "Name:" }, &mut now.name, "");
        if !std::mem::replace(&mut s.focused, true) {
            field.request_focus();
        }
        enter |= e;
        enter |= line(ui, "Tooltip:", &mut now.hint, "shown when pointing at it").1;
    });
    if radio {
        ui.weak("Only one button of a group can be chosen.");
    }
    if s.alike > 1 && now.name.trim() != s.was.name {
        ui.checkbox(&mut s.whole, format!("Rename all {} that have this name", s.alike));
    }
    ui.horizontal(|ui| {
        if !matches!(now.kind, FieldKind::Button) {
            ui.checkbox(&mut now.required, "Must be filled in");
        }
        ui.checkbox(&mut now.read_only, "Read only");
    });
    ui.add_space(4.0);

    match now.kind {
        FieldKind::Text => {
            if matches!(now.format, Format::Date(_)) {
                row(ui, "date", &mut |ui| date_row(ui, &mut now.format));
            }
            row(ui, "text", &mut |ui| {
                let mut start = now.start.first().cloned().unwrap_or_default();
                ui.label("Starts with:");
                let field = if now.lines { egui::TextEdit::multiline(&mut start).desired_rows(2).return_key(crate::NEW_LINE) } else { egui::TextEdit::singleline(&mut start) };
                let field = ui.add(field.desired_width(210.0).hint_text("empty"));
                enter |= enter_applies(ui, &field);
                if field.changed() {
                    now.start = if start.is_empty() { Vec::new() } else { vec![start] };
                }
                ui.end_row();
            });
            if !matches!(now.format, Format::Date(_)) {
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut now.lines, "Several lines").changed() && now.lines {
                        (now.password, now.comb) = (false, false);
                    }
                    if ui.checkbox(&mut now.password, "Password").changed() && now.password {
                        (now.lines, now.comb) = (false, false);
                    }
                });
                ui.horizontal(|ui| {
                    let mut limited = now.longest.is_some();
                    if ui.checkbox(&mut limited, "At most").changed() {
                        now.longest = limited.then_some(10);
                        now.comb &= limited;
                    }
                    if let Some(most) = &mut now.longest {
                        ui.add(egui::DragValue::new(most).range(1..=10000).suffix(" letters"));
                        if ui.checkbox(&mut now.comb, "A box for each").changed() && now.comb {
                            (now.lines, now.password) = (false, false);
                        }
                    } else {
                        ui.weak("any number of letters");
                    }
                });
            }
            egui::CollapsingHeader::new("Format and sums").id_salt("field-format").show(ui, |ui| {
                row(ui, "format", &mut |ui| format_rows(ui, now, &mut enter));
                sum_rows(ui, now, sums);
            });
        }
        FieldKind::Check | FieldKind::Radio => {
            row(ui, "tick", &mut |ui| {
                ui.label("Sign:");
                let called = SIGNS.iter().find(|(c, _)| *c == now.sign).map_or("Tick", |(_, n)| n);
                egui::ComboBox::from_id_salt("field-sign").selected_text(called).show_ui(ui, |ui| {
                    for (sign, name) in SIGNS {
                        ui.selectable_value(&mut now.sign, sign, name);
                    }
                });
                ui.end_row();
                let on = now.on.clone();
                let (field, e) = line(ui, "Stands for:", &mut now.on, "what the answer says when it is ticked");
                enter |= e;
                if field.changed() && now.start.first() == Some(&on) {
                    now.start = vec![now.on.clone()];
                }
            });
            let mut ticked = now.start.first() == Some(&now.on);
            if ui.checkbox(&mut ticked, "Ticked to begin with").changed() {
                now.start = if ticked { vec![now.on.clone()] } else { Vec::new() };
            }
        }
        FieldKind::Combo | FieldKind::List => enter |= choice_rows(ui, now, &mut s.adding),
        FieldKind::Button if now.press == Some(Press::Picture) => {
            ui.weak("Somebody filling in the form clicks it to choose a picture, which is fitted to the box.");
        }
        FieldKind::Button => {
            row(ui, "button", &mut |ui| enter |= line(ui, "Label:", &mut now.label, "").1);
            press_rows(ui, now, all, last, &mut enter);
        }
        FieldKind::Signature => {
            ui.weak("Clicking it opens Sign & Certify, and the signature is shown here.");
        }
    }

    egui::CollapsingHeader::new("Look").id_salt("field-look").show(ui, |ui| {
        row(ui, "look", &mut |ui| {
            if !matches!(now.kind, FieldKind::Signature) && now.press != Some(Press::Picture) {
                ui.label("Text size:");
                ui.horizontal(|ui| {
                    let mut fits = now.size == 0.0;
                    if ui.checkbox(&mut fits, "Fit").changed() {
                        now.size = if fits { 0.0 } else { 10.0 };
                    }
                    if !fits {
                        ui.add(egui::DragValue::new(&mut now.size).range(2.0..=200.0).speed(0.2).max_decimals(1).suffix(" pt"));
                    }
                });
                ui.end_row();
                ui.label("Text colour:");
                ui.color_edit_button_srgb(&mut now.ink);
                ui.end_row();
            }
            if matches!(now.kind, FieldKind::Text | FieldKind::Combo | FieldKind::List) {
                ui.label("Text goes:");
                ui.horizontal(|ui| {
                    for (n, side) in ["Left", "Middle", "Right"].into_iter().enumerate() {
                        ui.selectable_value(&mut now.align, n as u8, side);
                    }
                });
                ui.end_row();
            }
            colour(ui, "Background:", &mut now.paper, [255; 3]);
            colour(ui, "Edge:", &mut now.edge, [90; 3]);
            if now.edge.is_some() {
                ui.label("Edge width:");
                ui.add(egui::DragValue::new(&mut now.line).range(0.25..=12.0).speed(0.05).max_decimals(2).suffix(" pt"));
                ui.end_row();
            }
        });
        ui.checkbox(&mut now.prints, "Printed with the page");
    });
    egui::CollapsingHeader::new("Place and size").id_salt("field-place").show(ui, |ui| {
        row(ui, "place", &mut |ui| {
            let [l, t, r, b] = s.rect;
            let (mut x, mut y, mut w, mut h) = (l / MM, t / MM, (r - l) / MM, (b - t) / MM);
            let mut changed = false;
            for (label, v, least) in [("From the left:", &mut x, 0.0), ("From the top:", &mut y, 0.0), ("Width:", &mut w, 1.0), ("Height:", &mut h, 1.0)] {
                let label = ui.label(label);
                changed |= ui.add(egui::DragValue::new(v).range(least..=5000.0).speed(0.1).max_decimals(1).suffix(" mm")).labelled_by(label.id).changed();
                ui.end_row();
            }
            if changed {
                s.rect = [x * MM, y * MM, (x + w) * MM, (y + h) * MM];
            }
        });
    });
    enter
}

fn date_row(ui: &mut egui::Ui, format: &mut Format) {
    let Format::Date(pattern) = format else { return };
    ui.label("Written as:");
    egui::ComboBox::from_id_salt("field-date").selected_text(pattern.clone()).show_ui(ui, |ui| {
        for p in DATES {
            ui.selectable_value(pattern, p.into(), p);
        }
    });
    ui.end_row();
}

fn format_rows(ui: &mut egui::Ui, now: &mut Setup, enter: &mut bool) {
    let percent = Number { decimals: 0, percent: true, ..Default::default() };
    let kinds = [
        ("Anything", Format::Plain),
        ("Number", Format::Number(Number { decimals: 2, ..Default::default() })),
        ("Percent", Format::Number(percent)),
        ("Date", Format::Date(DATES[0].into())),
        ("Time", Format::Time),
        ("US zip code", Format::Special(0)),
        ("US phone number", Format::Special(2)),
    ];
    let is = match &now.format {
        Format::Plain => 0,
        Format::Number(n) => 1 + usize::from(n.percent),
        Format::Date(_) => 3,
        Format::Time => 4,
        Format::Special(0 | 1) => 5,
        Format::Special(_) => 6,
    };
    ui.label("Holds:");
    egui::ComboBox::from_id_salt("field-holds").selected_text(kinds[is].0).show_ui(ui, |ui| {
        for (n, (label, format)) in kinds.into_iter().enumerate() {
            if ui.selectable_label(n == is, label).clicked() && n != is {
                now.format = format;
                if !matches!(n, 1 | 2) {
                    (now.least, now.most, now.total) = (None, None, None);
                }
            }
        }
    });
    ui.end_row();
    let Format::Number(n) = &mut now.format else { return };
    ui.label("Decimals:");
    ui.add(egui::DragValue::new(&mut n.decimals).range(0..=10));
    ui.end_row();
    ui.label("Written as:");
    let marks = ["1,234.56", "1234.56", "1.234,56", "1234,56", "1'234.56"];
    egui::ComboBox::from_id_salt("field-marks").selected_text(marks[usize::from(n.marks).min(4)]).show_ui(ui, |ui| {
        for (v, shown) in marks.into_iter().enumerate() {
            ui.selectable_value(&mut n.marks, v as u8, shown);
        }
    });
    ui.end_row();
    if !n.percent {
        *enter |= line(ui, "Currency:", &mut n.currency, "none, or such as AED or \u{20AC}").1;
        if !n.currency.is_empty() {
            ui.label("");
            ui.checkbox(&mut n.currency_first, "Currency in front");
            ui.end_row();
        }
        ui.label("");
        ui.checkbox(&mut n.brackets, "Below zero in brackets");
        ui.end_row();
    }
    bound(ui, "At least:", &mut now.least);
    bound(ui, "At most:", &mut now.most);
}

fn sum_rows(ui: &mut egui::Ui, now: &mut Setup, of: &[String]) {
    if now.total == Some(Total::Program) {
        ui.weak("It is worked out by a program of the form's own, which is kept.");
        return;
    }
    ui.horizontal(|ui| {
        ui.label("Worked out as:");
        let is = match &now.total {
            Some(Total::Of(sum, _)) => SUMS.iter().find(|(s, _)| s == sum).map_or("", |(_, n)| n),
            _ => "nothing, it is typed",
        };
        egui::ComboBox::from_id_salt("field-sum").selected_text(is).show_ui(ui, |ui| {
            if ui.selectable_label(now.total.is_none(), "nothing, it is typed").clicked() {
                now.total = None;
            }
            for (sum, label) in SUMS {
                if ui.selectable_label(is == label, label).clicked() {
                    let names = if let Some(Total::Of(_, names)) = &now.total { names.clone() } else { Vec::new() };
                    now.total = Some(Total::Of(sum, names));
                    // Nobody types in it then, and it is a number.
                    now.read_only = true;
                    if now.format == Format::Plain {
                        now.format = Format::Number(Number { decimals: 2, ..Default::default() });
                    }
                }
            }
        });
    });
    if let Some(Total::Of(_, held)) = &mut now.total {
        names(ui, "field-sum-of", of, held);
    }
}

fn choice_rows(ui: &mut egui::Ui, now: &mut Setup, adding: &mut String) -> bool {
    ui.label("Choices:");
    let (mut off, mut up, mut enter) = (None, None, false);
    egui::ScrollArea::vertical().id_salt("field-choices").max_height(170.0).auto_shrink([false, true]).show(ui, |ui| {
        for (n, (kept, shown)) in now.choices.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let same = kept == shown;
                let first = ui.add(egui::TextEdit::singleline(shown).desired_width(112.0));
                if first.changed() && same {
                    kept.clone_from(shown);
                }
                let second = ui.add(egui::TextEdit::singleline(kept).desired_width(62.0)).on_hover_text("What the answer says when this is chosen");
                enter |= enter_applies(ui, &first) || enter_applies(ui, &second);
                if ui.add_enabled(n > 0, egui::Button::new("Up").small()).clicked() {
                    up = Some(n);
                }
                if ui.small_button("Remove").clicked() {
                    off = Some(n);
                }
            });
        }
    });
    if let Some(n) = up {
        now.choices.swap(n, n - 1);
    }
    if let Some(n) = off {
        let (kept, _) = now.choices.remove(n);
        now.start.retain(|s| *s != kept);
    }
    ui.horizontal(|ui| {
        let field = ui.add(egui::TextEdit::singleline(adding).id_salt("field-adding").desired_width(180.0).hint_text("a new choice"));
        let add = enter_applies(ui, &field);
        // Enter in an empty box applies them all.
        enter |= add && adding.trim().is_empty();
        if (ui.button("Add").clicked() || add) && !adding.trim().is_empty() {
            let shown = std::mem::take(adding);
            if !now.choices.iter().any(|(kept, _)| kept == shown.trim()) {
                now.choices.push((shown.trim().into(), shown.trim().into()));
            }
            field.request_focus();
        }
    });
    if now.kind == FieldKind::Combo {
        ui.checkbox(&mut now.editable, "Another answer can be typed");
    } else {
        ui.checkbox(&mut now.several, "Several can be chosen");
    }
    ui.horizontal(|ui| {
        ui.label("Starts with:");
        let held = now.start.first().cloned();
        let shown = now.choices.iter().find(|(kept, _)| Some(kept) == held.as_ref()).map(|(_, shown)| shown.clone());
        egui::ComboBox::from_id_salt("field-start").selected_text(shown.or(held).unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
            if ui.selectable_label(now.start.is_empty(), "(none)").clicked() {
                now.start.clear();
            }
            for (kept, shown) in &now.choices {
                if ui.selectable_label(now.start.first() == Some(kept), shown).clicked() {
                    now.start = vec![kept.clone()];
                }
            }
        });
    });
    enter
}

fn press_rows(ui: &mut egui::Ui, now: &mut Setup, all: &[String], last: usize, enter: &mut bool) {
    ui.horizontal(|ui| {
        ui.label("When clicked:");
        let is = match &now.press {
            None => "nothing",
            Some(Press::Page(_)) => "goes to a page",
            Some(Press::Link(_)) => "opens a link",
            Some(Press::Reset { .. }) => "clears the form",
            Some(_) => "something of the form's own",
        };
        egui::ComboBox::from_id_salt("field-press").selected_text(is).show_ui(ui, |ui| {
            let all = || Press::Reset { names: Vec::new(), all_but: false };
            for (label, press) in [("nothing", None), ("goes to a page", Some(Press::Page(0))), ("opens a link", Some(Press::Link("https://".into()))), ("clears the form", Some(all()))] {
                if ui.selectable_label(is == label, label).clicked() && is != label {
                    now.press = press;
                }
            }
        });
    });
    match &mut now.press {
        Some(Press::Page(page)) => {
            ui.horizontal(|ui| {
                ui.label("Page:");
                let mut n = *page + 1;
                ui.add(egui::DragValue::new(&mut n).range(1..=last.max(1)));
                *page = n - 1;
            });
        }
        Some(Press::Link(to)) => {
            ui.horizontal(|ui| *enter |= line(ui, "Link:", to, "https://").1);
        }
        Some(Press::Reset { names: held, all_but }) => {
            let mut some = !held.is_empty() || *all_but;
            if ui.checkbox(&mut some, "Only the fields ticked here").changed() {
                *held = if some { all.to_vec() } else { Vec::new() };
            }
            if some {
                if *all_but {
                    // The same said the other way round.
                    *held = all.iter().filter(|n| !held.contains(n)).cloned().collect();
                    *all_but = false;
                }
                names(ui, "field-clears", all, held);
            }
        }
        _ => {}
    }
}

/// The words that say what a field is for: just left of it, for a box just right of it,
/// or else just above.
pub(crate) fn label_beside(kind: FieldKind, w: &Widget, runs: &[(String, [f32; 4])], others: &[[f32; 4]]) -> Option<String> {
    let [l, t, r, b] = w.rect;
    // On the line that the field's top, middle or bottom is on.
    let level = |q: &[f32; 4]| (q[1] + q[3]) / 2.0 > t - 2.0 && (q[1] + q[3]) / 2.0 < b + 2.0;
    let line = |mut from: f32, left: bool| -> Option<String> {
        let mut near: Vec<&(String, [f32; 4])> = runs.iter().filter(|(s, q)| !s.trim().is_empty() && level(q) && if left { q[2] <= l + 3.0 } else { q[0] >= r - 3.0 }).collect();
        near.sort_by(|a, b| if left { b.1[2].total_cmp(&a.1[2]) } else { a.1[0].total_cmp(&b.1[0]) });
        // The first line only, of a field several lines high.
        let first = near.first()?.1;
        let mut parts: Vec<(&str, [f32; 4])> = Vec::new();
        for (words, q) in near {
            let high = (q[3] - q[1]).max(4.0);
            let gap = if left { from - q[2] } else { q[0] - from };
            let most = if parts.is_empty() { 150.0 } else { high * 1.6 };
            let between = |o: &[f32; 4]| level(o) && if left { o[0] >= q[2] - 2.0 && o[2] <= from + 2.0 } else { o[2] <= q[0] + 2.0 && o[0] >= from - 2.0 };
            if (q[1] - first[1]).abs() > high * 0.7 {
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
    };
    let above = || {
        let over = |q: &[f32; 4]| q[3] <= t + 3.0 && q[3] > t - 18.0 && q[2] > l - 2.0 && q[0] < r + 2.0;
        let mut near: Vec<(&str, [f32; 4])> = runs.iter().filter(|(s, q)| !s.trim().is_empty() && over(q)).map(|(s, q)| (s.as_str(), *q)).collect();
        near.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        said(&near)
    };
    match kind {
        FieldKind::Check => line(r, false).or_else(|| line(l, true)).or_else(above),
        _ => line(l, true).or_else(above),
    }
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

/// The days of a month to click, under a date being filled in. The day chosen, as
/// `2026-12-23`, and whether the pointer is on them.
pub(crate) fn calendar(ui: &mut egui::Ui, id: egui::Id, below: egui::Rect, held: Option<(i64, usize, i64)>) -> (Option<String>, bool) {
    let showing = id.with("month");
    let (d, m, y) = crate::page_marks::today();
    let today = (i64::from(y), usize::from(m), i64::from(d));
    // The month gone to, for as long as the days are up and no other date is typed.
    let pass = ui.ctx().cumulative_pass_nr();
    let kept = ui.data(|d| d.get_temp::<(i64, usize, Option<(i64, usize, i64)>, u64)>(showing));
    let kept = kept.filter(|(_, _, of, seen)| *of == held && pass <= seen + 2);
    let (mut year, mut month) = kept.map_or_else(|| held.map_or((today.0, today.1), |(y, m, _)| (y, m)), |(y, m, ..)| (y, m));
    let mut chosen = None;
    let area = egui::Area::new(id.with("calendar")).order(egui::Order::Foreground).fixed_pos(below.left_bottom()).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(236.0);
            ui.spacing_mut().button_padding = egui::vec2(6.0, 3.0);
            ui.horizontal(|ui| {
                let mut go = |by: i64| {
                    let all = year * 12 + month as i64 - 1 + by;
                    (year, month) = (all.div_euclid(12).clamp(0, 9999), all.rem_euclid(12) as usize + 1);
                };
                if ui.small_button("<").on_hover_text("The month before").clicked() {
                    go(-1);
                }
                if ui.small_button(">").on_hover_text("The next month").clicked() {
                    go(1);
                }
                if ui.small_button("<<").on_hover_text("The year before").clicked() {
                    go(-12);
                }
                if ui.small_button(">>").on_hover_text("The next year").clicked() {
                    go(12);
                }
                ui.strong(format!("{} {year}", pdf_core::pdf::form_script::MONTHS[month - 1]));
            });
            let (first, long) = pdf_core::pdf::form_script::month(year, month);
            egui::Grid::new(id.with("days")).min_col_width(26.0).max_col_width(26.0).spacing([4.0, 2.0]).show(ui, |ui| {
                for day in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"] {
                    ui.weak(day);
                }
                ui.end_row();
                for _ in 0..first {
                    ui.label("");
                }
                for day in 1..=long {
                    let on = held == Some((year, month, day));
                    let words = egui::RichText::new(day.to_string()).size(12.0);
                    let words = if (year, month, day) == today { words.strong().underline() } else { words };
                    if ui.add(egui::Button::selectable(on, words).wrap_mode(egui::TextWrapMode::Extend)).clicked() {
                        chosen = Some(format!("{year:04}-{month:02}-{day:02}"));
                    }
                    if (first as i64 + day) % 7 == 0 {
                        ui.end_row();
                    }
                }
            });
            if ui.button("Today").clicked() {
                chosen = Some(format!("{:04}-{:02}-{:02}", today.0, today.1, today.2));
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(showing, (year, month, held, pass)));
    (chosen, area.response.contains_pointer())
}
