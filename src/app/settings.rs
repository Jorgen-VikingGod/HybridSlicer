//! The left panel: choosing a printer and material, and every print setting.

use super::theme::*;
use super::top::swatch;
use super::*;
use egui::{Align, Color32, Layout, RichText, Vec2};
use serde::Serialize;

/// Renders setting rows, hiding ones that don't match the search or skill level.
struct Rows {
    filter: String,
    advanced: bool,
    shown: usize,
    /// Heading to print just before the next row that's shown.
    pending: Option<String>,
    /// How many filaments the print uses, for the flush table.
    filaments: usize,
    /// The installed plugins that build supports for this printer, as id and name.
    support_plugins: Vec<(String, String)>,
}

impl Rows {
    fn visible(&mut self, label: &str, adv: bool) -> bool {
        let label = crate::i18n::tr(label);
        if !self.filter.is_empty() {
            let hit = label.to_lowercase().contains(&self.filter);
            if hit {
                self.shown += 1;
            }
            return hit;
        }
        if adv && !self.advanced {
            return false;
        }
        self.shown += 1;
        true
    }

    fn row(&mut self, ui: &mut egui::Ui, label: &str, tip: &str, changed: bool, on_reset: &mut bool, widget: impl FnOnce(&mut egui::Ui)) {
        let (label, tip) = (crate::i18n::tr(label), crate::i18n::tr(tip));
        if let Some(title) = self.pending.take() {
            section(ui, &title);
        }
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 23.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                widget(ui);
                if changed {
                    // Drawn, because egui's built-in fonts have no ⟲.
                    let (rect, r) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                    let colour = if r.hovered() { ui_strong() } else { ui_dim() };
                    draw_icon(ui.painter(), rect.shrink(1.0), Icon::Rotate, colour);
                    if r.on_hover_text(crate::i18n::tr("Back to the preset's value")).clicked() {
                        *on_reset = true;
                    }
                }
                // The label takes what's left, so long names shorten rather than push.
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let text = if changed {
                        RichText::new(label).color(ui_strong()).strong()
                    } else {
                        RichText::new(label).color(ui_text())
                    };
                    let r = ui.add(egui::Label::new(text).truncate());
                    if !tip.is_empty() {
                        r.on_hover_text(tip);
                    }
                });
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn num(&mut self, ui: &mut egui::Ui, label: &str, tip: &str, v: &mut f32, base: f32, range: std::ops::RangeInclusive<f32>, unit: &str, decimals: usize, adv: bool) {
        if !self.visible(label, adv) {
            return;
        }
        let mut reset = false;
        let changed = (*v - base).abs() > 1e-5;
        let speed = (10f32.powi(-(decimals as i32))).max((*range.end() - *range.start()) * 0.002);
        self.row(ui, label, tip, changed, &mut reset, |ui| {
            let suffix = if unit.is_empty() { String::new() } else { format!(" {unit}") };
            ui.add(egui::DragValue::new(v).range(range).speed(speed).max_decimals(decimals).suffix(suffix));
        });
        if reset {
            *v = base;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn int(&mut self, ui: &mut egui::Ui, label: &str, tip: &str, v: &mut u32, base: u32, range: std::ops::RangeInclusive<u32>, adv: bool) {
        if !self.visible(label, adv) {
            return;
        }
        let mut reset = false;
        let changed = *v != base;
        self.row(ui, label, tip, changed, &mut reset, |ui| {
            ui.add(egui::DragValue::new(v).range(range).speed(0.1));
        });
        if reset {
            *v = base;
        }
    }

    fn text(&mut self, ui: &mut egui::Ui, label: &str, tip: &str, v: &mut String, base: &str, adv: bool) {
        if !self.visible(label, adv) {
            return;
        }
        let mut reset = false;
        let changed = v != base;
        self.row(ui, label, tip, changed, &mut reset, |ui| {
            ui.add(egui::TextEdit::singleline(v).desired_width(150.0));
        });
        if reset {
            *v = base.to_string();
        }
    }

    fn flag(&mut self, ui: &mut egui::Ui, label: &str, tip: &str, v: &mut bool, base: bool, adv: bool) {
        if !self.visible(label, adv) {
            return;
        }
        let mut reset = false;
        let changed = *v != base;
        self.row(ui, label, tip, changed, &mut reset, |ui| {
            // A bare tick box, without the gap a caption would use.
            ui.add(egui::Checkbox::without_text(v));
        });
        if reset {
            *v = base;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pick<T: Copy + PartialEq>(&mut self, ui: &mut egui::Ui, label: &str, tip: &str, v: &mut T, base: T, all: &[T], name: fn(T) -> &'static str, adv: bool) {
        if !self.visible(label, adv) {
            return;
        }
        let mut reset = false;
        let changed = *v != base;
        self.row(ui, label, tip, changed, &mut reset, |ui| {
            egui::ComboBox::from_id_salt(label).selected_text(name(*v)).width(128.0).show_ui(ui, |ui| {
                for o in all {
                    ui.selectable_value(v, *o, name(*o));
                }
            });
        });
        if reset {
            *v = base;
        }
    }

    /// The support type row: the built-in types, then each installed support plugin by its
    /// own name, which sets `support` to `Plugin` and `id` to the plugin.
    fn pick_support(&mut self, ui: &mut egui::Ui, label: &str, tip: &str, v: &mut SupportKind, id: &mut String, base: (SupportKind, &str), adv: bool) {
        if !self.visible(label, adv) {
            return;
        }
        let mut reset = false;
        let changed = *v != base.0 || (*v == SupportKind::Plugin && id != base.1);
        let plugins = self.support_plugins.clone();
        let shown = match *v {
            SupportKind::Plugin => plugins.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or_else(|| crate::i18n::tr("Plugin not installed").to_string()),
            k => crate::i18n::tr(k.label()).to_string(),
        };
        // A long plugin name would push the row's label aside; the list shows it whole.
        let shown = if shown.chars().count() > 22 { format!("{}…", shown.chars().take(21).collect::<String>().trim_end()) } else { shown };
        let (mut kind, mut pick) = (*v, id.clone());
        self.row(ui, label, tip, changed, &mut reset, |ui| {
            egui::ComboBox::from_id_salt(label).selected_text(shown).width(128.0).show_ui(ui, |ui| {
                for o in SupportKind::ALL {
                    if ui.selectable_label(kind == o, crate::i18n::tr(o.label())).clicked() {
                        kind = o;
                    }
                }
                for (i, name) in &plugins {
                    if ui.selectable_label(kind == SupportKind::Plugin && pick == *i, name.as_str()).clicked() {
                        (kind, pick) = (SupportKind::Plugin, i.clone());
                    }
                }
            });
        });
        *v = kind;
        // The plugin stays named when another type is picked, so switching back is one click.
        *id = pick;
        if reset {
            *v = base.0;
            *id = base.1.to_string();
        }
    }

    /// The infill pattern row: [`pick`](Self::pick) with each pattern's picture beside its name,
    /// and the chosen one's in front of the list.
    fn pick_pattern(&mut self, ui: &mut egui::Ui, label: &str, v: &mut InfillPattern, base: InfillPattern, adv: bool) {
        if !self.visible(label, adv) {
            return;
        }
        let mut reset = false;
        let changed = *v != base;
        self.row(ui, label, "", changed, &mut reset, |ui| {
            egui::ComboBox::from_id_salt(label).selected_text(InfillPattern::label(*v)).width(128.0).show_ui(ui, |ui| {
                for o in InfillPattern::ALL {
                    ui.horizontal(|ui| {
                        super::patterns::show(ui, o, 22.0);
                        ui.selectable_value(v, o, InfillPattern::label(o));
                    });
                }
            });
            super::patterns::show(ui, *v, 20.0);
        });
        if reset {
            *v = base;
        }
    }
}

fn group(_ui: &mut egui::Ui, rows: &mut Rows, title: &str) {
    rows.pending = rows.filter.is_empty().then(|| title.to_string());
}

/// A small label inside a card.
fn subheading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(3.0);
    ui.label(RichText::new(crate::i18n::tr(text)).small().color(ui_faint()));
}

/// The installed plugins that build supports for this kind of printer, as id and name.
fn support_plugins(set: &crate::plugins::PluginSet, resin: bool) -> Vec<(String, String)> {
    set.plugins.iter().filter(|p| p.manifest.kind == crate::plugins::manifest::Kind::Support && p.manifest.printer.shows(resin)).map(|p| (p.id().to_string(), p.manifest.tr(&p.manifest.name).to_string())).collect()
}

/// The cards installed plugins add to the print settings for this kind of printer: those that
/// only show params, and whether there are any that fill themselves.
fn plugin_cards(set: &crate::plugins::PluginSet, resin: bool) -> (Vec<(std::sync::Arc<crate::plugins::Plugin>, crate::plugins::manifest::Card)>, bool) {
    use crate::plugins::manifest::Place;
    let mut out = Vec::new();
    let mut dynamic = false;
    for p in &set.plugins {
        for c in &p.manifest.contributes.cards {
            if c.place == Place::Settings && c.printer.shows(resin) {
                if c.dynamic {
                    dynamic = true;
                } else {
                    out.push((std::sync::Arc::clone(p), c.clone()));
                }
            }
        }
    }
    (out, dynamic)
}

/// The Plugins tab: each card as a group of rows, with a switch for plugins that run while
/// slicing. The values go into the print's process settings, so presets and projects keep them;
/// an entry that is back to its plain state is dropped, so files stay as they were.
fn plugin_tab(
    ui: &mut egui::Ui,
    r: &mut Rows,
    cards: &[(std::sync::Arc<crate::plugins::Plugin>, crate::plugins::manifest::Card)],
    uses: &mut std::collections::BTreeMap<String, crate::profiles::PluginUse>,
    base: &std::collections::BTreeMap<String, crate::profiles::PluginUse>,
    heading: bool,
) {
    use crate::plugins::manifest::ParamType;
    use serde_json::Value;
    for (p, card) in cards {
        let m = &p.manifest;
        if heading {
            group(ui, r, m.tr(&card.title));
        }
        let id = m.id.clone();
        let before = uses.get(&id).cloned().unwrap_or_default();
        let b = base.get(&id).cloned().unwrap_or_default();
        let mut u = before.clone();
        if m.kind.runs_in_slice() {
            let label = crate::i18n::tr("Use {name}").replace("{name}", m.tr(&m.name));
            r.flag(ui, &label, m.tr(&m.description), &mut u.enabled, b.enabled, false);
        }
        for name in &card.params {
            let Some(param) = m.params.get(name) else { continue };
            let label = m.tr(param.shown_name(name)).to_string();
            let tip = m.tr(&param.tip).to_string();
            let value = u.params.get(name).and_then(|v| param.check(v)).unwrap_or_else(|| param.default_value());
            let base_value = b.params.get(name).and_then(|v| param.check(v)).unwrap_or_else(|| param.default_value());
            let lo = param.min.unwrap_or(-1e6) as f32;
            let hi = param.max.unwrap_or(1e6) as f32;
            let new = match param.kind {
                ParamType::Number | ParamType::Int => {
                    let shown = value.as_f64().unwrap_or(0.0) as f32;
                    let mut v = shown;
                    let decimals = if param.kind == ParamType::Int { 0 } else { 3 };
                    r.num(ui, &label, &tip, &mut v, base_value.as_f64().unwrap_or(0.0) as f32, lo..=hi, &param.unit, decimals, param.advanced);
                    // The row works in f32: an untouched value keeps its own digits, a changed one
                    // is rounded to what the row shows.
                    if v == shown { value.clone() } else { Value::from((v as f64 * 1000.0).round() / 1000.0) }
                }
                ParamType::Bool => {
                    let mut v = value.as_bool().unwrap_or(false);
                    r.flag(ui, &label, &tip, &mut v, base_value.as_bool().unwrap_or(false), param.advanced);
                    Value::Bool(v)
                }
                ParamType::String | ParamType::Color => {
                    let mut v = value.as_str().unwrap_or_default().to_string();
                    r.text(ui, &label, &tip, &mut v, base_value.as_str().unwrap_or_default(), param.advanced);
                    Value::String(v)
                }
                ParamType::Choice => {
                    let mut v = value.as_str().unwrap_or_default().to_string();
                    let base_v = base_value.as_str().unwrap_or_default();
                    if r.visible(&label, param.advanced) {
                        let mut reset = false;
                        let changed = v != base_v;
                        r.row(ui, &label, &tip, changed, &mut reset, |ui| {
                            egui::ComboBox::from_id_salt(("plugin", &id, name)).selected_text(m.tr(&v)).width(128.0).show_ui(ui, |ui| {
                                for o in &param.options {
                                    ui.selectable_value(&mut v, o.clone(), m.tr(o));
                                }
                            });
                        });
                        if reset {
                            v = base_v.to_string();
                        }
                    }
                    Value::String(v)
                }
            };
            // Only a value the person changed is stored; a wrong one (text too long) is not.
            if new != value {
                if let Some(v) = param.check(&new) {
                    u.params.insert(name.clone(), v);
                }
            }
        }
        if u != before {
            if u == crate::profiles::PluginUse::default() {
                uses.remove(&id);
            } else {
                uses.insert(id, u);
            }
        }
    }
}

fn same_json<T: Serialize>(a: &T, b: &T) -> bool {
    serde_json::to_string(a).ok() == serde_json::to_string(b).ok()
}

impl App {
    pub fn print_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.settings_filter)
                    .hint_text(crate::i18n::tr("Find a setting…"))
                    .desired_width(ui.available_width() - checkbox_room(ui, "Advanced").max(104.0)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.checkbox(&mut self.advanced, crate::i18n::tr("Advanced"));
            });
        });
        let mut tabs: Vec<&str> = if self.resin() { vec!["Layers", "Light", "Supports", "Hollow"] } else { vec!["Quality", "Strength", "Speed", "Support", "Other"] };
        let built_in = tabs.len();
        // Cards plugins add to the print settings get a tab of their own.
        let (mut cards, dynamic_cards) = plugin_cards(&self.plugins, self.resin());
        // A support plugin's cards go on the Support tab, and only while it is the support type.
        let support_cards: Vec<_> = cards.iter().filter(|(p, _)| p.manifest.kind == crate::plugins::manifest::Kind::Support && !self.resin() && self.fdm_process.support == SupportKind::Plugin && p.id() == self.fdm_process.support_plugin).cloned().collect();
        cards.retain(|(p, _)| p.manifest.kind != crate::plugins::manifest::Kind::Support);
        if !cards.is_empty() || dynamic_cards {
            tabs.push("Plugins");
        }
        self.settings_tab = self.settings_tab.min(tabs.len() - 1);
        ui.add_space(2.0);
        let accent = self.accent();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (i, t) in tabs.iter().enumerate() {
                let on = self.settings_tab == i;
                let text = RichText::new(crate::i18n::tr(*t)).color(if on { Color32::WHITE } else { ui_dim() });
                let r = ui.add(egui::Button::new(text).fill(if on { selected_fill(accent, 0.45) } else { Color32::TRANSPARENT }));
                if r.clicked() {
                    self.settings_tab = i;
                }
            }
        });
        ui.add_space(2.0);
        ui.spacing_mut().interact_size.y = 20.0;
        let mut rows = Rows {
            filter: self.settings_filter.trim().to_lowercase(),
            advanced: self.advanced,
            shown: 0,
            pending: None,
            filaments: self.filaments.len(),
            support_plugins: support_plugins(&self.plugins, self.resin()),
        };
        let searching = !rows.filter.is_empty();
        if self.resin() {
            let base = self.resin_process_base.clone();
            for tab in 0..4 {
                if tab == 2 && !searching && tab == self.settings_tab {
                    ui.add_space(4.0);
                    self.strength_row(ui, ui_dim());
                }
                if searching || tab == self.settings_tab {
                    resin_tab(ui, &mut rows, tab, &mut self.resin_process, &base);
                }
            }
        } else {
            let base = self.fdm_process_base.clone();
            for tab in 0..5 {
                if searching || tab == self.settings_tab {
                    fdm_tab(ui, &mut rows, tab, &mut self.fdm_process, &base);
                    if tab == 3 && !support_cards.is_empty() {
                        plugin_tab(ui, &mut rows, &support_cards, &mut self.fdm_process.plugins, &base.plugins, true);
                    }
                    if tab == 3 && !self.resin() && self.fdm_process.support == SupportKind::Plugin {
                        self.support_preview_ui(ui);
                    }
                }
            }
        }
        if !cards.is_empty() && (searching || self.settings_tab == built_in) {
            let (uses, base) = if self.resin() { (&mut self.resin_process.plugins, &self.resin_process_base.plugins) } else { (&mut self.fdm_process.plugins, &self.fdm_process_base.plugins) };
            plugin_tab(ui, &mut rows, &cards, uses, base, true);
        }
        let mut drawn = 0;
        if dynamic_cards && !searching && self.settings_tab == built_in {
            drawn = self.plugin_cards_at(ui, crate::plugins::manifest::Place::Settings, ui.available_width());
        }
        if rows.shown == 0 && drawn == 0 {
            ui.add_space(8.0);
            ui.label(RichText::new(crate::i18n::tr("No settings match that search.")).color(ui_dim()));
        }
    }

    /// A card of a plugin's params outside the print settings (beside the model or the result).
    /// The values are still the print's, as in the Plugins tab.
    pub(super) fn plugin_param_card(&mut self, ui: &mut egui::Ui, p: &std::sync::Arc<crate::plugins::Plugin>, card: &crate::plugins::manifest::Card, heading: bool) {
        let mut rows = Rows { filter: String::new(), advanced: self.advanced, shown: 0, pending: None, filaments: self.filaments.len(), support_plugins: Vec::new() };
        let (uses, base) = if self.resin() { (&mut self.resin_process.plugins, &self.resin_process_base.plugins) } else { (&mut self.fdm_process.plugins, &self.fdm_process_base.plugins) };
        plugin_tab(ui, &mut rows, &[(std::sync::Arc::clone(p), card.clone())], uses, base, heading);
    }

    /// Use the catalogue's filament printer `i` (the list in the panel, and the agent's choose).
    pub fn choose_fdm_printer(&mut self, i: usize) {
        self.fdm_printer = self.cat.fdm_printers[i].clone();
        self.filaments.truncate((self.fdm_printer.extruders as usize).max(1));
        self.place_new_objects();
        self.frame_all();
    }

    /// Use the catalogue's resin printer `i`.
    pub fn choose_resin_printer(&mut self, i: usize) {
        self.resin_printer = self.cat.resin_printers[i].clone();
        // A resin tested on the old printer gives way to the same resin tested on the new one.
        if !self.resin_mat.fits(&self.resin_printer.name) {
            if let Some(m) = self.resin_mat.for_printer(&self.cat.resins, &self.resin_printer.name) {
                self.resin_mat = m.clone();
            }
        }
        if let Some(f) = crate::resin::export::ResinFormat::from_extension(&self.resin_printer.format) {
            self.resin_format = f;
            self.resin_plugin_format = None;
        }
        self.place_new_objects();
        self.frame_all();
    }

    pub fn fdm_choices(&mut self, ui: &mut egui::Ui) {
        subheading(ui, "Printer");
        ui.horizontal(|ui| {
            let names: Vec<String> = self.cat.fdm_printers.iter().map(|p| p.name.clone()).collect();
            let makers: Vec<String> = names.iter().map(|n| maker_of(n)).collect();
            let current = self.fdm_printer.name.clone();
            let shown = self.cat.offered("fdm_printer", &names, &current);
            let pick = maker_and_printer(ui, "fdm_printer", &names, &makers, &shown, &current);
            if let Some(i) = pick {
                self.choose_fdm_printer(i);
            }
            if ui.button(crate::i18n::tr("Edit")).on_hover_text(crate::i18n::tr("Bed size, nozzle, retraction, start and end scripts")).clicked() {
                self.show_printer = true;
            }
        });
        subheading(ui, "Filament");
        let slots = (self.fdm_printer.extruders as usize).max(1);
        while self.filaments.len() < slots {
            let next = self.cat.filaments.get(self.filaments.len() % self.cat.filaments.len().max(1)).cloned().unwrap_or_default();
            self.filaments.push(next);
        }
        let names: Vec<String> = self.cat.filaments.iter().map(|p| p.name.clone()).collect();
        for slot in 0..slots {
            ui.horizontal(|ui| {
                swatch(ui, self.filaments[slot].color, 18.0);
                if self.fdm_printer.mixed_nozzles() {
                    ui.label(RichText::new(format!("{:.1}", self.fdm_printer.nozzle_for(slot))).small().color(ui_dim()))
                        .on_hover_text(crate::i18n::tr("Nozzle size of this tool, in mm"));
                }
                let current = self.filaments[slot].name.clone(); let offer = self.cat.offered("filament", &names, &current);
                let mut pick = None;
                egui::ComboBox::from_id_salt(("filament", slot))
                    .selected_text(current.clone())
                    .width(ui.available_width() - button_room(ui, "Edit").max(56.0))
                    .show_ui(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                        if !offer[i] {
                            continue;
                        }
                            if ui.selectable_label(*n == current, n).clicked() {
                                pick = Some(i);
                            }
                        }
                    });
                if let Some(i) = pick {
                    self.filaments[slot] = self.cat.filaments[i].clone();
                }
                if ui.button(crate::i18n::tr("Edit")).on_hover_text(crate::i18n::tr("Temperatures, cooling, flow, cost")).clicked() {
                    self.show_material = true;
                }
            });
        }
        self.mixes_card(ui);
        subheading(ui, "Print quality");
        ui.horizontal(|ui| {
            let names: Vec<String> = self.cat.fdm_processes.iter().map(|p| p.name.clone()).collect();
            let current = self.fdm_process.name.clone(); let offer = self.cat.offered("fdm_process", &names, &current);
            let mut pick = None;
            let modified = !same_json(&self.fdm_process, &self.fdm_process_base);
            let shown = if modified { format!("{current} *") } else { current.clone() };
            egui::ComboBox::from_id_salt("fdm_process")
                .selected_text(shown)
                .width(ui.available_width() - button_room(ui, "Save").max(56.0))
                .show_ui(ui, |ui| {
                    for (i, n) in names.iter().enumerate() {
                        if !offer[i] {
                            continue;
                        }
                        if ui.selectable_label(*n == current, n).clicked() {
                            pick = Some(i);
                        }
                    }
                });
            if let Some(i) = pick {
                self.fdm_process = self.cat.fdm_processes[i].clone();
                self.fdm_process_base = self.fdm_process.clone();
            }
            if ui.add_enabled(modified, egui::Button::new(crate::i18n::tr("Save"))).on_hover_text(crate::i18n::tr("Keep these settings as your own preset")).clicked() {
                self.save_process_preset(ui.ctx());
            }
        });
        self.import_button(ui);
    }

    fn import_button(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| self.import_buttons(ui));
    }

    fn import_buttons(&mut self, ui: &mut egui::Ui) {
        if ui
            .button(crate::i18n::tr("Choose what is offered…"))
            .on_hover_text(crate::i18n::tr("Hide the printers, filaments and settings you never use from the lists"))
            .clicked()
        {
            self.show_lists = true;
        }
        if !self.resin()
            && ui
                .button(crate::i18n::tr("Add printer from library…"))
                .on_hover_text(crate::i18n::tr("Pick a printer from an installed OrcaSlicer or Bambu Studio and bring it in with its filaments and print settings"))
                .clicked()
        {
            self.show_library = true;
        }
        if ui
            .button(crate::i18n::tr("Import profiles…"))
            .on_hover_text(crate::i18n::tr("Read printer, filament and process presets exported from OrcaSlicer or Bambu Studio, and resin presets from PrusaSlicer (.ini)"))
            .clicked()
        {
            self.import_profiles(ui.ctx());
        }
    }

    fn import_profiles(&mut self, _ctx: &egui::Context) {
        let dialog = craft_dialogs::FileDialog::open_many()
            .filter("Slicer presets", &["json", "orca_printer", "orca_filament", "bbscfg", "bbsflmt", "zip", "ini"])
            .filter("All files", &["*"])
            .title("Import printer, filament and process presets");
        self.dialogs.ask(dialog, super::dialogs::Pick::ImportProfiles);
    }

    pub(super) fn import_profiles_from(&mut self, ctx: &egui::Context, files: &[std::path::PathBuf]) {
        let imp = crate::import::load_files(files);
        if imp.count() == 0 {
            let mut notes = imp.notes;
            notes.insert(0, "No presets were found in the chosen files.".into());
            self.import_notes = Some(notes);
            return;
        }
        self.take_imported(ctx, imp);
    }

    /// Adds imported presets to the lists, saves them and chooses the first of each kind.
    pub(super) fn take_imported(&mut self, ctx: &egui::Context, imp: crate::import::Imported) {
        self.cat.add_imported(&imp);
        if let Some(p) = imp.printers.first() {
            if let Some(p) = self.cat.fdm_printers.iter().rev().find(|e| e.name.starts_with(&p.name)).cloned() {
                self.fdm_printer = p;
                self.filaments.truncate((self.fdm_printer.extruders as usize).max(1));
                self.place_new_objects();
                self.frame_all();
            }
        }
        if let Some(f) = imp.filaments.first() {
            if let Some(f) = self.cat.filaments.iter().rev().find(|e| e.name.starts_with(&f.name)).cloned() {
                if let Some(slot) = self.filaments.first_mut() {
                    *slot = f;
                }
            }
        }
        if let Some(s) = imp.processes.first() {
            if let Some(s) = self.cat.fdm_processes.iter().rev().find(|e| e.name.starts_with(&s.name)).cloned() {
                self.fdm_process = s.clone();
                self.fdm_process_base = s;
            }
        }
        if let Some(p) = imp.resin_printers.first() {
            if let Some(p) = self.cat.resin_printers.iter().rev().find(|e| e.name.starts_with(&p.name)).cloned() {
                self.resin_printer = p;
                self.place_new_objects();
                self.frame_all();
            }
        }
        if let Some(m) = imp.resins.first() {
            if let Some(m) = self.cat.resins.iter().rev().find(|e| e.name.starts_with(&m.name)).cloned() {
                self.resin_mat = m;
            }
        }
        if let Some(s) = imp.resin_processes.first() {
            if let Some(s) = self.cat.resin_processes.iter().rev().find(|e| e.name.starts_with(&s.name)).cloned() {
                self.resin_process = s.clone();
                self.resin_process_base = s;
            }
        }
        let msg = format!(
            "Imported {} printers, {} filaments and {} print settings, and {} resin printers, {} resins and {} resin print settings.",
            imp.printers.len(),
            imp.filaments.len(),
            imp.processes.len(),
            imp.resin_printers.len(),
            imp.resins.len(),
            imp.resin_processes.len()
        );
        match self.cat.save_custom() {
            Ok(()) => self.toast(ctx, ToastKind::Good, msg),
            Err(e) => self.toast(ctx, ToastKind::Bad, format!("Couldn't save the presets: {e}")),
        }
        if !imp.notes.is_empty() {
            self.import_notes = Some(imp.notes);
        }
    }

    pub fn import_report_window(&mut self, ui: &mut egui::Ui) {
        let Some(notes) = self.import_notes.clone() else { return };
        let mut open = true;
        dialog(ui, "Import report", &mut open, 500.0, vec![], |ui| {
            for n in &notes {
                ui.label(crate::i18n::tr(n));
                ui.add_space(4.0);
            }
        });
        if !open {
            self.import_notes = None;
        }
    }

    fn save_process_preset(&mut self, ctx: &egui::Context) {
        if self.resin() {
            let mut p = self.resin_process.clone();
            if self.cat.resin_processes.iter().any(|o| o.name == p.name && !o.name.ends_with("(mine)")) {
                p.name = format!("{} (mine)", p.name);
            }
            match self.cat.resin_processes.iter_mut().find(|o| o.name == p.name) {
                Some(slot) => *slot = p.clone(),
                None => self.cat.resin_processes.push(p.clone()),
            }
            self.resin_process = p.clone();
            self.resin_process_base = p;
        } else {
            let mut p = self.fdm_process.clone();
            if self.cat.fdm_processes.iter().any(|o| o.name == p.name && !o.name.ends_with("(mine)")) {
                p.name = format!("{} (mine)", p.name);
            }
            match self.cat.fdm_processes.iter_mut().find(|o| o.name == p.name) {
                Some(slot) => *slot = p.clone(),
                None => self.cat.fdm_processes.push(p.clone()),
            }
            self.fdm_process = p.clone();
            self.fdm_process_base = p;
        }
        match self.cat.save_custom() {
            Ok(()) => self.toast(ctx, ToastKind::Good, crate::i18n::tr("Preset saved.")),
            Err(e) => self.toast(ctx, ToastKind::Bad, format!("Couldn't save the preset: {e}")),
        }
    }

    pub fn resin_choices(&mut self, ui: &mut egui::Ui) {
        subheading(ui, "Printer");
        ui.horizontal(|ui| {
            let names: Vec<String> = self.cat.resin_printers.iter().map(|p| p.name.clone()).collect();
            let makers: Vec<String> = self.cat.resin_printers.iter().map(|p| if p.maker.is_empty() { maker_of(&p.name) } else { p.maker.clone() }).collect();
            let current = self.resin_printer.name.clone();
            let shown = self.cat.offered("resin_printer", &names, &current);
            let pick = maker_and_printer(ui, "resin_printer", &names, &makers, &shown, &current);
            if let Some(i) = pick {
                self.choose_resin_printer(i);
            }
            if ui.button(crate::i18n::tr("Edit")).on_hover_text(crate::i18n::tr("Screen size and resolution")).clicked() {
                self.show_printer = true;
            }
        });
        subheading(ui, "Resin");
        ui.horizontal(|ui| {
            swatch(ui, self.resin_mat.color, 18.0);
            let names: Vec<String> = self.cat.resins.iter().map(|p| p.name.clone()).collect();
            let current = self.resin_mat.name.clone(); let offer = self.cat.offered("resin", &names, &current);
            let printer = self.resin_printer.name.clone();
            let all_printers = &mut self.resins_for_all_printers;
            let mut pick = None;
            let combo = egui::ComboBox::from_id_salt("resin_mat")
                .selected_text(self.resin_mat.short_name(&printer).to_string())
                .width(ui.available_width() - button_room(ui, "Edit").max(56.0))
                .height(420.0)
                .show_ui(ui, |ui| {
                    ui.checkbox(all_printers, crate::i18n::tr("Show resins tested on other printers"));
                    ui.separator();
                    for (i, m) in self.cat.resins.iter().enumerate() {
                        if !offer[i] || !(*all_printers || m.fits(&printer) || m.name == current) {
                            continue;
                        }
                        if ui.selectable_label(m.name == current, m.short_name(&printer)).clicked() {
                            pick = Some(i);
                        }
                    }
                });
            if !self.resin_mat.fits(&printer) {
                combo.response.on_hover_text(crate::i18n::tr("These times were tested on another printer."));
            } else if !self.resin_mat.note.is_empty() {
                combo.response.on_hover_text(self.resin_mat.note.clone());
            }
            if let Some(i) = pick {
                self.resin_mat = self.cat.resins[i].clone();
            }
            if ui.button(crate::i18n::tr("Edit")).on_hover_text(crate::i18n::tr("Exposure, density, cost")).clicked() {
                self.show_material = true;
            }
        });
        subheading(ui, "Print quality");
        ui.horizontal(|ui| {
            let names: Vec<String> = self.cat.resin_processes.iter().map(|p| p.name.clone()).collect();
            let current = self.resin_process.name.clone(); let offer = self.cat.offered("resin_process", &names, &current);
            let mut pick = None;
            let modified = !same_json(&self.resin_process, &self.resin_process_base);
            let shown = if modified { format!("{current} *") } else { current.clone() };
            egui::ComboBox::from_id_salt("resin_process")
                .selected_text(shown)
                .width(ui.available_width() - button_room(ui, "Save").max(56.0))
                .show_ui(ui, |ui| {
                    for (i, n) in names.iter().enumerate() {
                        if !offer[i] {
                            continue;
                        }
                        if ui.selectable_label(*n == current, n).clicked() {
                            pick = Some(i);
                        }
                    }
                });
            if let Some(i) = pick {
                self.resin_process = self.cat.resin_processes[i].clone();
                self.resin_process_base = self.resin_process.clone();
            }
            if ui.add_enabled(modified, egui::Button::new(crate::i18n::tr("Save"))).on_hover_text(crate::i18n::tr("Keep these settings as your own preset")).clicked() {
                self.save_process_preset(ui.ctx());
            }
        });
        self.import_button(ui);
    }

    /// Where presets are ticked in or out of the drop-down lists. Nothing is deleted.
    pub fn lists_window(&mut self, ui: &mut egui::Ui) {
        use craft_ui::sections::DialogRole;
        let ctx = ui.ctx().clone();
        let mut open = self.show_lists;
        let resin = self.resin();
        // (heading, kind, names, makers or empty for a plain list, the one in use)
        let mut sections: Vec<(&str, &str, Vec<String>, Vec<String>, Vec<String>)> = Vec::new();
        if resin {
            let p = &self.cat.resin_printers;
            sections.push((
                "Resin printers",
                "resin_printer",
                p.iter().map(|x| x.name.clone()).collect(),
                p.iter().map(|x| if x.maker.is_empty() { maker_of(&x.name) } else { x.maker.clone() }).collect(),
                vec![self.resin_printer.name.clone()],
            ));
            let any = crate::i18n::tr("Any printer").to_string();
            sections.push((
                "Resins",
                "resin",
                self.cat.resins.iter().map(|x| x.name.clone()).collect(),
                self.cat.resins.iter().map(|x| x.printers.first().cloned().unwrap_or_else(|| any.clone())).collect(),
                vec![self.resin_mat.name.clone()],
            ));
            sections.push(("Print quality", "resin_process", self.cat.resin_processes.iter().map(|x| x.name.clone()).collect(), vec![], vec![self.resin_process.name.clone()]));
        } else {
            let p = &self.cat.fdm_printers;
            sections.push(("Printers", "fdm_printer", p.iter().map(|x| x.name.clone()).collect(), p.iter().map(|x| maker_of(&x.name)).collect(), vec![self.fdm_printer.name.clone()]));
            sections.push(("Filaments", "filament", self.cat.filaments.iter().map(|x| x.name.clone()).collect(), vec![], self.filaments.iter().map(|f| f.name.clone()).collect()));
            sections.push(("Print quality", "fdm_process", self.cat.fdm_processes.iter().map(|x| x.name.clone()).collect(), vec![], vec![self.fdm_process.name.clone()]));
        }
        let mut changed = false;
        let cat = &mut self.cat;
        let buttons = vec![
            button("Show everything", DialogRole::Other, true).stays_open(true),
            button("Only those in use", DialogRole::Other, true).stays_open(true).tooltip(crate::i18n::tr("Hide everything except what is chosen now").to_string()),
        ];
        let answer = dialog(ui, "Presets in the lists", &mut open, 460.0, buttons, |ui| {
            ui.label(RichText::new(crate::i18n::tr("Untick what you never use. It leaves the lists but is not deleted; tick it again here to bring it back.")).small().color(ui_dim()));
            for (title, kind, names, makers, _) in &sections {
                section(ui, title);
                let groups: Vec<(String, Vec<usize>)> = if makers.is_empty() {
                    vec![(String::new(), (0..names.len()).collect())]
                } else {
                    let mut g: Vec<(String, Vec<usize>)> = Vec::new();
                    for (i, m) in makers.iter().enumerate() {
                        match g.iter_mut().find(|(x, _)| x == m) {
                            Some((_, v)) => v.push(i),
                            None => g.push((m.clone(), vec![i])),
                        }
                    }
                    g.sort_by_key(|(m, _)| m.to_lowercase());
                    g
                };
                for (maker, idx) in groups {
                    let shown = idx.iter().filter(|&&i| !cat.is_hidden(kind, &names[i])).count();
                    let mut body = |ui: &mut egui::Ui| {
                        ui.horizontal(|ui| {
                            if ui.small_button(crate::i18n::tr("All")).clicked() {
                                for &i in &idx {
                                    cat.set_hidden(kind, &names[i], false);
                                }
                                changed = true;
                            }
                            if ui.small_button(crate::i18n::tr("None")).clicked() {
                                for &i in &idx {
                                    cat.set_hidden(kind, &names[i], true);
                                }
                                changed = true;
                            }
                        });
                        for &i in &idx {
                            let mut on = !cat.is_hidden(kind, &names[i]);
                            if ui.checkbox(&mut on, names[i].as_str()).changed() {
                                cat.set_hidden(kind, &names[i], !on);
                                changed = true;
                            }
                        }
                    };
                    if maker.is_empty() {
                        body(ui);
                    } else {
                        egui::CollapsingHeader::new(format!("{maker}  ({shown}/{})", idx.len())).id_salt((kind, maker.clone())).show(ui, body);
                    }
                }
            }
        });
        let (show_all, keep_used) = (answer == Answer::Picked(0), answer == Answer::Picked(1));
        if show_all || keep_used {
            for (_, kind, names, _, used) in &sections {
                for n in names {
                    self.cat.set_hidden(kind, n, keep_used && !used.contains(n));
                }
            }
            changed = true;
        }
        if changed {
            if let Err(e) = self.cat.save_custom() {
                self.toast(&ctx, ToastKind::Bad, format!("Couldn't save: {e}"));
            }
        }
        self.show_lists = open;
    }

    pub fn editor_windows(&mut self, ui: &mut egui::Ui) {
        use craft_ui::sections::DialogRole;
        let ctx = &ui.ctx().clone();
        let mut open = self.show_printer;
        let resin = self.resin();
        let buttons = vec![button("Keep this printer in my list", DialogRole::Accept, true).stays_open(true)];
        let answer = dialog(ui, if resin { "Resin printer" } else { "Filament printer" }, &mut open, 440.0, buttons, |ui| {
            if resin {
                resin_printer_editor(ui, &mut self.resin_printer);
            } else {
                fdm_printer_editor(ui, &mut self.fdm_printer);
            }
        });
        self.show_printer = open;
        if answer == Answer::Picked(0) {
            if self.resin() {
                let p = self.resin_printer.clone();
                match self.cat.resin_printers.iter_mut().find(|o| o.name == p.name) {
                    Some(s) => *s = p,
                    None => self.cat.resin_printers.push(p),
                }
            } else {
                let p = self.fdm_printer.clone();
                match self.cat.fdm_printers.iter_mut().find(|o| o.name == p.name) {
                    Some(s) => *s = p,
                    None => self.cat.fdm_printers.push(p),
                }
            }
            match self.cat.save_custom() {
                Ok(()) => self.toast(ctx, ToastKind::Good, crate::i18n::tr("Printer saved.")),
                Err(e) => self.toast(ctx, ToastKind::Bad, format!("Couldn't save the printer: {e}")),
            }
            self.place_new_objects();
            self.frame_all();
        }

        let mut open = self.show_material;
        let resin = self.resin();
        let buttons = vec![button("Keep in my list", DialogRole::Accept, true).stays_open(true)];
        let answer = dialog(ui, if resin { "Resin" } else { "Filament" }, &mut open, 420.0, buttons, |ui| {
            if resin {
                resin_material_editor(ui, &mut self.resin_mat);
            } else {
                for (i, f) in self.filaments.iter_mut().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    filament_editor(ui, f, i);
                }
            }
        });
        self.show_material = open;
        if answer == Answer::Picked(0) {
            if self.resin() {
                let p = self.resin_mat.clone();
                match self.cat.resins.iter_mut().find(|o| o.name == p.name) {
                    Some(s) => *s = p,
                    None => self.cat.resins.push(p),
                }
            } else {
                for p in self.filaments.clone() {
                    match self.cat.filaments.iter_mut().find(|o| o.name == p.name) {
                        Some(s) => *s = p,
                        None => self.cat.filaments.push(p),
                    }
                }
            }
            match self.cat.save_custom() {
                Ok(()) => self.toast(ctx, ToastKind::Good, crate::i18n::tr("Saved.")),
                Err(e) => self.toast(ctx, ToastKind::Bad, format!("Couldn't save: {e}")),
            }
        }
    }
}

