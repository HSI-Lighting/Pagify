//! Building a form on the page: fields drawn, picked, moved, resized, copied and
//! taken off. What each one is set to is in `field_settings`.

use pagify_shell::verbs::NewField;
use pdf_core::command::Command;
use pdf_core::document::Rect;
use pdf_core::pdf::form::{FieldKind, FormEdit, Press, Setup, Spot};
use pdf_core::pdf::form_script::Format;

use crate::field_settings::Settings;
use crate::forms::FormState;
use crate::overlay::PageView;
use crate::{theme, AppPoint, Grab, Handle, Keys, PagifyApp};

/// The fields of a page being worked on, rather than filled in.
#[derive(Default)]
pub(crate) struct Building {
    /// The kind of field the next click or drag puts down.
    pub(crate) tool: Option<NewField>,
    /// All on one page. The first is what the others are lined up with.
    pub(crate) picked: Vec<Spot>,
    pub(crate) settings: Option<Settings>,
    /// Those picked, being dragged or moved with the arrows.
    pub(crate) grab: Option<Grab>,
    drag: Option<Drag>,
    /// Put on just now, so many on each of these pages: picked once the form has been
    /// read again, and opened if `true`.
    pub(crate) awaited: Option<(Vec<(usize, usize)>, bool)>,
    pub(crate) copies: Option<Copies>,
}

/// A box being drawn: a new field, or round those to pick.
#[derive(Clone, Copy)]
struct Drag {
    page: usize,
    from: AppPoint,
    to: AppPoint,
}

/// The window that asks how a field is to be repeated.
#[derive(Clone, PartialEq)]
pub(crate) enum Copies {
    /// Across, down, and the room between in millimetres.
    Grid { across: usize, down: usize, beside: f32, below: f32 },
    /// On these pages.
    Pages(String),
}

/// Ways of lining up several fields.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Arrange {
    Left,
    Centre,
    Right,
    Top,
    Middle,
    Bottom,
    SameWidth,
    SameHeight,
    SpreadAcross,
    SpreadDown,
}

