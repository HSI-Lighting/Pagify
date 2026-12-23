//! What Sign & Certify asks: the certificate, and what the signature says of
//! itself. The certificate's password is asked for after it, like any other.

use std::path::PathBuf;

use crate::{theme, Awaiting, PagifyApp};

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SignAsk {
    pub certificate: Option<PathBuf>,
    pub reason: String,
    pub location: String,
    /// The place in the form it goes in, if it was opened from one.
    pub field: String,
    /// The signatures the document already has.
    pub signed: usize,
}

impl PagifyApp {
    pub(crate) fn open_sign_window(&mut self) {
        let Some(doc) = &self.tab().doc else { return self.say_error("nothing open.") };
        let signed = doc.session.signature_count();
        self.tab_mut().panels.sign_ask = Some(SignAsk { signed, ..Default::default() });
    }

    /// On to the password, with what was filled in kept for the signature.
    pub(crate) fn sign_with_window(&mut self, ask: &SignAsk) {
        let Some(path) = ask.certificate.clone() else { return };
        let secure = &mut self.tab_mut().secure_state;
        secure.sign_reason = pdf_core::pdf::sign::Reason {
            name: String::new(),
            reason: ask.reason.trim().into(),
            location: ask.location.trim().into(),
            field: ask.field.clone(),
            faces: Vec::new(),
        };
        secure.password_problem = None;
        secure.password_field_focused = false;
        secure.awaiting_password = Some(Awaiting::Certificate(path));
    }

    pub(crate) fn draw_sign_window(&mut self, ctx: &egui::Context) {
        let Some(mut ask) = self.tab_mut().panels.sign_ask.take() else { return };
        let (mut go, mut cancel, mut choose) = (false, false, false);
        egui::Modal::new(self.panel_id("sign-window")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Sign & Certify");
            ui.add_space(8.0);
            ui.label(match ask.signed {
                0 => "This document is not signed yet.".to_string(),
                1 => "This document has 1 signature.".to_string(),
                n => format!("This document has {n} signatures."),
            });
            if ask.signed > 0 {
                ui.colored_label(theme::danger(), "Signing again rewrites the file, and the signature on it now will no longer check.");
            }
            if !ask.field.is_empty() {
                ui.label(format!("The signature goes in the field \u{201C}{}\u{201D}.", ask.field));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                choose = ui.button("Choose certificate\u{2026}").clicked();
                if let Some(path) = &ask.certificate {
                    ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                }
            });
            ui.weak("A .p12 or .pfx file with an SM2 key, the kind Pagify signs with. Other keys are refused.");
            ui.add_space(8.0);
            egui::Grid::new("sign-about").num_columns(2).show(ui, |ui| {
                for (name, value) in [("Reason:", &mut ask.reason), ("Place:", &mut ask.location)] {
                    let label = ui.label(name);
                    ui.add(egui::TextEdit::singleline(value).desired_width(280.0).hint_text("optional")).labelled_by(label.id);
                    ui.end_row();
                }
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                go = ui.add_enabled(ask.certificate.is_some(), egui::Button::new("Continue\u{2026}")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return self.say_info("nothing was signed.");
        }
        if go {
            return self.sign_with_window(&ask);
        }
        if choose {
            let picked = rfd::FileDialog::new().set_title("Certificate to sign with").add_filter("Certificate", &["p12", "pfx"]).pick_file();
            ask.certificate = picked.or(ask.certificate);
        }
        self.tab_mut().panels.sign_ask = Some(ask);
    }
}