/// A make list and, beside it, the printers of that make. Returns the index of a new pick.
fn maker_and_printer(ui: &mut egui::Ui, salt: &str, names: &[String], makers: &[String], shown: &[bool], current: &str) -> Option<usize> {
    let now = names.iter().position(|n| n == current).map(|i| makers[i].clone()).unwrap_or_else(|| maker_of(current));
    let mut all: Vec<&String> = Vec::new();
    for (i, m) in makers.iter().enumerate() {
        if shown[i] && !all.contains(&m) {
            all.push(m);
        }
    }
    all.sort_by_key(|m| m.to_lowercase());
    let mut pick = None;
    let room = ui.available_width() - button_room(ui, "Edit").max(56.0);
    egui::ComboBox::from_id_salt((salt, "make")).selected_text(now.clone()).width((room * 0.36).max(70.0)).show_ui(ui, |ui| {
        for m in &all {
            if ui.selectable_label(**m == now, m.as_str()).clicked() && **m != now {
                pick = makers.iter().enumerate().position(|(i, x)| x == *m && shown[i]);
            }
        }
    });
    egui::ComboBox::from_id_salt(salt).selected_text(current.to_string()).width(ui.available_width() - button_room(ui, "Edit").max(56.0)).show_ui(ui, |ui| {
        for (i, n) in names.iter().enumerate() {
            if shown[i] && makers[i] == now && ui.selectable_label(n == current, n).clicked() {
                pick = Some(i);
            }
        }
    });
    pick
}