impl Arrange {
    const ALL: [(Arrange, &'static str); 10] = [
        (Arrange::Left, "Line up left edges"),
        (Arrange::Centre, "Line up centres"),
        (Arrange::Right, "Line up right edges"),
        (Arrange::Top, "Line up top edges"),
        (Arrange::Middle, "Line up middles"),
        (Arrange::Bottom, "Line up bottom edges"),
        (Arrange::SameWidth, "Same width"),
        (Arrange::SameHeight, "Same height"),
        (Arrange::SpreadAcross, "Space evenly across"),
        (Arrange::SpreadDown, "Space evenly down"),
    ];
}

const MM: f32 = 72.0 / 25.4;

/// The boxes lined up with the first of them.
pub(crate) fn arranged(how: Arrange, boxes: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let mut out = boxes.to_vec();
    let Some(&first) = boxes.first() else { return out };
    let slide = |r: &mut [f32; 4], x: f32, y: f32| *r = [r[0] + x, r[1] + y, r[2] + x, r[3] + y];
    for r in &mut out {
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        match how {
            Arrange::Left => slide(r, first[0] - r[0], 0.0),
            Arrange::Centre => slide(r, (first[0] + first[2] - r[0] - r[2]) / 2.0, 0.0),
            Arrange::Right => slide(r, first[2] - r[2], 0.0),
            Arrange::Top => slide(r, 0.0, first[1] - r[1]),
            Arrange::Middle => slide(r, 0.0, (first[1] + first[3] - r[1] - r[3]) / 2.0),
            Arrange::Bottom => slide(r, 0.0, first[3] - r[3]),
            Arrange::SameWidth => r[2] += first[2] - first[0] - w,
            Arrange::SameHeight => r[3] += first[3] - first[1] - h,
            Arrange::SpreadAcross | Arrange::SpreadDown => {}
        }
    }
    if let Arrange::SpreadAcross | Arrange::SpreadDown = how {
        let (near, far) = if how == Arrange::SpreadAcross { (0, 2) } else { (1, 3) };
        let mut order: Vec<usize> = (0..out.len()).collect();
        order.sort_by(|a, b| out[*a][near].total_cmp(&out[*b][near]));
        let (Some(&one), Some(&last)) = (order.first(), order.last()) else { return out };
        // The two outer ones stay, and the room left over is shared out.
        let filled: f32 = out.iter().map(|r| r[far] - r[near]).sum();
        let gap = (out[last][far] - out[one][near] - filled) / (out.len().max(2) - 1) as f32;
        let mut at = out[one][near];
        for n in order {
            let by = at - out[n][near];
            if near == 0 { slide(&mut out[n], by, 0.0) } else { slide(&mut out[n], 0.0, by) }
            at = out[n][far] + gap;
        }
    }
    out
}

/// A name like this one that nothing has yet: `Text1`, `Text2`.
pub(crate) fn next_name(like: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let stem = like.trim_end_matches(|c: char| c.is_ascii_digit());
    let from = like[stem.len()..].parse::<usize>().unwrap_or(1);
    (from.max(1)..).map(|n| format!("{stem}{n}")).find(|n| !taken(n)).unwrap_or_default()
}

/// A box moved to be all on a page of this size.
fn kept_on([l, t, r, b]: [f32; 4], (w, h): (f32, f32)) -> [f32; 4] {
    let by = |near: f32, far: f32, size: f32| (size - far).min(0.0).max(-near);
    let (x, y) = (by(l, r, w), by(t, b, h));
    [l + x, t + y, (r + x).min(w.max(1.0)), (b + y).min(h.max(1.0))]
}

fn as_rect([left, top, right, bottom]: [f32; 4]) -> Rect {
    Rect { left, top, right, bottom }
}

fn shown_at(r: [f32; 4], view: PageView) -> egui::Rect {
    let at = |x: f32, y: f32| view.to_screen(AppPoint { x: x.into(), y: y.into() });
    egui::Rect::from_two_pos(at(r[0], r[1]), at(r[2], r[3]))
}

fn between(a: AppPoint, b: AppPoint) -> [f32; 4] {
    [a.x.min(b.x) as f32, a.y.min(b.y) as f32, a.x.max(b.x) as f32, a.y.max(b.y) as f32]
}

/// A new field as it is put down, and how large by a click alone.
fn fresh(tool: NewField, name: &str) -> (Setup, (f32, f32)) {
    let of = |kind| Setup::new(kind, name);
    match tool {
        NewField::Text => (of(FieldKind::Text), (150.0, 20.0)),
        NewField::Date => (Setup { format: Format::Date("dd/mm/yyyy".into()), ..of(FieldKind::Text) }, (100.0, 20.0)),
        NewField::Check => (of(FieldKind::Check), (14.0, 14.0)),
        NewField::Radio => (Setup { on: "Choice1".into(), ..of(FieldKind::Radio) }, (14.0, 14.0)),
        NewField::Combo => (of(FieldKind::Combo), (150.0, 20.0)),
        NewField::List => (of(FieldKind::List), (150.0, 70.0)),
        NewField::Button => (Setup { label: "Button".into(), ..of(FieldKind::Button) }, (90.0, 24.0)),
        NewField::Image => {
            let hint = "Click to choose a picture".into();
            (Setup { hint, paper: None, press: Some(Press::Picture), ..of(FieldKind::Button) }, (120.0, 90.0))
        }
        NewField::Signature => (of(FieldKind::Signature), (180.0, 50.0)),
    }
}

fn called(tool: NewField) -> (&'static str, &'static str) {
    match tool {
        NewField::Text => ("Text1", "text field"),
        NewField::Date => ("Date1", "date field"),
        NewField::Check => ("Check1", "check box"),
        NewField::Radio => ("Group1", "radio button"),
        NewField::Combo => ("Combo1", "combo box"),
        NewField::List => ("List1", "list box"),
        NewField::Button => ("Button1", "button"),
        NewField::Image => ("Image1", "image field"),
        NewField::Signature => ("Signature1", "place to sign"),
    }
}

impl FormState {
    pub(crate) fn setup_at(&self, at: Spot) -> Option<&Setup> {
        self.setups.iter().find(|(s, _)| *s == at).map(|(_, s)| s)
    }

    pub(crate) fn rect_at(&self, at: Spot) -> Option<[f32; 4]> {
        self.fields.iter().flat_map(|f| &f.widgets).find(|w| (w.page, w.order) == at).map(|w| w.rect)
    }

    /// The field on top at a point, one that is picked first.
    fn built_under(&self, page: usize, at: AppPoint) -> Option<Spot> {
        let (x, y) = (at.x as f32, at.y as f32);
        let picked = self.building.as_ref().map(|b| b.picked.as_slice()).unwrap_or_default();
        let all = self.fields.iter().flat_map(|f| &f.widgets).filter(|w| w.page == page);
        all.filter(|w| {
            // A little more than its own box, for a small one.
            let [l, t, r, b] = w.rect;
            x >= l - 2.0 && x <= r + 2.0 && y >= t - 2.0 && y <= b + 2.0
        })
        .map(|w| (w.page, w.order))
        .max_by_key(|at| (picked.contains(at), at.1))
    }

    /// The form has been read again: what was picked is found in it.
    pub(crate) fn repick(&mut self) {
        let Some(mut b) = self.building.take() else { return };
        if let Some((pages, open)) = b.awaited.take() {
            b.picked = Vec::new();
            for (page, many) in pages {
                let mut there: Vec<Spot> = self.setups.iter().map(|(at, _)| *at).filter(|at| at.0 == page).collect();
                there.sort_unstable();
                let new = there.split_off(there.len().saturating_sub(many));
                // The last page only: those picked are all on one.
                b.picked = new;
            }
            if open {
                b.settings = b.picked.first().and_then(|at| Settings::of(self, *at));
            }
        }
        b.picked.retain(|at| self.setup_at(*at).is_some());
        // Undone, or changed some other way: the window shows what is.
        if let Some(s) = &b.settings {
            let same = self.setup_at(s.at) == Some(&s.was) && self.rect_at(s.at) == Some(s.stood);
            if !same {
                b.settings = Settings::of(self, s.at).filter(|s| b.picked.contains(&s.at));
            }
        }
        self.building = Some(b);
    }
}

impl PagifyApp {
    pub(crate) fn building(&self) -> Option<&Building> {
        self.tab().panels.form.building.as_deref()
    }

