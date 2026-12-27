//! Support strengths: the Light, Medium and Heavy buttons, and the person's own beside them,
//! which can be saved, renamed, deleted, and passed on as files.

use super::dialogs::Pick;
use super::theme::{button, dialog, Answer};
use super::{App, ToastKind};
use crate::i18n::tr;
use crate::profiles::{SupportPreset, SupportStrength};
use craft_dialogs::FileDialog;
use craft_ui::sections::DialogRole;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};

/// What the small strength window is asking.
#[derive(Clone, Debug, PartialEq)]
pub enum StrengthAsk {
    New { name: String },
    Rename { index: usize, name: String },
    Delete { index: usize },
}

impl App {
    /// The strength buttons and the menu for the person's own. `dim` is the colour of the row's
    /// name, which differs on the dark 3D view.
    pub(super) fn strength_row(&mut self, ui: &mut egui::Ui, dim: Color32) {
        let own = self.cat.support_strengths.iter().position(|s| s.matches(&self.resin_process));
        let ready = if own.is_none() { SupportPreset::matching(&self.resin_process) } else { None };
        if let Some(i) = own {
            self.strength_used = Some(self.cat.support_strengths[i].name.clone());
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr("Strength")).small().color(dim));
            for k in SupportPreset::ALL {
                if ui.selectable_label(ready == Some(k), k.label()).on_hover_text(k.hint()).clicked() {
                    k.apply(&mut self.resin_process);
                    self.strength_used = None;
                }
            }
            for (i, s) in self.cat.support_strengths.iter().enumerate() {
                if ui.selectable_label(own == Some(i), &s.name).clicked() {
                    s.apply(&mut self.resin_process);
                    self.strength_used = Some(s.name.clone());
                }
            }
            ui.menu_button("…", |ui| self.strength_menu(ui, own)).response.on_hover_text(tr("Save, share and change strengths of your own"));
        });
    }

    fn strength_menu(&mut self, ui: &mut egui::Ui, matching: Option<usize>) {
        if ui.button(tr("Save as a new strength…")).clicked() {
            self.strength_ask = Some(StrengthAsk::New { name: String::new() });
        }
        // The rest is about the strength in use, also after a setting of it was changed.
        let used = matching.or_else(|| self.strength_used.as_ref().and_then(|n| self.cat.support_strengths.iter().position(|s| s.name == *n)));
        if let Some((index, s)) = used.and_then(|i| self.cat.support_strengths.get(i).cloned().map(|s| (i, s))) {
            let named = |text: &str| text.replace("{name}", &s.name);
            if matching.is_none() && ui.button(named(tr("Save the changes to {name}"))).clicked() {
                // Settings only a newer version knows stay in it.
                self.cat.support_strengths[index].settings.extend(SupportStrength::of("", &self.resin_process).settings);
                self.save_strengths(ui.ctx());
            }
            if ui.button(named(tr("Rename {name}…"))).clicked() {
                self.strength_ask = Some(StrengthAsk::Rename { index, name: s.name.clone() });
            }
            if ui.button(named(tr("Export {name}…"))).clicked() {
                let file = format!("{}.json", super::dialogs::file_stem(&s.name));
                self.dialogs.ask(FileDialog::save().filter("JSON", &["json"]).file_name(file), Pick::SaveStrength(s.name.clone()));
            }
            if ui.button(named(tr("Delete {name}…"))).clicked() {
                self.strength_ask = Some(StrengthAsk::Delete { index });
            }
        }
        if ui.button(tr("Import a strength…")).clicked() {
            self.dialogs.ask(FileDialog::open().filter("JSON", &["json"]), Pick::ImportStrength);
        }
    }

    fn save_strengths(&mut self, ctx: &egui::Context) {
        if let Err(e) = self.cat.save_custom() {
            self.toast(ctx, ToastKind::Bad, tr("The strengths couldn't be saved: {why}").replace("{why}", &e));
        }
    }

    pub(super) fn export_strength_to(&mut self, ctx: &egui::Context, name: &str, path: &Path) {
        let Some(s) = self.cat.support_strengths.iter().find(|s| s.name == name) else { return };
        let saved = s.to_file().and_then(|text| crate::save::write(path, text.as_bytes()));
        match saved {
            Ok(()) => self.toast(ctx, ToastKind::Good, tr("Saved.")),
            Err(e) => self.toast(ctx, ToastKind::Bad, tr("The strengths couldn't be saved: {why}").replace("{why}", &e)),
        }
    }

    /// Adds a strength from a file and uses it. One of the same name is never written over.
    pub(super) fn import_strength_from(&mut self, ctx: &egui::Context, path: &PathBuf) {
        // A strength is a page of text; a file far larger is something else.
        let small = std::fs::metadata(path).is_ok_and(|m| m.len() < 1_000_000);
        let read = if small { std::fs::read_to_string(path).map_err(|e| e.to_string()) } else { Err(tr("This is not a support strength file.").to_string()) };
        match read.and_then(|text| SupportStrength::from_file(&text)) {
            Ok(mut s) => {
                s.name = self.cat.free_strength_name(&s.name, None);
                s.apply(&mut self.resin_process);
                self.strength_used = Some(s.name.clone());
                self.toast(ctx, ToastKind::Good, tr("Added the strength {name}.").replace("{name}", &s.name));
                self.cat.support_strengths.push(s);
                self.save_strengths(ctx);
            }
            Err(e) => self.toast(ctx, ToastKind::Bad, tr(&e).to_string()),
        }
    }

    /// The window that asks for a strength's name, or whether to delete it.
    pub fn strength_window(&mut self, ui: &mut egui::Ui) {
        let Some(mut ask) = self.strength_ask.clone() else { return };
        let mut open = true;
        let (title, action, ready) = match &ask {
            StrengthAsk::New { name } => ("New strength", "Save", !name.trim().is_empty()),
            StrengthAsk::Rename { name, .. } => ("Rename strength", "Rename", !name.trim().is_empty()),
            StrengthAsk::Delete { .. } => ("Delete strength", "Delete", true),
        };
        let doomed = match &ask {
            StrengthAsk::Delete { index } => self.cat.support_strengths.get(*index).map(|s| s.name.clone()).unwrap_or_default(),
            _ => String::new(),
        };
        let answer = dialog(ui, title, &mut open, 360.0, vec![button(action, DialogRole::Accept, ready)], |ui| match &mut ask {
            StrengthAsk::New { name } => {
                ui.label(tr("Keeps the support settings as they are now: placing, tips, pillars, feet and bracing. The raft and the lift are not part of it."));
                ui.add(egui::TextEdit::singleline(name).hint_text(tr("Name")).desired_width(f32::INFINITY));
            }
            StrengthAsk::Rename { name, .. } => {
                ui.add(egui::TextEdit::singleline(name).hint_text(tr("Name")).desired_width(f32::INFINITY));
            }
            StrengthAsk::Delete { .. } => {
                ui.label(tr("Delete the strength {name}? Supports already placed stay as they are.").replace("{name}", &doomed));
            }
        });
        if answer == Answer::Picked(0) {
            self.answer_strength(&ask);
            self.save_strengths(&ui.ctx().clone());
            open = false;
        }
        self.strength_ask = open.then_some(ask);
    }

    fn answer_strength(&mut self, ask: &StrengthAsk) {
        match ask {
            StrengthAsk::New { name } => {
                let name = self.cat.free_strength_name(name, None);
                self.cat.support_strengths.push(SupportStrength::of(name.clone(), &self.resin_process));
                self.strength_used = Some(name);
            }
            StrengthAsk::Rename { index, name } => {
                let name = self.cat.free_strength_name(name, Some(*index));
                if let Some(s) = self.cat.support_strengths.get_mut(*index) {
                    s.name = name.clone();
                    self.strength_used = Some(name);
                }
            }
            StrengthAsk::Delete { index } => {
                if *index < self.cat.support_strengths.len() {
                    self.cat.support_strengths.remove(*index);
                }
                self.strength_used = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_strengths_are_made_renamed_and_deleted_without_taking_a_name_twice() {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, super::super::StartOptions { empty: true, no_session: true, ..Default::default() });
        app.cat.support_strengths.clear();
        app.resin_process.brace_gap = 3.5;
        app.answer_strength(&StrengthAsk::New { name: " Minis ".into() });
        app.answer_strength(&StrengthAsk::New { name: "minis".into() });
        app.answer_strength(&StrengthAsk::New { name: "Heavy".into() });
        let names = |a: &App| a.cat.support_strengths.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&app), ["Minis", "minis (2)", "Heavy (2)"]);
        app.answer_strength(&StrengthAsk::Rename { index: 0, name: "Minis".into() });
        assert_eq!(names(&app)[0], "Minis", "a strength may keep its own name");
        assert!(app.cat.support_strengths[0].matches(&app.resin_process));
        app.resin_process.brace_gap = 0.0;
        assert!(!app.cat.support_strengths[0].matches(&app.resin_process));
        app.cat.support_strengths[0].clone().apply(&mut app.resin_process);
        assert_eq!(app.resin_process.brace_gap, 3.5);
        app.answer_strength(&StrengthAsk::Delete { index: 1 });
        assert_eq!(names(&app), ["Minis", "Heavy (2)"]);
    }
}