fn fdm_tab(ui: &mut egui::Ui, r: &mut Rows, tab: usize, p: &mut FdmProcess, b: &FdmProcess) {
    match tab {
        0 => {
            group(ui, r, "LAYERS");
            r.num(ui, "Layer height", "Thinner layers look smoother but print slower.", &mut p.layer_height, b.layer_height, 0.04..=1.0, "mm", 3, false);
            r.num(ui, "First layer height", "A thicker first layer sticks better.", &mut p.first_layer_height, b.first_layer_height, 0.05..=1.0, "mm", 3, false);
            r.flag(ui, "Adaptive layers", "Use finer layers on gentle curves and thicker ones on straight sides.", &mut p.adaptive_layers, b.adaptive_layers, false);
            r.num(ui, "Adaptive quality", "Higher allows more visible steps for more speed.", &mut p.adaptive_quality, b.adaptive_quality, 0.0..=1.0, "", 2, true);
            group(ui, r, "LINES");
            r.num(ui, "Line width", "Usually a little over the nozzle size.", &mut p.line_width, b.line_width, 0.1..=2.0, "mm", 3, false);
            r.num(ui, "Outer wall width", "", &mut p.outer_line_width, b.outer_line_width, 0.1..=2.0, "mm", 3, true);
            r.num(ui, "First layer width", "Wider lines help the first layer grip.", &mut p.first_layer_line_width, b.first_layer_line_width, 0.1..=2.0, "mm", 3, true);
            group(ui, r, "SEAM");
            r.pick(ui, "Seam position", "Where each wall starts and ends.", &mut p.seam, b.seam, &SeamMode::ALL, SeamMode::label, false);
            r.num(ui, "Seam gap", "Stops slightly short to hide the join (fraction of line width).", &mut p.seam_gap, b.seam_gap, 0.0..=0.5, "", 2, true);
            r.flag(ui, "Scarf seam", "Fades the outer wall in and out over a stretch at the seam, so it leaves no bump.", &mut p.scarf_seam, b.scarf_seam, true);
            r.num(ui, "Scarf length", "Length of the fade at the seam.", &mut p.scarf_length, b.scarf_length, 1.0..=40.0, "mm", 1, true);
            r.num(ui, "Scarf start flow", "How much plastic the wall starts with, in percent of full.", &mut p.scarf_start, b.scarf_start, 5.0..=100.0, "%", 0, true);
            r.flag(ui, "Stagger inner seams", "Moves the seam of inner walls a little on every layer so they don't line up.", &mut p.stagger_inner_seams, b.stagger_inner_seams, true);
            group(ui, r, "SIZE ACCURACY");
            r.num(ui, "Size correction", "Grow or shrink outlines to match real measurements.", &mut p.xy_compensation, b.xy_compensation, -1.0..=1.0, "mm", 3, true);
            r.num(ui, "Hole size correction", "Make holes bigger (positive) or smaller (negative) on their own.", &mut p.xy_hole_compensation, b.xy_hole_compensation, -1.0..=1.0, "mm", 3, true);
            r.num(ui, "Close gaps up to", "Closes cracks in the model's skin up to this wide while slicing.", &mut p.slice_closing_radius, b.slice_closing_radius, 0.0..=2.0, "mm", 2, true);
            r.flag(ui, "Polyholes", "Redraw small round holes as polygons that print to size.", &mut p.polyholes, b.polyholes, true);
            r.num(ui, "Polyhole up to", "Holes wider than this stay as they are.", &mut p.polyhole_max, b.polyhole_max, 1.0..=50.0, "mm", 1, true);
            r.num(ui, "Elephant foot fix", "Pulls the first layer in so it doesn't bulge.", &mut p.elephant_foot, b.elephant_foot, 0.0..=1.0, "mm", 3, true);
            group(ui, r, "SURFACE");
            r.flag(ui, "Ironing", "Runs the hot nozzle over the top to smooth it.", &mut p.ironing, b.ironing, false);
            r.pick(ui, "Ironing type", "Which surfaces get ironed.", &mut p.ironing_type, b.ironing_type, &IroningType::ALL, IroningType::label, true);
            r.num(ui, "Ironing flow", "", &mut p.ironing_flow, b.ironing_flow, 0.0..=50.0, "%", 1, true);
            r.num(ui, "Ironing spacing", "", &mut p.ironing_spacing, b.ironing_spacing, 0.03..=1.0, "mm", 3, true);
            r.flag(ui, "Z contouring", "Top surfaces and the walls under them follow the model's slope up and down within a layer, which smooths the steps on domes, chamfers and gentle slopes. Only surfaces facing up gain.", &mut p.zaa_enabled, b.zaa_enabled, true);
            r.num(ui, "Lowest contour height", "The thinnest a contoured line may get. Layers are also cut this far above their bottom: lower lets lines follow the surface further down.", &mut p.zaa_min_z, b.zaa_min_z, 0.01..=0.3, "mm", 3, true);
            r.num(ui, "Lower walls steeper than", "On surfaces steeper than this, walls are lowered so their outer edge meets the slope. 0 turns it off.", &mut p.zaa_wall_angle, b.zaa_wall_angle, 0.0..=90.0, "°", 0, true);
            r.flag(ui, "Keep fill direction", "Lays solid and top lines in the same direction on every layer, for an even look on contoured tops.", &mut p.zaa_keep_direction, b.zaa_keep_direction, true);
            r.flag(ui, "Fuzzy skin", "A rough texture on outer walls.", &mut p.fuzzy_skin, b.fuzzy_skin, false);
            r.pick(ui, "Fuzzy skin on", "Which outer walls get the texture.", &mut p.fuzzy_mode, b.fuzzy_mode, &FuzzyMode::ALL, FuzzyMode::label, true);
            r.num(ui, "Fuzzy thickness", "", &mut p.fuzzy_thickness, b.fuzzy_thickness, 0.05..=2.0, "mm", 2, true);
            r.pick(ui, "Fuzzy pattern", "Classic is random bumps at every point. The others are patterns that carry on from layer to layer: soft hills, sharp ridges, cells or even ripples.", &mut p.fuzzy_noise, b.fuzzy_noise, &crate::profiles::FuzzyNoise::ALL, crate::profiles::FuzzyNoise::label, true);
            if p.fuzzy_noise != crate::profiles::FuzzyNoise::Classic || !r.filter.is_empty() {
                r.num(ui, "Fuzzy pattern size", "How large the hills, ridges, cells or ripples are.", &mut p.fuzzy_scale, b.fuzzy_scale, 0.1..=20.0, "mm", 1, true);
                r.int(ui, "Fuzzy detail", "Finer copies of the pattern laid on top of it.", &mut p.fuzzy_octaves, b.fuzzy_octaves, 1..=8, true);
                r.num(ui, "Fuzzy detail strength", "How strong each finer copy is next to the one before.", &mut p.fuzzy_persistence, b.fuzzy_persistence, 0.0..=1.0, "", 2, true);
            }
            r.pick(ui, "Fuzzy skin by", "Move the nozzle in and out, change how much plastic flows, or both.", &mut p.fuzzy_how, b.fuzzy_how, &crate::profiles::FuzzyHow::ALL, crate::profiles::FuzzyHow::label, true);
        }
        1 => {
            group(ui, r, "WALLS");
            r.int(ui, "Wall loops", "More walls make a stronger part.", &mut p.walls, b.walls, 0..=30, false);
            r.flag(ui, "Outer wall first", "Better accuracy, slightly worse overhangs.", &mut p.outer_wall_first, b.outer_wall_first, true);
            r.flag(ui, "Inner-outer-inner walls", "Prints the first inner wall, then the outer wall, then the rest. Good accuracy with clean overhangs. Needs three or more walls.", &mut p.inner_outer_inner, b.inner_outer_inner, true);
            r.flag(ui, "One wall on top", "Prints a single wall on islands that are fully open to the sky, which leaves a smoother top.", &mut p.one_wall_on_top, b.one_wall_on_top, true);
            r.flag(ui, "Reverse wall direction", "Prints wall loops the other way round.", &mut p.reverse_walls, b.reverse_walls, true);
            r.flag(ui, "Detect thin walls", "Print features too narrow for a full loop.", &mut p.thin_walls, b.thin_walls, true);
            r.flag(ui, "Fill gaps", "Fill narrow spaces between walls.", &mut p.gap_fill, b.gap_fill, true);
            r.pick(ui, "Wall generator", "Classic prints every wall at one width. Variable width prints narrow parts and gaps with lines as wide as the space, so thin ribs and lettering come out solid.", &mut p.wall_generator, b.wall_generator, &crate::profiles::WallGenerator::ALL, crate::profiles::WallGenerator::label, true);
            if p.wall_generator == crate::profiles::WallGenerator::Variable {
                r.num(ui, "Narrowest line", "With variable width: a part narrower than this is left out. In percent of the nozzle.", &mut p.min_wall_width, b.min_wall_width, 10.0..=100.0, "%", 0, true);
                r.num(ui, "Width change length", "With variable width: how gently a line gets wider or narrower. In percent of the nozzle.", &mut p.wall_transition_length, b.wall_transition_length, 0.0..=500.0, "%", 0, true);
                r.num(ui, "Width change angle", "With variable width: corners blunter than this get no line of their own.", &mut p.wall_transition_angle, b.wall_transition_angle, 1.0..=60.0, "°", 0, true);
            }
            group(ui, r, "OVERHANGS");
            r.flag(ui, "Make overhangs printable", "Fills steep overhangs from below with a slope, so they print without support. This changes the shape of the part.", &mut p.make_printable, b.make_printable, true);
            if p.make_printable || !r.filter.is_empty() {
                r.num(ui, "Steepest overhang", "The overhang left after filling, in degrees from upright. 90 changes nothing.", &mut p.printable_angle, b.printable_angle, 0.0..=90.0, "°", 0, true);
                r.num(ui, "Largest hole to fill", "Holes larger than this stay open; smaller ones are filled from below too.", &mut p.printable_hole, b.printable_hole, 0.0..=10000.0, "mm²", 0, true);
            }
            r.flag(ui, "Reverse on overhangs", "On every other layer, wall loops that hang print the other way round, which pulls a curling edge back down.", &mut p.reverse_overhangs, b.reverse_overhangs, true);
            if p.reverse_overhangs || !r.filter.is_empty() {
                r.num(ui, "Reverse from", "How much of a line must hang before its loop turns round.", &mut p.reverse_threshold, b.reverse_threshold, 0.0..=100.0, "%", 0, true);
            }
            r.flag(ui, "Slow down for curled edges", "Walls printed on top of the layer below's overhang slow down to the overhang speed, in case its edge curled up.", &mut p.slow_curled, b.slow_curled, true);
            r.num(ui, "Overhang fan from", "The overhang fan comes on where at least this much of a line hangs. 100 is only for lines that hang entirely.", &mut p.overhang_fan_from, b.overhang_fan_from, 0.0..=100.0, "%", 0, true);
            group(ui, r, "TOP AND BOTTOM");
            r.int(ui, "Top layers", "", &mut p.top_layers, b.top_layers, 0..=50, false);
            r.int(ui, "Bottom layers", "", &mut p.bottom_layers, b.bottom_layers, 0..=50, false);
            r.pick(ui, "Keep shell thickness on slopes", "Sloped tops and bottoms get solid infill where the shell, measured across the surface, would be thinner than the walls or the top and bottom layers. Critical only skips pieces narrower than half a line.", &mut p.shell_check, b.shell_check, &crate::profiles::ShellCheck::ALL, crate::profiles::ShellCheck::label, true);
            r.int(ui, "Solid layer every", "A whole solid layer every this many layers, for strength. 0 for none.", &mut p.solid_every, b.solid_every, 0..=100, true);
            r.pick(ui, "Top pattern", "", &mut p.top_pattern, b.top_pattern, &SurfacePattern::ALL, SurfacePattern::label, true);
            r.pick(ui, "Bottom pattern", "", &mut p.bottom_pattern, b.bottom_pattern, &SurfacePattern::ALL, SurfacePattern::label, true);
            r.num(ui, "Top surface density", "Fill the top surface less than solid to save time; 100 is solid.", &mut p.top_density, b.top_density, 10.0..=100.0, "%", 0, true);
            r.num(ui, "Bottom surface density", "Fill the bottom surface less than solid; 100 is solid.", &mut p.bottom_density, b.bottom_density, 10.0..=100.0, "%", 0, true);
            group(ui, r, "INFILL");
            r.num(ui, "Infill density", "How full the inside is. 15% suits most decorative prints.", &mut p.infill_density, b.infill_density, 0.0..=100.0, "%", 0, false);
            r.pick_pattern(ui, "Infill pattern", &mut p.infill_pattern, b.infill_pattern, false);
            r.num(ui, "Infill angle", "", &mut p.infill_angle, b.infill_angle, 0.0..=180.0, "°", 0, true);
            r.num(ui, "Infill anchor", "Longest link joining neighbouring infill lines. Longer links mean fewer travel moves. Zero uses the default.", &mut p.infill_anchor, b.infill_anchor, 0.0..=50.0, "mm", 1, true);
            r.num(ui, "Infill overlap", "How far infill reaches into the walls.", &mut p.infill_overlap, b.infill_overlap, 0.0..=50.0, "%", 0, true);
            r.int(ui, "Infill every", "Print the sparse infill once every this many layers, as tall as all of them. Faster; no taller than the nozzle is wide.", &mut p.infill_every, b.infill_every, 1..=10, true);
            r.int(ui, "Infill lines side by side", "Each infill line laid as this many lines next to each other, spaced so the density stays the same.", &mut p.infill_lines, b.infill_lines, 1..=5, true);
            group(ui, r, "SPECIAL");
            r.flag(ui, "Spiral vase", "One continuous wall rising in a spiral, with no top. Great for vases.", &mut p.spiral_vase, b.spiral_vase, false);
        }
        2 => {
            group(ui, r, "PRINT SPEEDS");
            r.num(ui, "First layer", "", &mut p.speed_first_layer, b.speed_first_layer, 1.0..=300.0, "mm/s", 0, false);
            r.num(ui, "Outer wall", "", &mut p.speed_outer, b.speed_outer, 1.0..=1000.0, "mm/s", 0, false);
            r.num(ui, "Inner wall", "", &mut p.speed_inner, b.speed_inner, 1.0..=1000.0, "mm/s", 0, false);
            r.num(ui, "Sparse infill", "", &mut p.speed_infill, b.speed_infill, 1.0..=1000.0, "mm/s", 0, false);
            r.num(ui, "Solid infill", "", &mut p.speed_solid, b.speed_solid, 1.0..=1000.0, "mm/s", 0, true);
            r.num(ui, "Top surface", "", &mut p.speed_top, b.speed_top, 1.0..=1000.0, "mm/s", 0, true);
            r.num(ui, "Gap fill", "", &mut p.speed_gap, b.speed_gap, 1.0..=1000.0, "mm/s", 0, true);
            r.num(ui, "Support speed", "", &mut p.speed_support, b.speed_support, 1.0..=1000.0, "mm/s", 0, true);
            r.num(ui, "Bridge", "", &mut p.speed_bridge, b.speed_bridge, 1.0..=500.0, "mm/s", 0, true);
            r.num(ui, "Overhang", "", &mut p.speed_overhang, b.speed_overhang, 1.0..=500.0, "mm/s", 0, true);
            r.flag(ui, "Slow down by overhang", "Slows walls by how much of the line hangs in the air, in four steps. Zero leaves a step at the usual speed.", &mut p.overhang_tiers, b.overhang_tiers, true);
            if p.overhang_tiers || !r.filter.is_empty() {
                r.num(ui, "Speed, overhang up to 25%", "", &mut p.speed_overhang_1, b.speed_overhang_1, 0.0..=500.0, "mm/s", 0, true);
                r.num(ui, "Speed, overhang up to 50%", "", &mut p.speed_overhang_2, b.speed_overhang_2, 0.0..=500.0, "mm/s", 0, true);
                r.num(ui, "Speed, overhang up to 75%", "", &mut p.speed_overhang_3, b.speed_overhang_3, 0.0..=500.0, "mm/s", 0, true);
                r.num(ui, "Speed, overhang up to 100%", "", &mut p.speed_overhang_4, b.speed_overhang_4, 0.0..=500.0, "mm/s", 0, true);
            }
            r.num(ui, "Ironing speed", "", &mut p.ironing_speed, b.ironing_speed, 1.0..=300.0, "mm/s", 0, true);
            r.num(ui, "Travel", "How fast the head moves without printing.", &mut p.speed_travel, b.speed_travel, 1.0..=1500.0, "mm/s", 0, false);
            group(ui, r, "ACCELERATION");
            r.num(ui, "Outer wall acceleration", "", &mut p.accel_outer, b.accel_outer, 100.0..=30000.0, "mm/s²", 0, true);
            r.num(ui, "Default acceleration", "", &mut p.accel_default, b.accel_default, 100.0..=30000.0, "mm/s²", 0, true);
            r.num(ui, "Travel acceleration", "", &mut p.accel_travel, b.accel_travel, 100.0..=30000.0, "mm/s²", 0, true);
            let same = "Zero uses the default acceleration.";
            r.num(ui, "Inner wall acceleration", same, &mut p.accel_inner, b.accel_inner, 0.0..=30000.0, "mm/s²", 0, true);
            r.num(ui, "Sparse infill acceleration", same, &mut p.accel_infill, b.accel_infill, 0.0..=30000.0, "mm/s²", 0, true);
            r.num(ui, "Solid infill acceleration", same, &mut p.accel_solid, b.accel_solid, 0.0..=30000.0, "mm/s²", 0, true);
            r.num(ui, "Top surface acceleration", same, &mut p.accel_top, b.accel_top, 0.0..=30000.0, "mm/s²", 0, true);
            r.num(ui, "Bridge acceleration", same, &mut p.accel_bridge, b.accel_bridge, 0.0..=30000.0, "mm/s²", 0, true);
            r.num(ui, "First layer acceleration", same, &mut p.accel_first_layer, b.accel_first_layer, 0.0..=30000.0, "mm/s²", 0, true);
            group(ui, r, "TRAVEL");
            r.flag(ui, "Avoid crossing walls", "Skip retraction when a move stays inside the part.", &mut p.avoid_crossing_walls, b.avoid_crossing_walls, true);
            r.num(ui, "Shortest retract distance", "Moves shorter than this don't retract.", &mut p.retract_min_travel, b.retract_min_travel, 0.0..=20.0, "mm", 1, true);
        }
        3 => {
            group(ui, r, "SUPPORTS");
            r.pick_support(ui, "Support type", "Tree supports use less plastic and are easier to remove. Installed support plugins add types of their own.", &mut p.support, &mut p.support_plugin, (b.support, &b.support_plugin), false);
            // A support plugin decides where supports go and how they are shaped; the gaps and
            // how support and interface are filled still count.
            let own_rules = p.support != SupportKind::Plugin || !r.filter.is_empty();
            if own_rules {
                r.pick(ui, "Support style", "Snug supports follow the outline of what they hold up; grid supports fill a rectangle around it.", &mut p.support_style, b.support_style, &SupportStyle::ALL, SupportStyle::label, true);
                r.num(ui, "Support from angle", "Surfaces shallower than this get supports.", &mut p.support_angle, b.support_angle, 5.0..=85.0, "°", 0, false);
            }
            r.flag(ui, "Only from the plate", "Never build supports on top of the model.", &mut p.support_plate_only, b.support_plate_only, false);
            r.int(ui, "Top gap", "Empty layers between support and model, for easy removal. Support that stands on the model keeps the same gap below it.", &mut p.support_z_gap, b.support_z_gap, 0..=5, true);
            r.num(ui, "Side gap", "", &mut p.support_xy_gap, b.support_xy_gap, 0.0..=5.0, "mm", 2, true);
            r.num(ui, "Support spacing", "", &mut p.support_spacing, b.support_spacing, 0.5..=20.0, "mm", 1, true);
            if own_rules {
                r.int(ui, "Interface layers", "Dense layers just under the model.", &mut p.support_interface_layers, b.support_interface_layers, 0..=10, true);
            }
            r.num(ui, "Interface spacing", "", &mut p.support_interface_spacing, b.support_interface_spacing, 0.1..=5.0, "mm", 2, true);
            r.pick(ui, "Interface pattern", "Lines cross the layer below; grid lays both ways on every layer; concentric follows the outline; interlaced turns a right angle every layer.", &mut p.support_interface_pattern, b.support_interface_pattern, &crate::profiles::InterfacePattern::ALL, crate::profiles::InterfacePattern::label, true);
            r.flag(ui, "Iron the support top", "Irons the top of the support, so the underside of the model comes out smoother.", &mut p.support_ironing, b.support_ironing, true);
            r.pick(ui, "Support base pattern", "Lines stacked into thin walls, crossed lines that turn every layer, honeycomb, or lightning, which keeps only what the interface above needs and thins out toward the plate.", &mut p.support_base, b.support_base, &crate::profiles::SupportBase::ALL, crate::profiles::SupportBase::label, true);
            r.num(ui, "Support layer height", "Print the support body in thicker layers than the model, to save time: a whole number of the model's layers, no taller than the nozzle is wide. 0 keeps the model's layers.", &mut p.support_layer_height, b.support_layer_height, 0.0..=1.0, "mm", 2, true);
            if own_rules {
                r.num(ui, "Tree branch angle", "", &mut p.tree_branch_angle, b.tree_branch_angle, 10.0..=70.0, "°", 0, true);
                r.num(ui, "Tree tip radius", "", &mut p.tree_tip_radius, b.tree_tip_radius, 0.2..=5.0, "mm", 2, true);
            }
            if p.support == SupportKind::Organic || !r.filter.is_empty() {
                r.num(ui, "Organic branch angle", "How far a branch may lean from upright to go round the model.", &mut p.organic_angle, b.organic_angle, 5.0..=75.0, "°", 0, true);
                r.num(ui, "Organic branch diameter", "How thick a single branch grows on its way down. Where branches join, the trunk carries the thickness of all of them.", &mut p.organic_diameter, b.organic_diameter, 1.0..=10.0, "mm", 1, true);
                r.num(ui, "Organic tip diameter", "How thick a branch is where it touches the model. Thinner tips break away more cleanly.", &mut p.organic_tip, b.organic_tip, 0.3..=5.0, "mm", 2, true);
            }
            group(ui, r, "BRIDGES");
            r.num(ui, "Bridge flow", "", &mut p.bridge_flow, b.bridge_flow, 0.3..=1.5, "", 2, true);
            r.flag(ui, "Thick bridges", "Print bridges as round strands as wide as the nozzle, which sag less over long gaps.", &mut p.thick_bridges, b.thick_bridges, true);
            r.flag(ui, "Extra bridge layer", "The layer on top of a bridge is laid as a bridge too, across the first, for a flatter surface above it.", &mut p.extra_bridge_layer, b.extra_bridge_layer, true);
            r.flag(ui, "Counterbore bridging", "Where a screw hole starts on top of a wider hole, bridge in two steps so every line is held at both ends.", &mut p.counterbore_bridging, b.counterbore_bridging, true);
            r.flag(ui, "Internal bridges", "Solid layers that lie on sparse infill are laid like bridges, with their own direction, spacing and flow.", &mut p.internal_bridges, b.internal_bridges, true);
            if p.internal_bridges || !r.filter.is_empty() {
                r.num(ui, "Internal bridge angle", "Direction of the lines; 0 picks the shortest span.", &mut p.internal_bridge_angle, b.internal_bridge_angle, 0.0..=180.0, "°", 0, true);
                r.num(ui, "Internal bridge density", "", &mut p.internal_bridge_density, b.internal_bridge_density, 10.0..=100.0, "%", 0, true);
                r.num(ui, "Internal bridge flow", "", &mut p.internal_bridge_flow, b.internal_bridge_flow, 0.3..=1.5, "", 2, true);
            }
        }
        _ => {
            group(ui, r, "BED ADHESION");
            r.int(ui, "Skirt loops", "Lines around the print that prime the nozzle.", &mut p.skirt_loops, b.skirt_loops, 0..=20, false);
            r.num(ui, "Skirt distance", "", &mut p.skirt_distance, b.skirt_distance, 0.0..=50.0, "mm", 1, true);
            r.int(ui, "Skirt height", "How many layers tall the skirt is.", &mut p.skirt_height, b.skirt_height, 1..=100, true);
            r.flag(ui, "Draft shield", "The skirt goes all the way up, as a thin wall that keeps drafts and cold air off the print.", &mut p.draft_shield, b.draft_shield, true);
            r.flag(ui, "Skirt round each model", "A skirt round each model instead of one round the whole print. Skirts of models close together join into one.", &mut p.skirt_per_object, b.skirt_per_object, true);
            r.num(ui, "Brim width", "A flat border that helps parts stay down.", &mut p.brim_width, b.brim_width, 0.0..=50.0, "mm", 1, false);
            r.flag(ui, "Brim where needed", "Instead of the brim width: a brim only for models that stand tall on a narrow or small foot, wider the taller they are.", &mut p.brim_auto, b.brim_auto, false);
            r.pick(ui, "Brim type", "Put the brim outside the part, inside its holes, or both.", &mut p.brim_type, b.brim_type, &BrimType::ALL, BrimType::label, true);
            r.num(ui, "Mouse ear angle", "With mouse ears, pads go on outer corners sharper than this.", &mut p.brim_ear_angle, b.brim_ear_angle, 30.0..=170.0, "°", 0, true);
            r.int(ui, "Raft layers", "A disposable base under the whole print.", &mut p.raft_layers, b.raft_layers, 0..=10, false);
            r.num(ui, "Raft margin", "", &mut p.raft_margin, b.raft_margin, 0.0..=30.0, "mm", 1, true);
            group(ui, r, "SEVERAL FILAMENTS");
            r.flag(ui, "Prime tower", "A small tower to clear old colour after each change.", &mut p.prime_tower, b.prime_tower, false);
            r.num(ui, "Tower width", "", &mut p.tower_width, b.tower_width, 5.0..=100.0, "mm", 0, true);
            r.num(ui, "Purge per change", "", &mut p.purge_volume, b.purge_volume, 0.0..=500.0, "mm³", 0, true);
            flush_table(ui, r, p);
            r.num(ui, "Tower X", "", &mut p.tower_x, b.tower_x, 0.0..=1000.0, "mm", 0, true);
            r.num(ui, "Tower Y", "", &mut p.tower_y, b.tower_y, 0.0..=1000.0, "mm", 0, true);
            r.num(ui, "Tower base", "Extra loops round the tower's first layer, out to this width, so it stands firm.", &mut p.tower_brim, b.tower_brim, 0.0..=20.0, "mm", 1, true);
            r.flag(ui, "Tower ribs", "Fins on the tower's corners that brace a tall tower against the nozzle.", &mut p.tower_ribs, b.tower_ribs, true);
            r.flag(ui, "Purge into infill", "After a change, print the new filament's infill first so it takes up part of the purge. Less goes on the tower; the infill inside the part gets a little of the old colour.", &mut p.purge_into_infill, b.purge_into_infill, false);
            r.flag(ui, "Purge into support", "The same with support, which comes off after printing anyway.", &mut p.purge_into_support, b.purge_into_support, true);
            r.flag(ui, "Interlocking beams", "Where two filaments meet, beams of each reach into the other, so the parts hold together. Good for materials that don't stick to each other.", &mut p.interlock, b.interlock, false);
            r.num(ui, "Interlocking depth", "How far the beams reach into each side.", &mut p.interlock_depth, b.interlock_depth, 0.5..=10.0, "mm", 1, true);
            r.num(ui, "Interlocking beam width", "How wide each beam is; it is about as tall as it is wide.", &mut p.interlock_width, b.interlock_width, 0.3..=5.0, "mm", 2, true);
            group(ui, r, "FLOW RATIOS");
            let tip = "Multiplies the extrusion of this kind of line, on top of the filament's flow. Use it to tune one kind of line without touching the others.";
            r.num(ui, "Outer wall flow", tip, &mut p.flow_outer, b.flow_outer, 0.5..=1.5, "", 3, true);
            r.num(ui, "Inner wall flow", tip, &mut p.flow_inner, b.flow_inner, 0.5..=1.5, "", 3, true);
            r.num(ui, "Overhang flow", tip, &mut p.flow_overhang, b.flow_overhang, 0.5..=1.5, "", 3, true);
            r.num(ui, "Gap fill flow", tip, &mut p.flow_gap, b.flow_gap, 0.5..=1.5, "", 3, true);
            r.num(ui, "Sparse infill flow", tip, &mut p.flow_sparse, b.flow_sparse, 0.5..=1.5, "", 3, true);
            r.num(ui, "Solid infill flow", tip, &mut p.flow_solid, b.flow_solid, 0.5..=1.5, "", 3, true);
            r.num(ui, "Top surface flow", tip, &mut p.flow_top, b.flow_top, 0.5..=1.5, "", 3, true);
            r.num(ui, "Bottom surface flow", tip, &mut p.flow_bottom, b.flow_bottom, 0.5..=1.5, "", 3, true);
            r.num(ui, "Support flow", tip, &mut p.flow_support, b.flow_support, 0.5..=1.5, "", 3, true);
            r.num(ui, "Support interface flow", tip, &mut p.flow_interface, b.flow_interface, 0.5..=1.5, "", 3, true);
            r.num(ui, "First layer flow", tip, &mut p.flow_first_layer, b.flow_first_layer, 0.5..=1.5, "", 3, true);
            r.flag(ui, "Less flow in small areas", "Short infill lines in a small area get less plastic, so they don't bulge.", &mut p.small_area_flow, b.small_area_flow, true);
            if p.small_area_flow {
                r.text(ui, "Small area flow curve", "Pairs of size in mm and flow factor, separated by semicolons. A line or a small area of that size prints with that much of its plastic.", &mut p.small_area_curve, &b.small_area_curve, true);
            }
            r.num(ui, "Largest flow change", "How fast the flow may change from one line to the next, so walls stay even when the speed jumps. 0 for no limit.", &mut p.max_flow_change, b.max_flow_change, 0.0..=1000.0, "mm³/s²", 0, true);
            group(ui, r, "PRINT ORDER");
            const ORDER: [Sequence; 2] = [Sequence::ByLayer, Sequence::ByObject];
            r.pick(ui, "Print order", "One object at a time needs room for the print head to pass.", &mut p.sequence, b.sequence, &ORDER, |s| match s {
                Sequence::ByLayer => "All at once",
                Sequence::ByObject => "One at a time",
            }, false);
        }
    }
}