    pub(crate) fn building_mut(&mut self) -> Option<&mut Building> {
        self.tab_mut().panels.form.building.as_deref_mut()
    }

    /// Whether a ribbon button of this command is the one in hand.
    pub(crate) fn building_is(&self, command: &str) -> bool {
        self.building().is_some_and(|b| match b.tool {
            Some(tool) => tool.verb() == command,
            None => command == "editfields",
        })
    }

    /// Turn to working on the fields, with a kind of field in hand or none.
    pub(crate) fn build_fields(&mut self, tool: Option<NewField>) {
        if self.tab().doc.is_none() {
            return self.say_error("nothing open.");
        }
        if self.building_is(tool.map_or("editfields", NewField::verb)) {
            self.leave_settings();
            self.tab_mut().panels.form.building = None;
            return self.say_info("done with the fields. Click one to fill it in.");
        }
        if self.tab().doc.as_ref().is_some_and(|d| d.session.signature_count() > 0) {
            return self.say_error("this document is signed, and changing its fields would break the signature.");
        }
        self.leave_field();
        self.put_down_page_editors("worked on the fields");
        let tab = self.tab_mut();
        (tab.tool, tab.tool_state.object_tool, tab.pointer) = (None, None, Default::default());
        let selection = &mut tab.selection;
        (selection.selected, selection.text_selection, selection.comment_selected) = (None, None, None);
        (selection.signature_selected, selection.placed_image_selected) = (None, None);
        selection.group.clear();
        let state = &mut tab.panels.form;
        state.entry = None;
        let b = state.building.get_or_insert_default();
        (b.tool, b.drag, b.grab) = (tool, None, None);
        match tool {
            Some(tool) => {
                b.picked.clear();
                b.settings = None;
                self.say_info(format!("drag a box for the {}, or click where it goes. Escape puts the tool down.", called(tool).1));
            }
            None => self.say_info("click a field to pick it, drag it to move it, double-click it for its settings. Right-click has more. Escape when you are done."),
        }
    }

    /// Something else was taken up: the fields are for filling in again.
    pub(crate) fn settle_building(&mut self) {
        let tab = self.tab();
        let other = tab.tool.is_some() || tab.tool_state.object_tool.is_some() || self.clipboard_state.paste_ghost.is_some();
        if other && tab.panels.form.building.is_some() {
            self.tab_mut().panels.form.building = None;
        }
    }

    /// Escape, one step at a time. `false` when there is nothing here to stop.
    pub(crate) fn building_escape(&mut self) -> bool {
        let state = &mut self.tab_mut().panels.form;
        let Some(b) = state.building.as_deref_mut() else { return false };
        if b.copies.take().is_some() || b.drag.take().is_some() || b.grab.take().is_some() {
            self.tab_mut().selection.nudge_at = None;
        } else if b.settings.take().is_some() {
            self.say_info("the settings were closed.");
        } else if b.tool.take().is_some() {
            self.say_info("click a field to pick it, or press Escape again when you are done.");
        } else if !b.picked.is_empty() {
            b.picked.clear();
        } else {
            state.building = None;
            self.say_info("done with the fields. Click one to fill it in.");
        }
        true
    }

    /// Do this to the form, as one step to undo. `false` when it was refused, and said.
    pub(crate) fn rebuild(&mut self, edits: Vec<FormEdit>) -> bool {
        match self.try_build(edits) {
            Ok(()) => true,
            Err(e) => {
                self.say_error(e);
                false
            }
        }
    }

    pub(crate) fn try_build(&mut self, edits: Vec<FormEdit>) -> Result<(), String> {
        let mut words = String::new();
        let mut totals = false;
        for edit in &edits {
            if let FormEdit::Add { setup, .. } | FormEdit::Set { setup, .. } = edit {
                words.push_str(&setup.label);
                words.extend(setup.start.iter().map(String::as_str));
                words.extend(setup.choices.iter().map(|(_, shown)| shown.as_str()));
                totals |= setup.total.is_some();
            }
            totals |= matches!(edit, FormEdit::Totals { .. });
        }
        let faces = self.faces_for(&words);
        let mut commands: Vec<Command> =
            edits.into_iter().map(|edit| Command::EditForm { edit: Box::new(edit), faces: faces.clone() }).collect();
        if totals {
            commands.push(Command::FillForm { values: Vec::new(), faces });
        }
        let command = if commands.len() == 1 { commands.remove(0) } else { Command::Batch { commands } };
        let doc = self.tab_mut().doc.as_mut().ok_or("nothing open.")?;
        doc.session.execute(command).map_err(|e| e.to_string())?;
        doc.rendered_is_stale();
        Ok(())
    }

