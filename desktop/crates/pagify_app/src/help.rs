//! The Help window: a short manual, the keys, and what this program is.

use pagify_shell::verbs::{HelpPage, SHORT_NAMES};

use crate::{theme, PagifyApp};

/// What to do, by what somebody wants done. Short on purpose: each line has to
/// stay true.
const MANUAL: &[(&str, &str)] = &[
    ("Open and save", "Open a PDF from the File tab, or drop one on the window. Several can be open at once, each in its own tab. Save writes to the same file; Save As makes another one."),
    ("Move around", "Scroll to go through the pages, or use the page list at the side. Hold Ctrl and turn the wheel to zoom. The View tab shows pages in a scrolling column, one at a time or side by side, and Reflow shows a page as plain text that fits the window."),
    ("Change text", "On the Edit tab, press Edit Text and click the words. Type, then press Enter to apply. Add Text puts new words anywhere: drag a box and type in it."),
    ("Pictures and objects", "Add Images places a picture. Edit Object lets you move, resize or delete what is already on the page."),
    ("Comment", "The Comment tab has highlights, notes, text boxes, callouts, stamps and more. With no tool in hand, click a comment to select it, drag it to move it, double-click it to change its words, or press Delete to remove it."),
    ("Review", "The Review tab lists every comment beside the page. Pick one to answer it, accept or reject it, tick it off or delete it, and use the search and filters to find one."),
    ("Articles", "Add Article Box, on the Edit tab, marks where a story runs. Drag a box round each part and give the parts the same title: PDF readers that follow articles then go from one to the next, in page order."),
    ("Measure", "On the Draw tab, press Calibrate, click both ends of a length you know and type how long it is. Distance, Perimeter and Area then read in real units."),
    ("Pages", "The Organize tab inserts, deletes, moves, swaps, replaces, crops, resizes and splits pages. Select pages in the page list first and the window opens with them filled in."),
    ("Combine files", "Combine Files, on the Convert tab, joins several PDFs, or some of their pages, into one new file with a bookmark for each. Drag files onto its window to add them, and drag a row to change the order."),
    ("Page marks", "Page Marks, on the Organize tab, puts headers and footers, page numbers, watermarks, backgrounds and Bates numbers on many pages at once, and changes or removes them later. Page Labels sets what each page is called in the page list."),
    ("Turn pages into other files", "The Convert tab writes pages as pictures, a web page or plain text, and saves the pictures inside a document."),
    ("Protect", "Redact removes words for good. Lock hides them behind a passcode, and Unlock brings them back. Secure Document puts a password on the whole file."),
    ("Sign", "PagiSign places your signature as a picture. Sign & Certify, on the Protect tab, signs the file itself with an SM2 certificate, so that later changes can be noticed."),
    ("Undo", "Ctrl+Z takes back the last change, and Ctrl+Shift+Z brings it back. Escape puts down the tool in hand."),
    ("Type commands", "Every button is also a command. With no text tool in hand, just start typing: the closest tool is filled in, Enter runs it, the arrow keys choose another and Tab writes it out. Short names such as ET for Edit Text run with Enter or Space; Keyboard Shortcuts lists them."),
];

pub(crate) const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    ("Documents", &[
        ("Ctrl+O", "Open a file"),
        ("Ctrl+S", "Save"),
        ("Ctrl+P", "Print"),
        ("Ctrl+W", "Close this tab"),
        ("Ctrl+Tab", "Next tab"),
        ("Ctrl+Shift+Tab", "Previous tab"),
    ]),
    ("Typing", &[
        ("Enter", "Apply what you typed"),
        ("Shift+Enter", "Start a new line"),
        ("Escape", "Leave without applying"),
    ]),
    ("Editing", &[
        ("Ctrl+Z", "Undo"),
        ("Ctrl+Shift+Z", "Redo"),
        ("Ctrl+C", "Copy"),
        ("Ctrl+X", "Cut"),
        ("Ctrl+V", "Paste"),
        ("Ctrl+Shift+V", "Paste in the same place"),
        ("Delete", "Remove what is selected"),
        ("Arrow keys", "Nudge what is selected"),
        ("Shift+Arrow keys", "Nudge it ten times as far"),
    ]),
    ("Finding and moving around", &[
        ("Ctrl+F", "Find words"),
        ("Ctrl+Enter", "Next match"),
        ("Left and Right", "Previous and next page"),
        ("+ and -", "Zoom in and out"),
        ("Ctrl+H", "Read Mode, and back"),
        ("Ctrl+wheel", "Zoom where the pointer is"),
    ]),
    ("Drawing and measuring", &[
        ("Enter", "Finish a polyline or an area"),
        ("Shift while dragging", "Keep it straight, or keep its proportions"),
        ("Alt", "Turn snapping off while held"),
        ("Escape", "Put the tool down"),
    ]),
];

const NOTICES: &str = include_str!("../../../THIRD_PARTY_NOTICES.md");

impl PagifyApp {
    pub(crate) fn draw_help(&mut self, ctx: &egui::Context) {
        let Some(mut page) = self.ui_state.help else { return };
        let (mut close, mut check) = (false, false);
        let tall = (ctx.content_rect().height() - 180.0).clamp(160.0, 460.0);
        egui::Modal::new(egui::Id::new("help-window")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.horizontal(|ui| {
                for (which, name) in [(HelpPage::Manual, "User Manual"), (HelpPage::Shortcuts, "Keyboard Shortcuts"), (HelpPage::About, "About Pagify")] {
                    ui.selectable_value(&mut page, which, name);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().id_salt(page as u8).max_height(tall).auto_shrink([false, true]).show(ui, |ui| match page {
                HelpPage::Manual => {
                    for (title, words) in MANUAL {
                        ui.strong(*title);
                        ui.label(*words);
                        ui.add_space(8.0);
                    }
                }
                HelpPage::Shortcuts => {
                    for (group, keys) in SHORTCUTS {
                        ui.strong(*group);
                        egui::Grid::new(group).num_columns(2).min_col_width(170.0).striped(true).show(ui, |ui| {
                            for (key, does) in *keys {
                                ui.monospace(*key);
                                ui.label(*does);
                                ui.end_row();
                            }
                        });
                        ui.add_space(10.0);
                    }
                    ui.strong("Short names to type, then Enter or Space");
                    egui::Grid::new("short names").num_columns(2).min_col_width(170.0).striped(true).show(ui, |ui| {
                        for (short, command) in SHORT_NAMES {
                            ui.monospace(short.to_uppercase());
                            ui.label(crate::suggest::label_of(command));
                            ui.end_row();
                        }
                    });
                }
                HelpPage::About => {
                    ui.heading("Pagify");
                    ui.label(format!("Version {}", pagify_shell::VERSION));
                    ui.label("Read, edit, comment on, organize and protect PDF files.");
                    ui.label("Made by HSI Lighting.");
                    ui.add_space(8.0);
                    check = ui.button("Check for updates").clicked();
                    ui.add_space(8.0);
                    ui.collapsing("Work by others used in Pagify", |ui| {
                        ui.label(egui::RichText::new(NOTICES).small().color(theme::ink_dim()));
                    });
                }
            });
            ui.add_space(10.0);
            close = ui.button("Close").clicked();
        });
        close |= check || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        self.ui_state.help = (!close).then_some(page);
        if check {
            self.submit("checkupdate");
        }
    }
}