fn resin_tab(ui: &mut egui::Ui, r: &mut Rows, tab: usize, p: &mut ResinProcess, b: &ResinProcess) {
    match tab {
        0 => {
            group(ui, r, "LAYERS");
            r.num(ui, "Layer height", "Thinner layers show finer detail but take longer.", &mut p.layer_height, b.layer_height, 0.01..=0.3, "mm", 3, false);
            r.pick(ui, "Edge smoothing", "Softens the pixel steps. Sharp, Balanced and Smooth work out how much from the layer height and the printer's pixel size; Manual takes the number below.", &mut p.aa_mode, b.aa_mode, &AntiAlias::ALL, AntiAlias::label, false);
            if p.aa_mode == AntiAlias::Manual {
                r.int(ui, "Edge smoothing samples", "1 means off, 2 or 4 suit most prints, 8 is finest.", &mut p.anti_alias, b.anti_alias, 1..=8, false);
            }
            r.text(ui, "Grey curve", "How the greys on the edges are changed before they go to the screen, as pairs of percentages: grey drawn, grey sent. For example 0, 0; 30, 50; 100, 100 makes dim edges brighter so they cure. Empty leaves them as drawn.", &mut p.grey_curve, &b.grey_curve, true);
            r.flag(ui, "Dither greys", "For a screen with few shades of grey (see the printer's grey levels): spreads the greys over neighbouring pixels, so an edge keeps its shade on average.", &mut p.dither, b.dither, true);
            r.int(ui, "Z smoothing", "Draws each layer at several heights and blends them, so sloped surfaces and the top of the model get smooth steps instead of hard ones. 1 is off. Each extra height takes about as long as drawing the layer once more.", &mut p.z_samples, b.z_samples, 1..=8, true);
            r.num(ui, "Smoothing curve", "How the resin answers to partly lit pixels. Below 1 makes dim greys brighter, so thin edges still cure.", &mut p.z_gamma, b.z_gamma, 0.3..=3.0, "", 2, true);
            r.int(ui, "Dimmest grey", "A partly lit pixel never goes below this many percent, so it still cures.", &mut p.z_floor, b.z_floor, 0..=60, true);
            r.int(ui, "Bottom layers", "Layers cured longer so the print grips the plate.", &mut p.bottom_layers, b.bottom_layers, 0..=30, false);
            r.int(ui, "Transition layers", "Layers that step from bottom to normal exposure.", &mut p.transition_layers, b.transition_layers, 0..=30, true);
            r.num(ui, "Elephant foot fix", "Pulls bottom layers in to keep their size true.", &mut p.elephant_foot, b.elephant_foot, 0.0..=0.5, "mm", 3, true);
            r.pick(ui, "Draw layers on", "Which part of the computer draws the layer pictures. The default times both and picks the faster.", &mut p.layer_engine, b.layer_engine, &LayerEngine::ALL, LayerEngine::label, true);
        }
        1 => {
            group(ui, r, "MOVEMENT BETWEEN LAYERS");
            r.num(ui, "Lift height", "", &mut p.lift_height, b.lift_height, 0.5..=30.0, "mm", 1, false);
            r.num(ui, "Lift speed", "", &mut p.lift_speed, b.lift_speed, 5.0..=600.0, "mm/min", 0, false);
            r.num(ui, "Return speed", "", &mut p.retract_speed, b.retract_speed, 5.0..=800.0, "mm/min", 0, false);
            r.num(ui, "Bottom lift height", "", &mut p.bottom_lift_height, b.bottom_lift_height, 0.5..=30.0, "mm", 1, true);
            r.num(ui, "Bottom lift speed", "", &mut p.bottom_lift_speed, b.bottom_lift_speed, 5.0..=600.0, "mm/min", 0, true);
            let fast = "A second, faster part of the lift on top of the lift height: the plate peels off the film slowly, then moves on quickly. 0 lifts in one go.";
            r.num(ui, "Fast lift height", fast, &mut p.lift_height2, b.lift_height2, 0.0..=30.0, "mm", 1, true);
            r.num(ui, "Fast lift speed", "", &mut p.lift_speed2, b.lift_speed2, 5.0..=800.0, "mm/min", 0, true);
            r.num(ui, "Bottom fast lift height", fast, &mut p.bottom_lift_height2, b.bottom_lift_height2, 0.0..=30.0, "mm", 1, true);
            r.num(ui, "Bottom fast lift speed", "", &mut p.bottom_lift_speed2, b.bottom_lift_speed2, 5.0..=800.0, "mm/min", 0, true);
            r.num(ui, "Slow return height", "The last stretch of the way down, close to the film, at the slow return speed, so the plate settles gently. 0 is off.", &mut p.retract_height2, b.retract_height2, 0.0..=30.0, "mm", 1, true);
            r.num(ui, "Slow return speed", "", &mut p.retract_speed2, b.retract_speed2, 5.0..=800.0, "mm/min", 0, true);
            r.num(ui, "Light-off delay", "Rest before each exposure so resin settles.", &mut p.light_off, b.light_off, 0.0..=30.0, "s", 1, false);
            // Follows the light-off delay until it is set on its own.
            let mut bottom_off = p.bottom_light_off.unwrap_or(p.light_off);
            let was = bottom_off;
            r.num(ui, "Bottom light-off delay", "Rest before each bottom layer's exposure.", &mut bottom_off, b.bottom_light_off.unwrap_or(b.light_off), 0.0..=60.0, "s", 1, true);
            if bottom_off != was {
                p.bottom_light_off = Some(bottom_off);
            }
            let cure = "Rest after each exposure, before the lift, so the layer firms up.";
            r.num(ui, "Wait after exposure", cure, &mut p.wait_after_cure, b.wait_after_cure, 0.0..=60.0, "s", 1, true);
            r.num(ui, "Bottom wait after exposure", cure, &mut p.bottom_wait_after_cure, b.bottom_wait_after_cure, 0.0..=60.0, "s", 1, true);
            let lift = "Rest at the top of the lift, so resin flows back under the plate.";
            r.num(ui, "Wait after lift", lift, &mut p.wait_after_lift, b.wait_after_lift, 0.0..=60.0, "s", 1, true);
            r.num(ui, "Bottom wait after lift", lift, &mut p.bottom_wait_after_lift, b.bottom_wait_after_lift, 0.0..=60.0, "s", 1, true);
        }
        2 => {
            group(ui, r, "PLACING");
            r.num(ui, "Lift off the plate", "Room under the model for supports.", &mut p.lift_from_plate, b.lift_from_plate, 0.0..=40.0, "mm", 1, false);
            r.flag(ui, "Lift automatically", "Lift each model to a height that suits its size when supports are added: more room under a large one, so its supports can branch and be braced. Never lower than the lift above.", &mut p.auto_lift, b.auto_lift, true);
            r.num(ui, "Support needed from", "Surfaces shallower than this get supports.", &mut p.support_angle, b.support_angle, 5.0..=85.0, "°", 0, false);
            r.num(ui, "Spacing", "Closer supports hold better but leave more marks.", &mut p.support_spacing, b.support_spacing, 1.0..=20.0, "mm", 1, false);
            r.num(ui, "Coverage", "Share of the undersides held by a tip close enough. Less than 100 leaves small gaps on gentle areas, for fewer marks.", &mut p.support_coverage, b.support_coverage, 50.0..=100.0, "%", 0, true);
            r.num(ui, "Large flat areas", "Large flat undersides stick to the film as it lifts. This many percent more tips hold them.", &mut p.support_flat_extra, b.support_flat_extra, 0.0..=200.0, "%", 0, true);
            r.num(ui, "Wider on slopes", "A slope that nearly holds itself needs fewer supports. This many percent more room between tips there; 0 places them as close as under a flat underside.", &mut p.support_slope_extra, b.support_slope_extra, 0.0..=200.0, "%", 0, true);
            r.num(ui, "Smallest underside", "Undersides smaller than this get no supports, for fewer marks. A part that starts in mid-air is always held. 0 holds them all.", &mut p.support_min_area, b.support_min_area, 0.0..=100.0, "mm²", 1, true);
            r.int(ui, "Ring at low points", "Tips in a small ring around the lowest point of a part that starts in mid-air, so its first layers don't tear off or wobble. 0 holds it with one tip.", &mut p.island_ring_count, b.island_ring_count, 0..=8, true);
            r.num(ui, "Ring size", "", &mut p.island_ring_radius, b.island_ring_radius, 0.3..=5.0, "mm", 1, true);
            r.flag(ui, "Teeth on low edges", "A part standing on an edge or a corner gets short, thicker supports along that edge, so it doesn't twist in the peel.", &mut p.stabilizers, b.stabilizers, true);
            r.num(ui, "Teeth up to", "How far up the part the teeth reach, in percent of its height.", &mut p.stabilizer_height, b.stabilizer_height, 1.0..=50.0, "%", 0, true);
            group(ui, r, "SHAPE");
            r.num(ui, "Tip diameter", "Where the support touches the model.", &mut p.tip_diameter, b.tip_diameter, 0.1..=2.0, "mm", 2, false);
            r.num(ui, "Contact depth", "How far a tip sinks into the surface. Shallower snaps off more cleanly; deeper holds better.", &mut p.contact_depth, b.contact_depth, 0.0..=0.6, "mm", 2, false);
            r.pick(ui, "Tip shape", "A cone ends flat and is the easiest to snap off. A ball leaves a mark of the same size however the support leans.", &mut p.tip_shape, b.tip_shape, &crate::profiles::TipShape::ALL, crate::profiles::TipShape::label, true);
            r.num(ui, "Tip length", "", &mut p.tip_length, b.tip_length, 0.5..=8.0, "mm", 1, true);
            r.num(ui, "Tip on thin parts", "Widest a tip may be under a part thinner than itself, such as a finger or a sword, in percent of the part's width.", &mut p.tip_fit, b.tip_fit, 30.0..=100.0, "%", 0, true);
            r.num(ui, "Tip leans up to", "A tip leaves the surface straight on, but never leans further from upright than this.", &mut p.tip_lean, b.tip_lean, 0.0..=75.0, "°", 0, true);
            r.num(ui, "Pillar diameter", "", &mut p.pillar_diameter, b.pillar_diameter, 0.4..=6.0, "mm", 1, false);
            r.flag(ui, "Thicker for large models", "Tall, large or heavy models get thicker supports. The sizes set here stay the smallest.", &mut p.support_auto_size, b.support_auto_size, true);
            r.num(ui, "Thicker at most", "How many times as thick supports may get for a large model.", &mut p.support_max_growth, b.support_max_growth, 1.0..=3.0, "×", 2, true);
            r.num(ui, "Base diameter", "", &mut p.base_diameter, b.base_diameter, 1.0..=15.0, "mm", 1, true);
            r.num(ui, "Base cone height", "Height over which a foot narrows from the base diameter to the pillar.", &mut p.base_cone, b.base_cone, 0.1..=10.0, "mm", 1, true);
            r.num(ui, "Base disc height", "A flat disc under each foot, for more grip on the plate. 0 leaves it out.", &mut p.base_disc, b.base_disc, 0.0..=5.0, "mm", 1, true);
            r.flag(ui, "Bases on the raft", "Give pillars their wide base on a raft too, not only on the bare plate.", &mut p.base_on_raft, b.base_on_raft, true);
            r.num(ui, "Join pillars within", "Nearby supports share a pillar, like a tree.", &mut p.branch_merge, b.branch_merge, 0.0..=30.0, "mm", 1, true);
            r.int(ui, "Branches per pillar", "Most supports that may join one pillar beside its own. 0 gives each its own pillar.", &mut p.branch_count, b.branch_count, 0..=50, true);
            r.num(ui, "Branches lean up to", "Furthest a branch leans from upright. More lets supports share a pillar further away, but flat branches print badly.", &mut p.branch_lean, b.branch_lean, 15.0..=70.0, "°", 0, true);
            r.num(ui, "Branch thickness", "Thickness of branches and of the neck below a tip, in percent of the pillar.", &mut p.branch_thickness, b.branch_thickness, 30.0..=100.0, "%", 0, true);
            r.pick(ui, "Cross-bracing", "Ties tall pillars together so they don't sway: each to its nearest neighbour, or each in two directions, with a kickstand for a pillar that can't be tied both ways.", &mut p.bracing, b.bracing, &crate::profiles::Bracing::ALL, crate::profiles::Bracing::label, false);
            if p.bracing != crate::profiles::Bracing::Off || !r.filter.is_empty() {
                r.pick(ui, "Brace pattern", "Zigzag goes up from one pillar to the other and back. One way uses about as much resin, all leaning the same way. Crossed puts two at each height, like an X: the stiffest.", &mut p.brace_pattern, b.brace_pattern, &crate::profiles::BracePattern::ALL, crate::profiles::BracePattern::label, true);
                r.num(ui, "Brace thickness", "0 follows the pillars. Never thicker than the pillars it ties.", &mut p.brace_diameter, b.brace_diameter, 0.0..=4.0, "mm", 2, true);
                r.num(ui, "First brace at", "Height of the lowest brace above the foot.", &mut p.brace_start, b.brace_start, 0.0..=30.0, "mm", 1, true);
                r.num(ui, "Gap between braces", "Free height between one brace and the next. 0 puts one right after another.", &mut p.brace_gap, b.brace_gap, 0.0..=50.0, "mm", 1, true);
                r.num(ui, "Brace pillars within", "Furthest apart two pillars may stand to be tied together.", &mut p.brace_reach, b.brace_reach, 3.5..=50.0, "mm", 1, true);
                r.num(ui, "Brace pillars from", "Shorter pillars than this stand on their own.", &mut p.brace_from, b.brace_from, 2.0..=100.0, "mm", 1, true);
            }
            r.flag(ui, "Allow on the model", "Let a support stand on the model, only where a part would otherwise fall off and nothing else can reach it.", &mut p.supports_on_model, b.supports_on_model, true);
            if p.supports_on_model || !r.filter.is_empty() {
                r.num(ui, "Lean on the model", "How far a support that stands on the model may lean to find a spot for its foot. 0 only looks straight down.", &mut p.model_lean, b.model_lean, 0.0..=60.0, "°", 0, true);
            }
            group(ui, r, "RAFT");
            r.flag(ui, "Raft", "A flat base tying all pillars together on the plate.", &mut p.raft, b.raft, false);
            r.pick(ui, "Raft type", "Solid is one slab. Lines are bars with gaps for the resin to flow through, tied by a solid rim and solid discs under the feet. A wall with gaps stiffens the raft's rim and lets the resin drain. Only a wall leaves the pillars standing on the plate.", &mut p.raft_type, b.raft_type, &crate::profiles::RaftType::ALL, crate::profiles::RaftType::label, true);
            if p.raft_type.has_wall() || !r.filter.is_empty() {
                r.num(ui, "Wall height", "", &mut p.raft_wall_height, b.raft_wall_height, 0.2..=10.0, "mm", 1, true);
                r.num(ui, "Raft wall thickness", "", &mut p.raft_wall_thickness, b.raft_wall_thickness, 0.3..=5.0, "mm", 1, true);
                r.num(ui, "Wall gap width", "The gaps in the raft's wall, where resin drains. 0 makes them as wide as a vent hole.", &mut p.raft_wall_gap, b.raft_wall_gap, 0.0..=10.0, "mm", 1, true);
                r.num(ui, "Wall gap every", "How far apart the gaps in the raft's wall are.", &mut p.raft_wall_gap_every, b.raft_wall_gap_every, 2.0..=50.0, "mm", 1, true);
            }
            if p.raft_type.has_lines() || !r.filter.is_empty() {
                r.num(ui, "Raft line width", "", &mut p.raft_line_width, b.raft_line_width, 0.4..=10.0, "mm", 1, true);
                r.num(ui, "Raft line height", "Lower lines save resin and let more of it flow. The rim and the discs under the feet keep the raft's thickness. 0 is as thick as the raft.", &mut p.raft_line_height, b.raft_line_height, 0.0..=5.0, "mm", 1, true);
            }
            r.num(ui, "Raft thickness", "", &mut p.raft_height, b.raft_height, 0.2..=5.0, "mm", 1, true);
            r.num(ui, "Raft margin", "", &mut p.raft_margin, b.raft_margin, 0.0..=15.0, "mm", 1, true);
            r.num(ui, "Raft edge slope", "Makes the raft's foot wider than its top, so the edge doesn't peel off the plate.", &mut p.raft_chamfer, b.raft_chamfer, 0.0..=3.0, "mm", 1, true);
            r.flag(ui, "Raft vent holes", "Round holes through the raft save resin, let it flow and lower the pull while peeling.", &mut p.raft_vents, b.raft_vents, true);
            r.num(ui, "Vent hole size", "", &mut p.raft_vent_width, b.raft_vent_width, 0.5..=5.0, "mm", 1, true);
            r.num(ui, "Vent hole spacing", "", &mut p.raft_vent_pitch, b.raft_vent_pitch, 2.0..=20.0, "mm", 1, true);
        }
        _ => {
            group(ui, r, "HOLLOWING");
            r.num(ui, "Wall thickness", "Thicker is stronger, thinner saves more resin.", &mut p.hollow_wall, b.hollow_wall, 0.5..=10.0, "mm", 1, false);
            r.num(ui, "Detail", "Smaller follows the shape more closely but takes longer.", &mut p.hollow_voxel, b.hollow_voxel, 0.2..=3.0, "mm", 2, true);
            r.flag(ui, "Inner lattice", "Thin bars inside the hollow for strength.", &mut p.hollow_infill, b.hollow_infill, false);
            r.pick(ui, "Fill with", "A lattice of bars in every direction, or upright pillars from the floor of the hollow to its ceiling, which leave more room for resin to drain.", &mut p.hollow_fill, b.hollow_fill, &HollowFill::ALL, HollowFill::label, true);
            r.num(ui, "Lattice spacing", "", &mut p.hollow_infill_spacing, b.hollow_infill_spacing, 3.0..=30.0, "mm", 1, true);
            r.pick(ui, "Open face", "Leave the hollow open at the bottom or the top, as the model stands when hollowed. A figure on a flat base drains through its open bottom and needs no holes.", &mut p.hollow_open, b.hollow_open, &HollowOpen::ALL, HollowOpen::label, false);
            r.num(ui, "Drain hole size", "Hollow prints need holes for resin to escape.", &mut p.drain_diameter, b.drain_diameter, 0.5..=15.0, "mm", 1, false);
            let (mut shape, base_shape) = (p.drain_shape(), b.drain_shape());
            r.pick(ui, "Drain hole shape", "Oval holes are longer up the slope of the surface: they let more resin out without being wider. A funnel is wider where it opens, like a countersunk screw hole, which makes it easier to fill with a plug.", &mut shape, base_shape, &DrainShape::ALL, DrainShape::label, false);
            if shape != p.drain_shape() {
                p.drain_shape = Some(shape);
                if shape == DrainShape::Oval && p.drain_length <= p.drain_diameter {
                    // An oval as long as it is wide would still be round.
                    p.drain_length = p.drain_diameter * 2.0;
                }
            }
            if shape == DrainShape::Oval {
                r.num(ui, "Drain hole length", "How long oval holes are up the slope of the surface. They are as wide as the hole size.", &mut p.drain_length, b.drain_length, 0.0..=30.0, "mm", 1, false);
            }
            if shape == DrainShape::Funnel {
                r.num(ui, "Funnel opening", "How wide a funnel hole is where it opens. It narrows at 45 degrees to the hole size.", &mut p.drain_opening, b.drain_opening, 1.0..=30.0, "mm", 1, false);
            }
            r.num(ui, "Drain hole depth", "How far new holes reach into the model. It only has to get through the wall. 0 lets the size of the model decide: half its smallest side, from 3 to 40 mm.", &mut p.drain_depth, b.drain_depth, 0.0..=60.0, "mm", 1, false);
        }
    }
}