    /// Put fields on, to be picked once they are there.
    pub(crate) fn put_on(&mut self, edits: Vec<FormEdit>, open: bool) -> bool {
        let mut pages: Vec<(usize, usize)> = Vec::new();
        for (page, _) in edits.iter().filter_map(|e| if let FormEdit::Add { places, .. } = e { Some(places) } else { None }).flatten() {
            match pages.iter_mut().find(|(p, _)| p == page) {
                Some((_, many)) => *many += 1,
                None => pages.push((*page, 1)),
            }
        }
        // The page being looked at last, which is the one whose fields stay picked.
        let here = self.tab().view_state.page;
        pages.sort_by_key(|(p, _)| *p == here);
        let done = self.rebuild(edits);
        if let Some(b) = self.building_mut().filter(|_| done) {
            b.settings = None;
            b.awaited = Some((pages, open));
        }
        done
    }

    fn page_size(&self, page: usize) -> (f32, f32) {
        self.tab().doc.as_ref().and_then(|d| d.strip.size_of(page)).unwrap_or((612.0, 792.0))
    }

    pub(crate) fn name_taken(&self) -> impl Fn(&str) -> bool + '_ {
        let fields = &self.tab().panels.form.fields;
        move |name: &str| {
            let inside = format!("{name}.");
            fields.iter().any(|f| f.name == name || f.name.starts_with(&inside))
        }
    }

    fn put_field(&mut self, tool: NewField, page: usize, drawn: [f32; 4], at: AppPoint) {
        let state = &self.tab().panels.form;
        // One more of the group made last.
        let group = state.fields.iter().filter(|f| f.kind == FieldKind::Radio).flat_map(|f| f.widgets.iter().map(move |w| ((w.page == page, w.order), f)));
        let group = group.max_by_key(|(at, _)| *at).map(|(_, f)| f.name.clone()).filter(|_| tool == NewField::Radio);
        let group = group.and_then(|g| state.setups.iter().rev().find(|(_, s)| s.name == g).map(|(_, s)| s.clone()));
        let name = next_name(called(tool).0, &self.name_taken());
        let (mut setup, (w, h)) = fresh(tool, &name);
        if let Some(group) = group {
            setup = group;
        }
        let [l, t, r, b] = drawn;
        let rect = if r - l < 5.0 || b - t < 5.0 {
            let (x, y) = (at.x as f32, at.y as f32);
            // A small one goes round the pointer; a long one starts at it.
            if w < 30.0 { [x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0] } else { [x, y - h / 2.0, x + w, y + h / 2.0] }
        } else {
            drawn
        };
        let rect = kept_on(rect, self.page_size(page));
        let keep = self.prefs_state.view.keep_field_tool;
        if self.put_on(vec![FormEdit::Add { setup, places: vec![(page, rect)] }], !keep) {
            if let Some(b) = self.building_mut().filter(|_| !keep) {
                b.tool = None;
            }
        }
    }