/// Purge volume for each pair of filaments.
fn flush_table(ui: &mut egui::Ui, r: &mut Rows, p: &mut FdmProcess) {
    if !r.visible("Flush volumes", true) {
        return;
    }
    let n = r.filaments.max(2);
    ui.collapsing(crate::i18n::tr("Flush volumes"), |ui| {
        ui.label(RichText::new(crate::i18n::tr("Plastic purged when changing from the filament in the row to the one in the column, in mm³.")).small().color(ui_dim()));
        if p.flush.len() != n * n {
            p.flush = vec![p.purge_volume; n * n];
        }
        egui::Grid::new("flush").num_columns(n + 1).show(ui, |ui| {
            ui.label("");
            for j in 0..n {
                ui.label(format!("{}", j + 1));
            }
            ui.end_row();
            for i in 0..n {
                ui.label(format!("{}", i + 1));
                for j in 0..n {
                    if i == j {
                        ui.label("–");
                    } else {
                        ui.add(egui::DragValue::new(&mut p.flush[i * n + j]).range(0.0..=2000.0).speed(1.0).max_decimals(0));
                    }
                }
                ui.end_row();
            }
        });
        if ui.button(crate::i18n::tr("Use the same for every change")).clicked() {
            p.flush.clear();
        }
    });
}

fn line(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.label(label);
    add(ui);
    ui.end_row();
}

fn num<'a>(v: &'a mut f32, lo: f32, hi: f32, unit: &str) -> impl egui::Widget + use<'a> {
    let suffix = if unit.is_empty() { String::new() } else { format!(" {unit}") };
    egui::DragValue::new(v).range(lo..=hi).speed(((hi - lo) * 0.002).max(0.001)).suffix(suffix)
}

fn fdm_printer_editor(ui: &mut egui::Ui, p: &mut FdmPrinter) {
    egui::Grid::new("fdm_printer_grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
        line(ui, "Name", |ui| {
            ui.text_edit_singleline(&mut p.name);
        });
        line(ui, "Bed width (X)", |ui| {
            ui.add(num(&mut p.bed_x, 10.0, 2000.0, "mm"));
        });
        line(ui, "Bed depth (Y)", |ui| {
            ui.add(num(&mut p.bed_y, 10.0, 2000.0, "mm"));
        });
        line(ui, "Height", |ui| {
            ui.add(num(&mut p.height, 10.0, 2000.0, "mm"));
        });
        line(ui, "Round bed", |ui| {
            ui.checkbox(&mut p.round_bed, "");
        });
        line(ui, "Origin at centre", |ui| {
            ui.checkbox(&mut p.origin_center, "");
        });
        line(ui, "No-go areas", |ui| {
            ui.vertical(|ui| {
                let mut remove = None;
                for (i, a) in p.exclude_areas.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        for (k, hint) in ["x", "y", "width", "depth"].iter().enumerate() {
                            ui.add(egui::DragValue::new(&mut a[k]).range(0.0..=2000.0).speed(0.5).max_decimals(1)).on_hover_text(*hint);
                        }
                        if ui.small_button("×").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    p.exclude_areas.remove(i);
                }
                if ui.small_button(crate::i18n::tr("Add area")).on_hover_text(crate::i18n::tr("A part of the bed nothing may sit on, in mm from the front left corner")).clicked() {
                    p.exclude_areas.push([0.0, 0.0, 20.0, 20.0]);
                }
            });
        });
        line(ui, "Nozzle", |ui| {
            ui.add(num(&mut p.nozzle, 0.1, 2.0, "mm"));
        });
        line(ui, "Filament tools", |ui| {
            ui.add(egui::DragValue::new(&mut p.extruders).range(1..=16));
        });
        if p.extruders > 1 {
            // Every tool gets its own nozzle size; new ones start at the main size.
            let tools = p.extruders as usize;
            let main = p.nozzle;
            p.tool_nozzles.resize(tools, main);
            for t in 0..tools {
                line(ui, &format!("Nozzle, tool {}", t + 1), |ui| {
                    ui.add(num(&mut p.tool_nozzles[t], 0.1, 2.0, "mm"));
                });
            }
        }
        line(ui, "Firmware", |ui| {
            egui::ComboBox::from_id_salt("firmware").selected_text(p.firmware.label()).show_ui(ui, |ui| {
                for f in Firmware::ALL {
                    ui.selectable_value(&mut p.firmware, f, f.label());
                }
            });
        });
        line(ui, "Top speed", |ui| {
            ui.add(num(&mut p.max_speed, 10.0, 2000.0, "mm/s"));
        });
        line(ui, "Top acceleration", |ui| {
            ui.add(num(&mut p.max_accel, 100.0, 50000.0, "mm/s²"));
        });
        line(ui, "Cornering speed", |ui| {
            ui.add(num(&mut p.corner_speed, 1.0, 50.0, "mm/s"));
        });
        line(ui, "Send limits to the printer", |ui| {
            ui.checkbox(&mut p.emit_limits, "").on_hover_text(crate::i18n::tr("Sends the top speed, top acceleration and cornering speed (and the Z and extruder limits below, when set) at the start of the print. Klipper only takes the first three."));
        });
        if p.emit_limits {
            line(ui, "Top speed, Z", |ui| {
                ui.add(num(&mut p.max_speed_z, 0.0, 200.0, "mm/s"));
            });
            line(ui, "Top acceleration, Z", |ui| {
                ui.add(num(&mut p.max_accel_z, 0.0, 10000.0, "mm/s²"));
            });
            line(ui, "Top speed, extruder", |ui| {
                ui.add(num(&mut p.max_speed_e, 0.0, 200.0, "mm/s"));
            });
            line(ui, "Top acceleration, extruder", |ui| {
                ui.add(num(&mut p.max_accel_e, 0.0, 50000.0, "mm/s²"));
            });
        }
        line(ui, "Retraction length", |ui| {
            ui.add(num(&mut p.retract_length, 0.0, 20.0, "mm"));
        });
        line(ui, "Retraction speed", |ui| {
            ui.add(num(&mut p.retract_speed, 1.0, 200.0, "mm/s"));
        });
        line(ui, "Return speed", |ui| {
            ui.add(num(&mut p.deretract_speed, 1.0, 200.0, "mm/s"));
        });
        line(ui, "Lift during travel", |ui| {
            ui.add(num(&mut p.z_hop, 0.0, 5.0, "mm"));
        });
        line(ui, "Lift type", |ui| {
            egui::ComboBox::from_id_salt("z_hop_type").selected_text(crate::i18n::tr(p.z_hop_type.label())).show_ui(ui, |ui| {
                for t in ZHopType::ALL {
                    ui.selectable_value(&mut p.z_hop_type, t, crate::i18n::tr(t.label()));
                }
            });
        });
        if p.z_hop_type == ZHopType::Slope {
            line(ui, "Slope angle", |ui| {
                ui.add(num(&mut p.z_hop_slope_angle, 1.0, 60.0, "°"));
            });
        }
        line(ui, "Lift only above", |ui| {
            ui.add(num(&mut p.z_hop_above, 0.0, 500.0, "mm"));
        });
        line(ui, "Lift only below", |ui| {
            ui.add(num(&mut p.z_hop_below, 0.0, 500.0, "mm")).on_hover_text(crate::i18n::tr("Zero lifts at every height."));
        });
        line(ui, "Retract at layer change", |ui| {
            ui.checkbox(&mut p.retract_layer_change, "").on_hover_text(crate::i18n::tr("Always pull the filament back when moving up to the next layer, even when the move is short."));
        });
        line(ui, "Wipe distance", |ui| {
            ui.add(num(&mut p.wipe_on_retract, 0.0, 10.0, "mm"));
        });
        line(ui, "Relative extrusion", |ui| {
            ui.checkbox(&mut p.relative_e, "");
        });
        line(ui, "Smooth arcs (G2/G3)", |ui| {
            ui.checkbox(&mut p.arc_fitting, "");
        });
        line(ui, "Input shaper X", |ui| {
            ui.add(num(&mut p.shaper_freq_x, 0.0, 300.0, "Hz"));
        });
        line(ui, "Input shaper Y", |ui| {
            ui.add(num(&mut p.shaper_freq_y, 0.0, 300.0, "Hz"));
        });
        line(ui, "Bed mesh over the print", |ui| {
            ui.checkbox(&mut p.adaptive_mesh, "").on_hover_text(crate::i18n::tr("Probe the bed only where the print goes: a G29 or BED_MESH_CALIBRATE line on its own in the start script gets the printed area added."));
        });
        line(ui, "Binary G-code", |ui| {
            ui.checkbox(&mut p.binary_gcode, "").on_hover_text(crate::i18n::tr("Save .bgcode files, as Prusa's newer printers read them."));
        });
        line(ui, "File name", |ui| {
            ui.add(egui::TextEdit::singleline(&mut p.file_name).hint_text("{name}_{filament_type}_{print_time}").desired_width(220.0))
                .on_hover_text(crate::i18n::tr("The name offered when saving: {name}, {print_time}, {filament_type}, {layer_height}, {nozzle} and {printer}. Empty uses the model's name."));
        });
        line(ui, "Label objects", |ui| {
            ui.checkbox(&mut p.label_objects, "");
        });
        line(ui, "Thumbnails", |ui| {
            ui.add(egui::TextEdit::singleline(&mut p.thumbnails).hint_text("48x48/PNG, 300x300/PNG").desired_width(220.0))
                .on_hover_text(crate::i18n::tr("Pictures of the plate for the printer's screen: width x height / format, separated by commas. Formats: PNG, JPG, QOI and BTT_TFT (BigTreeTech touch screens). Leave empty for none."));
        });
    });
    ui.add_space(6.0);
    ui.label(RichText::new(crate::i18n::tr("Start script")).strong());
    ui.add(egui::TextEdit::multiline(&mut p.start_gcode).font(egui::TextStyle::Monospace).desired_rows(6).desired_width(f32::INFINITY));
    ui.label(RichText::new(crate::i18n::tr("End script")).strong());
    ui.add(egui::TextEdit::multiline(&mut p.end_gcode).font(egui::TextStyle::Monospace).desired_rows(4).desired_width(f32::INFINITY));
    ui.label(RichText::new(crate::i18n::tr("Tool change script")).strong());
    ui.add(egui::TextEdit::multiline(&mut p.tool_change_gcode).font(egui::TextStyle::Monospace).desired_rows(2).desired_width(f32::INFINITY));
    ui.label(RichText::new(crate::i18n::tr("Pause script")).strong()).on_hover_text(crate::i18n::tr("Sent where you add a pause at a layer. Empty uses the usual command for the firmware."));
    ui.add(egui::TextEdit::multiline(&mut p.pause_gcode).font(egui::TextStyle::Monospace).desired_rows(1).desired_width(f32::INFINITY));
    ui.label(RichText::new(crate::i18n::tr("Before layer change script")).strong()).on_hover_text(crate::i18n::tr("Sent at every layer change, before the nozzle moves up. Can use {layer_num} and {layer_z}."));
    ui.add(egui::TextEdit::multiline(&mut p.before_layer_gcode).font(egui::TextStyle::Monospace).desired_rows(1).desired_width(f32::INFINITY));
    ui.label(RichText::new(crate::i18n::tr("After layer change script")).strong()).on_hover_text(crate::i18n::tr("Sent at every layer change, once the nozzle is at the new height. Can use {layer_num} and {layer_z}."));
    ui.add(egui::TextEdit::multiline(&mut p.layer_gcode).font(egui::TextStyle::Monospace).desired_rows(1).desired_width(f32::INFINITY));
    ui.label(RichText::new(crate::i18n::tr("Filament change script")).strong()).on_hover_text(crate::i18n::tr("Sent where you add a filament change at a layer. Empty uses M600."));
    ui.add(egui::TextEdit::multiline(&mut p.filament_change_gcode).font(egui::TextStyle::Monospace).desired_rows(1).desired_width(f32::INFINITY));
    ui.label(RichText::new(crate::i18n::tr("Scripts can use {bed_temp}, {nozzle_temp}, {bed_x}, {bed_y}, {height}, {layer_height}, {filament_type}, {nozzle_temp-50}, {nozzle_temp-90}, {chamber_temp}, {print_min_x}, {print_min_y}, {print_max_x}, {print_max_y}, and {tool} in tool changes.")).small().color(ui_dim()));
    ui.label(RichText::new(crate::i18n::tr("Scripts from OrcaSlicer, Bambu Studio and PrusaSlicer work too: their placeholders, sums and {if} blocks are filled in. A line with a placeholder HybridSlicer doesn't know is left out, and the slice says so.")).small().color(ui_dim()));
}