    /// The pointer while the fields are worked on. `true` when the gesture is theirs.
    pub(crate) fn interact_building(&mut self, ui: &mut egui::Ui, response: &egui::Response, page: usize, at: AppPoint, pressed: AppPoint, view: PageView) -> bool {
        let Some(b) = self.building() else { return false };
        // Being read again after a change: a moment.
        if !self.tab().panels.form.is_now(self.undo_generation()) {
            return true;
        }
        let (tool, shift) = (b.tool, ui.input(|i| i.modifiers.shift));
        if response.clicked() || response.drag_started() {
            ui.memory_mut(|m| if let Some(id) = m.focused() { m.surrender_focus(id) });
        }
        let begun = response.drag_started_by(egui::PointerButton::Primary);
        if (response.clicked() || begun) && tool.is_some() && !self.leave_settings() {
            return true;
        }
        if let Some(tool) = tool {
            ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Crosshair);
            if response.clicked() {
                self.put_field(tool, page, between(at, at), at);
            } else if begun {
                self.set_drag(Some(Drag { page, from: pressed, to: at }));
            }
        } else {
            let handle = self.field_handle_at(page, if begun { pressed } else { at }, view);
            let under = self.tab().panels.form.built_under(page, if begun { pressed } else { at });
            if let Some(handle) = handle {
                ui.output_mut(|o| o.cursor_icon = handle.cursor());
            } else if under.is_some() {
                ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Grab);
            }
            if handle.is_some() && begun {
                if self.leave_settings() {
                    self.set_grab(Some(Grab { handle, from: pressed, by: (0.0, 0.0) }));
                }
            } else if response.clicked() || begun {
                let picked = self.building().is_some_and(|b| under.is_some_and(|u| b.picked.contains(&u)));
                if !(begun && picked) && !self.pick_field(under, page, shift) {
                    return true;
                }
                if response.double_clicked() || response.triple_clicked() {
                    self.open_settings();
                }
                if begun {
                    match under {
                        Some(_) if self.leave_settings() => self.set_grab(Some(Grab { handle: None, from: pressed, by: (0.0, 0.0) })),
                        Some(_) => {}
                        None => self.set_drag(Some(Drag { page, from: pressed, to: at })),
                    }
                }
            }
        }

        if response.dragged() || response.drag_stopped() {
            if let Some(b) = self.building_mut() {
                if let Some(d) = b.drag.as_mut().filter(|d| d.page == page) {
                    d.to = at;
                }
                if let Some(grab) = &mut b.grab {
                    grab.by = Self::dragged_by(grab, at, shift);
                }
            }
        }
        if response.drag_stopped() {
            if let Some(d) = self.building_mut().and_then(|b| b.drag.take()) {
                let drawn = between(d.from, d.to);
                match tool {
                    Some(tool) => self.put_field(tool, d.page, drawn, d.from),
                    None => self.pick_inside(d.page, drawn, shift),
                }
            }
            self.finish_fields_grab();
        }
        true
    }

    fn set_drag(&mut self, drag: Option<Drag>) {
        if let Some(b) = self.building_mut() {
            b.drag = drag;
        }
    }

    fn set_grab(&mut self, grab: Option<Grab>) {
        if let Some(b) = self.building_mut() {
            b.grab = grab;
        }
    }

    /// Pick a field, or with Shift one more or one less. `false` when the settings of
    /// the one before stay open.
    fn pick_field(&mut self, under: Option<Spot>, page: usize, shift: bool) -> bool {
        let was_open = self.building().is_some_and(|b| b.settings.is_some());
        if !self.leave_settings() {
            return false;
        }
        let Some(b) = self.building_mut() else { return true };
        match under {
            Some(at) if shift && b.picked.contains(&at) => b.picked.retain(|p| *p != at),
            Some(at) if shift && b.picked.first().is_none_or(|p| p.0 == page) => b.picked.push(at),
            Some(at) => b.picked = vec![at],
            None if !shift => b.picked.clear(),
            None => {}
        }
        // An open window goes on to the next field.
        if was_open && !shift && under.is_some() {
            self.open_settings();
        }
        true
    }

    fn pick_inside(&mut self, page: usize, [l, t, r, b]: [f32; 4], add: bool) {
        let state = &mut self.tab_mut().panels.form;
        let touched = |w: &&pdf_core::pdf::form::Widget| w.page == page && w.rect[0] < r && w.rect[2] > l && w.rect[1] < b && w.rect[3] > t;
        let found: Vec<Spot> = state.fields.iter().flat_map(|f| &f.widgets).filter(touched).map(|w| (w.page, w.order)).collect();
        let Some(b) = state.building.as_deref_mut() else { return };
        if !add || b.picked.first().is_some_and(|p| p.0 != page) {
            b.picked.clear();
        }
        for at in found {
            if !b.picked.contains(&at) {
                b.picked.push(at);
            }
        }
    }

    pub(crate) fn open_settings(&mut self) {
        let state = &mut self.tab_mut().panels.form;
        let Some(&at) = state.building.as_ref().and_then(|b| b.picked.first()) else { return };
        let settings = Settings::of(state, at);
        if let Some(b) = state.building.as_deref_mut() {
            b.picked.truncate(1);
            b.settings = settings;
        }
    }

    /// The handle of the one field picked, at a point.
    fn field_handle_at(&self, page: usize, at: AppPoint, view: PageView) -> Option<Handle> {
        let [one] = self.building()?.picked[..] else { return None };
        let r = as_rect(self.tab().panels.form.rect_at(one).filter(|_| one.0 == page)?);
        let near = 6.0 / view.scale.max(0.01);
        let off = |h: &Handle| {
            let (x, y) = h.at(&r);
            (x - at.x as f32).abs().max((y - at.y as f32).abs())
        };
        // Of a box as small as its handles, the corners.
        let small = (r.right - r.left).min(r.bottom - r.top) < near * 4.0;
        let corner = |h: &Handle| matches!(h, Handle::TopLeft | Handle::TopRight | Handle::BottomLeft | Handle::BottomRight);
        let inside = at.x as f32 > r.left + near * 0.4 && (at.x as f32) < r.right - near * 0.4 && at.y as f32 > r.top + near * 0.4 && (at.y as f32) < r.bottom - near * 0.4;
        let any = Handle::ALL.into_iter().filter(|h| !small || corner(h)).filter(|h| off(h) <= near);
        any.min_by(|a, b| off(a).total_cmp(&off(b))).filter(|_| !(small && inside))
    }

    /// Where each of those picked is with the drag so far.
    fn carried_fields(&self) -> Vec<(Spot, [f32; 4])> {
        let state = &self.tab().panels.form;
        let Some(b) = &state.building else { return Vec::new() };
        let boxes: Vec<(Spot, [f32; 4])> = b.picked.iter().filter_map(|at| Some((*at, state.rect_at(*at)?))).collect();
        let Some(grab) = &b.grab else { return boxes };
        let Some(page) = boxes.first().map(|((p, _), _)| *p) else { return boxes };
        let (w, h) = self.page_size(page);
        if let (Some(handle), [(at, r)]) = (grab.handle, &boxes[..]) {
            let r = handle.resized_rect(&as_rect(*r), grab.by, false);
            let (left, top) = (r.left.max(0.0), r.top.max(0.0));
            return vec![(*at, [left, top, r.right.clamp(left + 4.0, w.max(left + 4.0)), r.bottom.clamp(top + 4.0, h.max(top + 4.0))])];
        }
        // All of them by the same, and none off the page.
        let edge = |n: usize, far: bool| boxes.iter().map(|(_, r)| r[n]).fold(if far { f32::MIN } else { f32::MAX }, if far { f32::max } else { f32::min });
        let x = grab.by.0.min(w - edge(2, true)).max(-edge(0, false));
        let y = grab.by.1.min(h - edge(3, true)).max(-edge(1, false));
        boxes.into_iter().map(|(at, r)| (at, [r[0] + x, r[1] + y, r[2] + x, r[3] + y])).collect()
    }

    pub(crate) fn finish_fields_grab(&mut self) {
        let places = self.carried_fields();
        let Some(grab) = self.building_mut().and_then(|b| b.grab.take()) else { return };
        if grab.by.0.abs() >= 0.3 || grab.by.1.abs() >= 0.3 {
            self.place_fields_at(places);
        }
    }

    pub(crate) fn place_fields_at(&mut self, places: Vec<(Spot, [f32; 4])>) -> bool {
        if places.is_empty() || !self.rebuild(vec![FormEdit::Place { places: places.clone() }]) {
            return false;
        }
        // Seen there at once; the form is read again behind it.
        let now = self.undo_generation();
        self.tab_mut().panels.form.moved(&places, now);
        true
    }

    fn arrange_fields(&mut self, how: Arrange) {
        let (spots, boxes): (Vec<Spot>, Vec<[f32; 4]>) = self.carried_fields().into_iter().unzip();
        self.place_fields_at(spots.into_iter().zip(arranged(how, &boxes)).collect());
    }

    pub(crate) fn remove_fields(&mut self) {
        let Some(b) = self.building_mut().filter(|b| !b.picked.is_empty()) else { return };
        (b.settings, b.grab) = (None, None);
        let spots = std::mem::take(&mut b.picked);
        let many = spots.len();
        if self.rebuild(vec![FormEdit::Remove { spots }]) {
            self.say_info(if many == 1 { "the field was taken off. `undo` puts it back.".into() } else { format!("{many} fields were taken off. `undo` puts them back.") });
        }
    }

    fn copy_fields(&mut self) -> bool {
        let state = &self.tab().panels.form;
        let copied: Vec<(Setup, [f32; 4])> =
            self.carried_fields().into_iter().filter_map(|(at, r)| Some((state.setup_at(at)?.clone(), r))).collect();
        if copied.is_empty() {
            return false;
        }
        let from = self.building().and_then(|b| b.picked.first()).map_or(0, |p| p.0);
        self.say_info(if copied.len() == 1 { "field copied.".into() } else { format!("{} fields copied.", copied.len()) });
        self.clipboard_state.fields = Some((from, copied));
        self.clipboard_state.clipboard_mirror_wanted = true;
        true
    }

    /// Those copied, on the page looked at: under names of their own, except that a
    /// radio button joins its group.
    pub(crate) fn paste_fields(&mut self, onto: Option<(usize, AppPoint)>) {
        let Some((from, copied)) = self.clipboard_state.fields.clone() else { return };
        let page = onto.map_or(self.tab().view_state.page, |(p, _)| p);
        let [l, t] = [0, 1].map(|n| copied.iter().map(|(_, r)| r[n]).fold(f32::MAX, f32::min));
        let (x, y) = match onto {
            Some((_, at)) => (at.x as f32 - l, at.y as f32 - t),
            None if from == page => (12.0, 12.0),
            None => (0.0, 0.0),
        };
        let size = self.page_size(page);
        let mut edits = Vec::new();
        let mut given: Vec<String> = Vec::new();
        for (mut setup, r) in copied.clone() {
            if setup.kind != FieldKind::Radio {
                let taken = self.name_taken();
                let name = next_name(setup.name.rsplit('.').next().unwrap_or("Field1"), &|n| taken(n) || given.iter().any(|g| g == n));
                drop(taken);
                given.push(name.clone());
                setup.name = name;
            }
            let rect = kept_on([r[0] + x, r[1] + y, r[2] + x, r[3] + y], size);
            edits.push(FormEdit::Add { setup, places: vec![(page, rect)] });
        }
        if self.leave_settings() && self.put_on(edits, false) {
            // The next paste goes on from this one.
            let moved = copied.into_iter().map(|(s, r)| (s, kept_on([r[0] + x, r[1] + y, r[2] + x, r[3] + y], size))).collect();
            self.clipboard_state.fields = Some((page, moved));
        }
    }

    /// The keys that act on the fields picked, taken before anything else sees them.
    pub(crate) fn building_keys(&mut self, keys: &mut Keys, copying: bool, document: bool) {
        let Some(b) = self.building() else { return };
        let some = !b.picked.is_empty();
        if copying && (keys.copy || keys.cut) && some {
            let cut = keys.cut;
            (keys.copy, keys.cut) = (false, false);
            if self.copy_fields() && cut {
                self.remove_fields();
            }
        }
        if copying && (keys.paste || keys.paste_in_place) && self.clipboard_state.fields.is_some() {
            (keys.paste, keys.paste_in_place) = (false, false);
            self.paste_fields(None);
        }
        if document && keys.delete && some {
            keys.delete = false;
            self.remove_fields();
        }
        if document && keys.enter && some && self.building().is_some_and(|b| b.settings.is_none()) {
            keys.enter = false;
            self.open_settings();
        }
    }

    /// The menu of a right click while the fields are worked on.
    pub(crate) fn building_menu(&mut self, response: &egui::Response, page: usize, view: PageView) {
        if response.secondary_clicked() {
            if let Some(at) = response.interact_pointer_pos().map(|p| view.to_page(p)) {
                self.tab_mut().selection.right_clicked_at = Some((page, at));
                let under = self.tab().panels.form.built_under(page, at);
                if self.building().is_some_and(|b| !under.is_some_and(|u| b.picked.contains(&u))) {
                    self.pick_field(under, page, false);
                }
            }
        }
        let (many, copied) = (self.building().map_or(0, |b| b.picked.len()), self.clipboard_state.fields.is_some());
        response.context_menu(|ui| {
            let mut chosen = false;
            let mut item = |ui: &mut egui::Ui, on: bool, label: &str| {
                let pressed = ui.add_enabled(on, egui::Button::new(label)).clicked();
                chosen |= pressed;
                pressed
            };
            if item(ui, many == 1, "Field settings\u{2026}") {
                self.open_settings();
            }
            ui.separator();
            if item(ui, many > 0, "Copy") {
                self.copy_fields();
            }
            if item(ui, copied, "Paste here") {
                let at = self.tab().selection.right_clicked_at;
                self.paste_fields(at);
            }
            if item(ui, many > 0, "Remove") {
                self.remove_fields();
            }
            ui.separator();
            if item(ui, many == 1, "Copy into rows and columns\u{2026}") {
                self.ask_copies(Copies::Grid { across: 1, down: 5, beside: 4.0, below: 3.0 });
            }
            if item(ui, many > 0, "Repeat on other pages\u{2026}") {
                self.ask_copies(Copies::Pages("all".into()));
            }
            if many > 1 {
                ui.separator();
                for (how, label) in Arrange::ALL {
                    let needs = if matches!(how, Arrange::SpreadAcross | Arrange::SpreadDown) { 3 } else { 2 };
                    if many >= needs && item(ui, true, label) {
                        self.arrange_fields(how);
                    }
                }
            }
            ui.separator();
            if item(ui, true, "Tab goes line by line on this page") && self.leave_settings() && self.rebuild(vec![FormEdit::InOrder { page }]) {
                if let Some(b) = self.building_mut() {
                    b.picked.clear();
                }
                self.say_info("Tab now goes from left to right and down this page.");
            }
            if item(ui, true, "Done with the fields") && self.leave_settings() {
                self.tab_mut().panels.form.building = None;
            }
            if chosen {
                ui.close();
            }
        });
    }

    fn ask_copies(&mut self, copies: Copies) {
        if self.leave_settings() {
            if let Some(b) = self.building_mut() {
                b.copies = Some(copies);
            }
        }
    }

    /// The window that repeats a field.
    pub(crate) fn draw_copies_window(&mut self, ctx: &egui::Context) {
        let Some(mut copies) = self.building_mut().and_then(|b| b.copies.take()) else { return };
        let (mut go, mut cancel) = (false, false);
        let title = if matches!(copies, Copies::Pages(_)) { "Repeat on other pages" } else { "Copy into rows and columns" };
        egui::Modal::new(self.panel_id("field-copies")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading(title);
            ui.add_space(8.0);
            match &mut copies {
                Copies::Grid { across, down, beside, below } => {
                    egui::Grid::new("field-grid").num_columns(2).show(ui, |ui| {
                        for (label, many) in [("Columns:", across), ("Rows:", down)] {
                            let label = ui.label(label);
                            ui.add(egui::DragValue::new(many).range(1..=50)).labelled_by(label.id);
                            ui.end_row();
                        }
                        for (label, room) in [("Between columns:", beside), ("Between rows:", below)] {
                            let label = ui.label(label);
                            ui.add(egui::DragValue::new(room).range(0.0..=200.0).speed(0.2).max_decimals(1).suffix(" mm")).labelled_by(label.id);
                            ui.end_row();
                        }
                    });
                    ui.weak("The field picked is the first. Each copy gets a name of its own.");
                }
                Copies::Pages(pages) => {
                    ui.horizontal(|ui| {
                        let label = ui.label("Pages:");
                        let field = ui.add(egui::TextEdit::singleline(pages).desired_width(180.0)).labelled_by(label.id);
                        go = crate::enter_applies(ui, &field);
                    });
                    ui.weak("Such as 2-5, 8 or all. It is one field shown on each of them: what is filled in on one page shows on every other.");
                }
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                go |= ui.button("Copy").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        if go && self.make_copies(&copies) {
            return;
        }
        if let Some(b) = self.building_mut() {
            b.copies = Some(copies);
        }
    }

    pub(crate) fn make_copies(&mut self, copies: &Copies) -> bool {
        let state = &self.tab().panels.form;
        let picked: Vec<(Setup, usize, [f32; 4])> =
            self.carried_fields().into_iter().filter_map(|(at, r)| Some((state.setup_at(at)?.clone(), at.0, r))).collect();
        let Some((first, page, r)) = picked.first().cloned() else { return true };
        let mut edits = Vec::new();
        match copies {
            Copies::Grid { across, down, beside, below } => {
                let (w, h) = (r[2] - r[0] + beside * MM, r[3] - r[1] + below * MM);
                let (wide, high) = self.page_size(page);
                let mut given: Vec<String> = Vec::new();
                for (row, column) in (0..*down).flat_map(|row| (0..*across).map(move |column| (row, column))).skip(1) {
                    let (x, y) = (column as f32 * w, row as f32 * h);
                    let rect = [r[0] + x, r[1] + y, r[2] + x, r[3] + y];
                    if rect[2] > wide + 0.5 || rect[3] > high + 0.5 {
                        self.say_error("that many do not fit on the page.");
                        return false;
                    }
                    let mut setup = first.clone();
                    if setup.kind != FieldKind::Radio {
                        let taken = self.name_taken();
                        let name = next_name(setup.name.rsplit('.').next().unwrap_or("Field1"), &|n| taken(n) || given.iter().any(|g| g == n));
                        drop(taken);
                        given.push(name.clone());
                        setup.name = name;
                    }
                    edits.push(FormEdit::Add { setup, places: vec![(page, rect)] });
                }
            }
            Copies::Pages(pages) => {
                let count = self.tab().doc.as_ref().map_or(0, |d| d.page_count);
                let pages = match pagify_shell::organize::parse_range(pages, count) {
                    Ok(pages) => pages,
                    Err(e) => {
                        self.say_error(e);
                        return false;
                    }
                };
                for (setup, page, r) in picked {
                    let places: Vec<_> = pages.iter().filter(|p| **p != page).map(|p| (*p, kept_on(r, self.page_size(*p)))).collect();
                    if !places.is_empty() {
                        edits.push(FormEdit::Add { setup, places });
                    }
                }
            }
        }
        if edits.is_empty() {
            return true;
        }
        self.put_on(edits, false)
    }

    /// The fields as they are worked on: outlined, named, and those picked with handles.
    pub(crate) fn draw_building(&self, painter: &egui::Painter, page: usize, view: PageView) {
        let state = &self.tab().panels.form;
        let Some(b) = &state.building else { return };
        let carried = self.carried_fields();
        for f in &state.fields {
            for w in f.widgets.iter().filter(|w| w.page == page) {
                let going = carried.iter().find(|(at, _)| *at == (w.page, w.order));
                let r = shown_at(going.map_or(w.rect, |(_, r)| *r), view);
                if !painter.clip_rect().intersects(r) {
                    continue;
                }
                painter.rect_filled(r, 0.0, theme::violet().gamma_multiply(if going.is_some() { 0.22 } else { 0.10 }));
                let line = egui::Stroke::new(if going.is_some() { 2.0 } else { 1.0 }, theme::violet());
                painter.rect_stroke(r, 0.0, line, egui::StrokeKind::Outside);
                // Its name, where there is room for one.
                let font = egui::FontId::proportional(10.0);
                let says = painter.layout_no_wrap(f.name.clone(), font, egui::Color32::WHITE);
                if r.height() > 11.0 && says.size().x + 6.0 < r.width() * 0.6 || going.is_some() {
                    let at = if going.is_some() { r.left_top() - egui::vec2(0.0, says.size().y + 4.0) } else { egui::pos2(r.right() - says.size().x - 4.0, r.top()) };
                    let back = egui::Rect::from_min_size(at, says.size() + egui::vec2(4.0, 0.0));
                    painter.rect_filled(back, 2.0, theme::violet().gamma_multiply(if going.is_some() { 1.0 } else { 0.55 }));
                    painter.galley(at + egui::vec2(2.0, 0.0), says, egui::Color32::WHITE);
                }
            }
        }
        if let [(at, r)] = carried[..] {
            if at.0 == page {
                for handle in Handle::ALL {
                    let (x, y) = handle.at(&as_rect(r));
                    let spot = egui::Rect::from_center_size(view.to_screen(AppPoint { x: x.into(), y: y.into() }), egui::vec2(7.0, 7.0));
                    painter.rect_filled(spot, 1.0, egui::Color32::WHITE);
                    painter.rect_stroke(spot, 1.0, egui::Stroke::new(1.0, theme::violet()), egui::StrokeKind::Inside);
                }
            }
        }
        if let Some(d) = b.drag.filter(|d| d.page == page) {
            let r = shown_at(between(d.from, d.to), view);
            painter.rect_filled(r, 0.0, theme::violet().gamma_multiply(0.12));
            painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, theme::violet_bright()), egui::StrokeKind::Outside);
        }
    }
}