fn resin_printer_editor(ui: &mut egui::Ui, p: &mut ResinPrinter) {
    egui::Grid::new("resin_printer_grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
        line(ui, "Name", |ui| {
            ui.text_edit_singleline(&mut p.name);
        });
        line(ui, "Pixels across", |ui| {
            ui.add(egui::DragValue::new(&mut p.res_x).range(16..=32000).speed(10.0));
        });
        line(ui, "Pixels deep", |ui| {
            ui.add(egui::DragValue::new(&mut p.res_y).range(16..=32000).speed(10.0));
        });
        line(ui, "Screen width", |ui| {
            ui.add(num(&mut p.size_x, 10.0, 1000.0, "mm"));
        });
        line(ui, "Screen depth", |ui| {
            ui.add(num(&mut p.size_y, 10.0, 1000.0, "mm"));
        });
        line(ui, "Height", |ui| {
            ui.add(num(&mut p.height, 10.0, 1000.0, "mm"));
        });
        line(ui, "Mirror left/right", |ui| {
            ui.checkbox(&mut p.mirror_x, "");
        });
        line(ui, "Mirror front/back", |ui| {
            ui.checkbox(&mut p.mirror_y, "");
        });
        line(ui, "Grey levels", |ui| {
            ui.add(egui::DragValue::new(&mut p.grey_levels).range(2..=256));
        });
        line(ui, "CTB file", |ui| {
            egui::ComboBox::from_id_salt("ctb_kind").selected_text(crate::i18n::tr(p.ctb.label())).show_ui(ui, |ui| {
                for k in crate::profiles::CtbKind::ALL {
                    ui.selectable_value(&mut p.ctb, k, crate::i18n::tr(k.label()));
                }
            }).response.on_hover_text(crate::i18n::tr("Which kind of .ctb file the printer reads. Newer printers only read the encrypted kind."));
        });
        line(ui, "GOO file", |ui| {
            egui::ComboBox::from_id_salt("goo_kind").selected_text(crate::i18n::tr(p.goo.label())).show_ui(ui, |ui| {
                for k in crate::profiles::GooKind::ALL {
                    ui.selectable_value(&mut p.goo, k, crate::i18n::tr(k.label()));
                }
            }).response.on_hover_text(crate::i18n::tr("Which kind of .goo file the printer reads. The Jupiter 2 reads version 5."));
        });
        line(ui, "Tilting vat", |ui| {
            ui.checkbox(&mut p.tilting_vat, "").on_hover_text(crate::i18n::tr("The vat tilts to peel each layer, so the plate only rises one layer at a time. Printer files carry this movement."));
        });
    });
    let px = p.size_x / p.res_x.max(1) as f32 * 1000.0;
    ui.add_space(4.0);
    ui.label(RichText::new(format!("Each pixel is about {px:.0} microns wide.")).small().color(ui_dim()));
}

fn resin_material_editor(ui: &mut egui::Ui, m: &mut ResinMaterial) {
    egui::Grid::new("resin_grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
        line(ui, "Name", |ui| {
            ui.text_edit_singleline(&mut m.name);
        });
        line(ui, "Exposure", |ui| {
            ui.add(num(&mut m.exposure, 0.1, 120.0, "s"));
        });
        line(ui, "Bottom exposure", |ui| {
            ui.add(num(&mut m.bottom_exposure, 0.1, 300.0, "s"));
        });
        line(ui, "Density", |ui| {
            ui.add(num(&mut m.density, 0.5, 3.0, "g/ml"));
        });
        line(ui, "Cost per litre", |ui| {
            ui.add(num(&mut m.cost_per_litre, 0.0, 1000.0, ""));
        });
        line(ui, "Display colour", |ui| {
            ui.color_edit_button_srgb(&mut m.color);
        });
    });
    if !m.printers.is_empty() {
        let mut text = crate::i18n::tr("Tested on {printer}.").replace("{printer}", &m.printers.join(", "));
        if m.layer_height > 0.0 {
            text = format!("{text} {}", crate::i18n::tr("The times are for {mm} mm layers; thicker layers need longer.").replace("{mm}", &format!("{}", m.layer_height)));
        }
        ui.label(RichText::new(text).small().color(ui_dim()));
    }
    if !m.note.is_empty() {
        ui.label(RichText::new(&m.note).small().color(ui_dim()));
    }
}

fn filament_editor(ui: &mut egui::Ui, f: &mut Filament, slot: usize) {
    ui.spacing_mut().interact_size = Vec2::new(40.0, 20.0);
    egui::Grid::new(("filament_grid", slot)).num_columns(2).spacing([16.0, 5.0]).show(ui, |ui| {
        line(ui, "Name", |ui| {
            ui.text_edit_singleline(&mut f.name);
        });
        line(ui, "Material", |ui| {
            ui.text_edit_singleline(&mut f.kind);
        });
        line(ui, "Nozzle, first layer", |ui| {
            ui.add(num(&mut f.nozzle_first, 100.0, 450.0, "°C"));
        });
        line(ui, "Nozzle", |ui| {
            ui.add(num(&mut f.nozzle, 100.0, 450.0, "°C"));
        });
        line(ui, "Bed, first layer", |ui| {
            ui.add(num(&mut f.bed_first, 0.0, 150.0, "°C"));
        });
        line(ui, "Bed", |ui| {
            ui.add(num(&mut f.bed, 0.0, 150.0, "°C"));
        });
        line(ui, "Chamber", |ui| {
            ui.add(num(&mut f.chamber_temp, 0.0, 120.0, "°C")).on_hover_text(crate::i18n::tr("Chamber temperature, set at the start of the print. 0 leaves the chamber alone."));
        });
        line(ui, "Fan, slow layers", |ui| {
            ui.add(num(&mut f.fan_min, 0.0, 100.0, "%"));
        });
        line(ui, "Fan, fast layers", |ui| {
            ui.add(num(&mut f.fan_max, 0.0, 100.0, "%"));
        });
        line(ui, "Fan off for layers", |ui| {
            ui.add(egui::DragValue::new(&mut f.fan_off_layers).range(0..=20));
        });
        line(ui, "Fan, bridges and overhangs", |ui| {
            ui.add(num(&mut f.fan_bridge, 0.0, 100.0, "%"));
        });
        line(ui, "Fan, support interface", |ui| {
            ui.add(num(&mut f.fan_interface, -1.0, 100.0, "%")).on_hover_text(crate::i18n::tr("Below zero keeps the layer's fan speed."));
        });
        line(ui, "Fan, ironing", |ui| {
            ui.add(num(&mut f.fan_ironing, -1.0, 100.0, "%")).on_hover_text(crate::i18n::tr("Below zero keeps the layer's fan speed."));
        });
        line(ui, "Shortest layer time", |ui| {
            ui.add(num(&mut f.min_layer_time, 0.0, 60.0, "s"));
        });
        line(ui, "Slowest speed", |ui| {
            ui.add(num(&mut f.min_speed, 1.0, 100.0, "mm/s"));
        });
        line(ui, "Flow", |ui| {
            ui.add(num(&mut f.flow, 0.5, 1.5, ""));
        });
        line(ui, "Pressure advance", |ui| {
            ui.add(num(&mut f.pressure_advance, 0.0, 2.0, ""));
        });
        line(ui, "Adaptive pressure advance", |ui| {
            ui.checkbox(&mut f.adaptive_pa, "").on_hover_text(crate::i18n::tr("Sets pressure advance for each kind of line from how much plastic flows and how hard the printer accelerates."));
        });
        if f.adaptive_pa {
            line(ui, "Measured points", |ui| {
                ui.add(egui::TextEdit::multiline(&mut f.pa_points).hint_text("5, 1000, 0.04\n20, 5000, 0.03").desired_rows(3).desired_width(220.0))
                    .on_hover_text(crate::i18n::tr("One measurement per line: flow in mm³/s, acceleration in mm/s² and the pressure advance that printed best there."));
            });
        }
        line(ui, "Melt limit", |ui| {
            ui.add(num(&mut f.max_volumetric, 0.5, 100.0, "mm³/s"));
        });
        line(ui, "Diameter", |ui| {
            ui.add(num(&mut f.diameter, 1.0, 3.5, "mm"));
        });
        line(ui, "Density", |ui| {
            ui.add(num(&mut f.density, 0.5, 3.0, "g/cm³"));
        });
        line(ui, "Cost per kg", |ui| {
            ui.add(num(&mut f.cost_per_kg, 0.0, 1000.0, ""));
        });
        line(ui, "Display colour", |ui| {
            ui.color_edit_button_srgb(&mut f.color);
        });
    });
}
