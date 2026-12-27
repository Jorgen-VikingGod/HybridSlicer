//! The top bar with menus, the status bar, pop-up windows and notifications.

use super::theme::*;
use super::*;
use egui::{Align, Color32, Layout, RichText, Sense, Stroke, StrokeKind, Vec2};

/// The height of the top row, which is the title bar when the app draws it.
const HEIGHT: f32 = 46.0;

/// A pair of joined buttons where exactly one is on.
fn segmented<T: Copy + PartialEq>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)], accent: Color32) -> bool {
    let mut changed = false;
    let spacing = ui.spacing().item_spacing.x;
    ui.spacing_mut().item_spacing.x = 0.0;
    let count = options.len();
    for (i, (opt, label)) in options.iter().enumerate() {
        let on = *value == *opt;
        let galley = ui.painter().layout_no_wrap(
            crate::i18n::tr(label).to_string(),
            egui::FontId::proportional(13.0),
            if on { Color32::WHITE } else { ui_dim() },
        );
        let size = Vec2::new(galley.size().x + 22.0, 28.0);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        let fill = if on {
            selected_fill(accent, 0.85)
        } else if resp.hovered() {
            ui_hover()
        } else {
            ui_panel_2()
        };
        let r = 6;
        let corner = egui::CornerRadius {
            nw: if i == 0 { r } else { 0 },
            sw: if i == 0 { r } else { 0 },
            ne: if i + 1 == count { r } else { 0 },
            se: if i + 1 == count { r } else { 0 },
        };
        ui.painter().rect_filled(rect, corner, fill);
        ui.painter().galley(rect.center() - galley.size() * 0.5, galley, Color32::WHITE);
        if resp.clicked() && !on {
            *value = *opt;
            changed = true;
        }
    }
    ui.spacing_mut().item_spacing.x = spacing;
    changed
}

/// A key of a shortcut, as a chip that is clicked to pick a new one; lit while it waits.
fn key_chip(ui: &mut egui::Ui, label: &str, waiting: bool, accent: egui::Color32) -> egui::Response {
    let font = egui::FontId::monospace(12.5);
    let width = ui.painter().layout_no_wrap(label.to_string(), font.clone(), ui_text()).size().x + 18.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click());
    let (fill, line) = if waiting {
        (selected_fill(accent, 0.25), accent)
    } else if response.hovered() {
        (ui_hover(), ui_line())
    } else {
        (ui_panel_2(), ui_line())
    };
    ui.painter().rect_filled(rect, 4.0, fill);
    ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, line), egui::StrokeKind::Inside);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, font, ui_text());
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small icon button with its tooltip, faint when it can't be used.
fn small_icon(ui: &mut egui::Ui, icon: Icon, enabled: bool, tip: &str) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), sense);
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 4.0, ui_hover());
    }
    let color = if enabled { ui_text() } else { ui_faint() };
    draw_icon(ui.painter(), rect.shrink(7.0), icon, color);
    if enabled { response.on_hover_text(tip) } else { response }
}

impl App {
    /// The list of commands with their keys, laid out as in GitCraft: a row for each command with
    /// its keys as chips (click one to change it), then add, back to the default and clear.
    fn shortcut_editor(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::keys::{Binding, Command};
        // Catch the next key while one is waiting.
        if let Some((command, slot)) = self.capturing {
            let pressed = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    // A modifier on its own keeps waiting for the key it is held with.
                    egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if Binding::usable(*key) => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            if let Some((key, m)) = pressed {
                if key == egui::Key::Escape {
                    self.key_notice.clear();
                } else {
                    let b = Binding::new(key, m.command, m.shift, m.alt);
                    self.key_notice = match self.keys.set_at(command, slot, b) {
                        Some(other) => crate::i18n::tr("{key} was on {command}. It has no key now.").replace("{key}", &b.text()).replace("{command}", crate::i18n::tr(other.label())),
                        None => String::new(),
                    };
                    self.keys.save();
                }
                self.capturing = None;
            }
        }
        let accent = self.accent();
        ui.horizontal(|ui| {
            ui.label(RichText::new(crate::i18n::tr("Click a key to change it, or + to add one; Escape stops waiting for a key.")).size(12.5).color(ui_dim()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let changed = Command::ALL.iter().any(|c| !self.keys.is_default(*c));
                if ui.add_enabled(changed, egui::Button::new(crate::i18n::tr("Reset all"))).clicked() {
                    self.keys.reset_all();
                    self.keys.save();
                    self.key_notice.clear();
                    self.capturing = None;
                }
            });
        });
        if !self.key_notice.is_empty() {
            ui.label(RichText::new(&self.key_notice).small().color(ui_yellow()));
        }
        ui.add_space(4.0);
        for c in Command::ALL {
            let keys: Vec<Binding> = self.keys.bindings(c).to_vec();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
            ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, ui_card_line()));
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(Layout::left_to_right(Align::Center)));
            row.label(RichText::new(crate::i18n::tr(c.label())).color(ui_text()));
            row.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if small_icon(ui, Icon::Close, !keys.is_empty(), crate::i18n::tr("Clear the keys")).clicked() {
                    self.keys.clear(c);
                    self.keys.save();
                    self.capturing = None;
                }
                if small_icon(ui, Icon::Undo, !self.keys.is_default(c), crate::i18n::tr("Back to the default keys")).clicked() {
                    self.keys.reset(c);
                    self.keys.save();
                    self.capturing = None;
                }
                let adding = self.capturing == Some((c, None));
                if adding {
                    key_chip(ui, crate::i18n::tr("Press a key…"), true, accent);
                } else if small_icon(ui, Icon::Plus, true, crate::i18n::tr("Add a key")).clicked() {
                    self.capturing = Some((c, None));
                    self.key_notice.clear();
                }
                // Right to left: the last key first, so they read left to right.
                for (slot, b) in keys.iter().enumerate().rev() {
                    let waiting = self.capturing == Some((c, Some(slot)));
                    let text = if waiting { crate::i18n::tr("Press a key…").to_string() } else { b.text() };
                    if key_chip(ui, &text, waiting, accent).on_hover_text(crate::i18n::tr("Click, then press the new key")).clicked() {
                        self.capturing = if waiting { None } else { Some((c, Some(slot))) };
                        self.key_notice.clear();
                    }
                }
                if keys.is_empty() && !adding {
                    ui.label(RichText::new(crate::i18n::tr("Not assigned")).size(12.5).color(ui_dim()));
                }
            });
        }
    }

    /// The app's top row: its name, the menus, the mode switches and Slice. When the app draws the
    /// window's title bar, this row is the title bar, between the window buttons (`frame.rs`).
    pub fn top_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let in_title_bar = super::frame::draws_title_bar(&ctx);
        egui::Panel::top("top_bar")
            .exact_size(HEIGHT)
            // The title bar paints itself, with the window's round corners.
            .frame(if in_title_bar { egui::Frame::new() } else { egui::Frame::new().fill(ui_bar()) })
            .show_separator_line(false)
            .show(ui, |ui| {
                let mut row = |ui: &mut egui::Ui| {
                    let rect = ui.max_rect().shrink2(Vec2::new(10.0, 0.0));
                    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(Layout::left_to_right(Align::Center)));
                    self.top_row(&mut row, &ctx);
                };
                if in_title_bar {
                    super::frame::title_bar(ui, HEIGHT, row);
                } else {
                    row(ui);
                }
            });
    }

    /// The open project's name, as the title bar shows it.
    fn project_name(&self) -> Option<String> {
        self.project_path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned())
    }

    /// Keeps the system's window title (the taskbar, and the system's title bar) on the open
    /// project's name.
    pub fn window_title(&self, ctx: &egui::Context) {
        let title = match self.project_name() {
            Some(name) => format!("{name} – HybridSlicer"),
            None => "HybridSlicer".to_string(),
        };
        let id = egui::Id::NULL.with("window_title");
        if ctx.data(|d| d.get_temp::<String>(id)).as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            ctx.data_mut(|d| d.insert_temp(id, title));
        }
    }

    /// The row's content. When the window is narrow, it gives way in this order: the open
    /// project's name and the note about changed settings take only the room that is left, then
    /// the app's name goes, leaving its icon, and then the menus fold into "…" or one "Menu". The
    /// switches, Slice and Save always stay.
    fn top_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let start = ui.cursor().min.x;
        let room = ui.available_width();
        // The width the row needed last frame without the app's name and the menus.
        let needed_id = egui::Id::NULL.with("top_row_needed");
        let needed = ctx.data(|d| d.get_temp::<f32>(needed_id)).unwrap_or(0.0);
        let spacing = ui.spacing().item_spacing.x;
        let brand = crate::i18n::tr("HybridSlicer");
        let brand_width = ui.painter().layout_no_wrap(brand.to_string(), egui::FontId::proportional(15.0), ui_text()).size().x + spacing;

        let (rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        draw_icon(ui.painter(), rect, Icon::Layers, self.accent());
        let menus = super::menu::menu_natural(ctx);
        let show_brand = needed + menus + brand_width <= room;
        if show_brand {
            ui.label(RichText::new(brand).size(15.0).strong());
        }
        ui.add_space(8.0);
        let menu_start = ui.cursor().min.x;
        self.menu_bar_ui(ui, room - needed - if show_brand { brand_width } else { 0.0 });
        let menu_used = ui.cursor().min.x - menu_start;
        ui.add_space(14.0);

        let accent = self.accent();
        let before = self.mode;
        let mut mode = self.mode;
        segmented(ui, &mut mode, &[(Mode::Filament, "Filament"), (Mode::Resin, "Resin")], accent);
        if mode != before {
            self.set_mode(mode);
        }
        ui.add_space(10.0);
        let mut stage = self.stage;
        let accent = self.accent();
        segmented(ui, &mut stage, &[(Stage::Prepare, "Prepare"), (Stage::Preview, "Preview")], accent);
        self.stage = stage;
        let left = ui.cursor().min.x - start - menu_used - if show_brand { brand_width } else { 0.0 };

        let right = ui
            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                let end = ui.cursor().max.x;
                let current = self.result_is_current();
                let has_result = if self.resin() { self.resin_result.is_some() } else { self.fdm_result.is_some() };
                let label = if self.resin() { "Save print" } else { "Save G-code" };
                let export = ui.add_enabled(
                    has_result && self.job.is_none(),
                    egui::Button::new(RichText::new(crate::i18n::tr(label)).strong()).min_size(Vec2::new(0.0, 28.0)),
                );
                if export.clicked() {
                    self.export_print(ctx);
                }
                let slice_text = if self.job.is_some() {
                    "Working…"
                } else if current {
                    "Slice again"
                } else {
                    "Slice plate"
                };
                let button = egui::Button::new(RichText::new(crate::i18n::tr(slice_text)).strong().color(if current { ui_text() } else { Color32::WHITE }))
                    .fill(if current { ui_panel_2() } else { accent })
                    .min_size(Vec2::new(104.0, 28.0));
                let slice = ui.add_enabled(self.job.is_none(), button).on_hover_text(self.keys.hint(Command::Slice));
                if slice.clicked() {
                    self.start_slice();
                }
                let used = end - ui.cursor().max.x;
                // What follows takes only the room that is left.
                if has_result && !current && self.job.is_none() {
                    let note = RichText::new(crate::i18n::tr("Settings changed since the last slice")).small().color(ui_yellow());
                    let width = ui.painter().layout_no_wrap(note.text().to_string(), egui::FontId::proportional(ui.style().text_styles[&egui::TextStyle::Small].size), ui_yellow()).size().x;
                    if width + 2.0 * spacing <= ui.available_width() {
                        ui.label(note);
                    }
                }
                if let Some(name) = self.project_name() {
                    let room = (ui.available_width() - 2.0 * spacing).min(240.0);
                    if room >= 60.0 {
                        ui.allocate_ui_with_layout(Vec2::new(room, ui.available_height()), Layout::right_to_left(Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(&name).size(13.0).color(ui_dim())).truncate()).on_hover_text(&name);
                        });
                    }
                }
                used
            })
            .inner;
        let now = left + right + 2.0 * spacing;
        if (now - needed).abs() > 0.5 {
            ctx.data_mut(|d| d.insert_temp(needed_id, now));
            ctx.request_repaint();
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.stage = Stage::Prepare;
        if matches!(self.tool, Tool::SupportPoint | Tool::DrainHole) && mode == Mode::Filament {
            self.tool = Tool::Move;
        }
        // Everything lands inside the new printer's plate.
        self.place_new_objects();
        self.frame_all();
    }

    pub fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar")
            .exact_size(26.0)
            .frame(egui::Frame::new().fill(ui_bar()).corner_radius(super::frame::bottom_corners(ui.ctx())).inner_margin(egui::Margin::symmetric(10, 0)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    // The facts on the right first; the hint or the progress takes the room left of
                    // them, and a hint too long for it is cut short.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ave = self.frame_times.iter().sum::<f32>() / 30.0;
                        let fps = if ave > 0.0 { 1.0 / ave } else { 0.0 };
                        ui.label(RichText::new(format!("{fps:.0} fps")).small().color(ui_faint()));
                        ui.label(RichText::new(&self.gpu_label).small().color(ui_faint()));
                        let tris: usize = self.plate().objects.iter().map(|o| o.mesh.t.len()).sum();
                        ui.label(RichText::new(format!("{} triangles", group_digits(tris))).small().color(ui_faint()));
                        ui.add_space(12.0);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let mut cancel = false;
                            if let Some(job) = &self.job {
                                let (rect, _) = ui.allocate_exact_size(Vec2::new(180.0, 8.0), Sense::hover());
                                ui.painter().rect_filled(rect, 4.0, ui_panel_2());
                                let f = job.progress.fraction();
                                let mut fill = rect;
                                fill.set_width(rect.width() * f);
                                ui.painter().rect_filled(fill, 4.0, self.accent());
                                ui.label(RichText::new(job.progress.text()).small());
                                if ui.small_button(crate::i18n::tr("Cancel")).clicked() {
                                    cancel = true;
                                }
                            } else if let Some(hint) = self.current_hint() {
                                ui.add(egui::Label::new(RichText::new(hint).small().color(ui_dim())).truncate()).on_hover_text(hint);
                            }
                            if cancel {
                                if let Some(job) = &mut self.job {
                                    job.cancelled = true;
                                    job.progress.cancel();
                                }
                            }
                        });
                    });
                });
            });
    }

    fn current_hint(&self) -> Option<&'static str> {
        if self.stage == Stage::Preview {
            return Some("Drag the slider on the right to move through layers. Drag to turn the view; scroll to zoom.");
        }
        Some(match self.tool {
            Tool::Move => "Click a model to select it, drag it to move. Shift-drag on empty space selects several. Right-drag to pan the view, scroll to zoom.",
            Tool::Rotate => "Drag a coloured ring to turn the selected model.",
            Tool::Scale => "Drag a handle to resize the selected model.",
            Tool::LayFlat => "Click a surface: the model turns so that surface sits flat on the plate.",
            Tool::Cut => "Choose the direction and position, then cut the selected models in two.",
            Tool::SupportPoint if self.support_kind != super::joins::SupportKind::Support || self.join_from.is_some() => self.join_hint(),
            Tool::SupportPoint => "Click the model to add a support. Shift-click a support to remove it.",
            Tool::DrainHole => "Click the model to add a drain hole. Shift-click a hole to remove it.",
            Tool::Measure => "Click two points to measure the distance between them.",
            Tool::Paint if self.resin() => "Drag over the model to paint where automatic supports may not touch it. Fill paints a whole face; Erase takes paint off.",
            Tool::Paint => "Drag over the model to paint it with the chosen filament. Fill paints a whole face; Erase takes paint off.",
            Tool::Plugin => "A plugin's tool: click the model to use it. Escape leaves it.",
        })
    }

    pub fn draw_toasts(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let screen = ctx.content_rect();
        let now = ctx.input(|i| i.time);
        let mut remove = None;
        let mut y = screen.top() + 54.0;
        for (i, t) in self.toasts.iter_mut().enumerate().rev() {
            // Toasts queued before the clock was known get a real end time here.
            if t.until == f64::MAX {
                t.until = now + 9.0;
            }
            let color = match t.kind {
                ToastKind::Info => ui_dim(),
                ToastKind::Good => ui_green(),
                ToastKind::Warn => ui_yellow(),
                ToastKind::Bad => ui_red(),
            };
            let area = egui::Area::new(egui::Id::unique(("toast", i)))
                .order(egui::Order::Foreground)
                .pivot(egui::Align2::CENTER_TOP)
                .fixed_pos(egui::pos2(screen.center().x, y))
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(ui_toast())
                        .stroke(Stroke::new(1.0, color))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(560.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&t.text).color(ui_text()));
                                if ui.small_button("×").clicked() {
                                    remove = Some(i);
                                }
                            });
                        });
                });
            y += area.response.rect.height() + 6.0;
        }
        if let Some(i) = remove {
            self.toasts.remove(i);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    pub fn windows(&mut self, ui: &mut egui::Ui) {
        use craft_ui::sections::DialogRole;
        let ctx = ui.ctx().clone();

        let mut open = self.show_shortcuts;
        // Escape while a key is awaited only stops waiting (`shortcut_editor`); the list stays.
        let waiting = self.capturing.is_some();
        let answer = dialog(ui, "Keyboard shortcuts", &mut open, 640.0, vec![], |ui| {
            self.shortcut_editor(ui, &ctx);
        });
        if answer == Answer::Escape && waiting {
            open = true;
        }
        if !open {
            self.capturing = None;
        }
        self.show_shortcuts = open;

        let mut open = self.show_note;
        let note = self.plate().note.clone();
        dialog(ui, "How to read this test", &mut open, 420.0, vec![], |ui| {
            ui.label(if note.is_empty() { "No calibration test is on this plate." } else { note.as_str() });
        });
        self.show_note = open;

        let mut open = self.show_send;
        let resin = self.resin();
        let sliced = if resin { self.resin_result.is_some() } else { self.fdm_result.is_some() };
        let ready = sliced && self.job.is_none();
        let searching = self.job.is_some();
        let mut find = false;
        let buttons = vec![button("Send the sliced print", DialogRole::Accept, ready)];
        let found = &self.found_printers;
        let (kinds, host_kind, host, host_key): (&[crate::profiles::HostKind], _, _, _) = if resin {
            let p = &mut self.resin_printer;
            (&crate::profiles::HostKind::RESIN, &mut p.host_kind, &mut p.host, &mut p.host_key)
        } else {
            let p = &mut self.fdm_printer;
            (&crate::profiles::HostKind::FDM, &mut p.host_kind, &mut p.host, &mut p.host_key)
        };
        if !kinds.contains(host_kind) {
            *host_kind = kinds[0];
        }
        let answer = dialog(ui, "Send to network printer", &mut open, 440.0, buttons, |ui| {
            let works = if resin { "Works with Elegoo's resin printers on Wi-Fi and with PrusaLink, over http or https." } else { "Works with OctoPrint, Klipper with Moonraker, Creality's Klipper printers, PrusaLink, Duet and Flashforge, over http or https." };
            ui.label(crate::i18n::tr(works));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!searching, egui::Button::new(crate::i18n::tr("Find printers"))).on_hover_text(crate::i18n::tr("Asks the local network which printers are there. Printers that don't announce themselves won't show up: type their address instead.")).clicked() {
                    find = true;
                }
                if let Some(list) = found {
                    let list: Vec<_> = list.iter().filter(|f| kinds.contains(&f.kind)).collect();
                    if list.is_empty() {
                        ui.label(RichText::new(crate::i18n::tr("None found.")).small().color(ui_dim()));
                    } else {
                        egui::ComboBox::from_id_salt("found_printers").selected_text(crate::i18n::tr("Pick one")).show_ui(ui, |ui| {
                            for f in list {
                                if ui.selectable_label(*host == f.address, format!("{}  {}", f.name, f.address)).clicked() {
                                    *host = f.address.clone();
                                    *host_kind = f.kind;
                                }
                            }
                        });
                    }
                }
            });
            ui.add_space(4.0);
            egui::Grid::new("send").num_columns(2).show(ui, |ui| {
                ui.label(crate::i18n::tr("Printer type"));
                egui::ComboBox::from_id_salt("host_kind").selected_text(host_kind.label()).show_ui(ui, |ui| {
                    for k in kinds {
                        ui.selectable_value(host_kind, *k, k.label());
                    }
                });
                ui.end_row();
                ui.label(crate::i18n::tr("Address"));
                ui.add(egui::TextEdit::singleline(host).hint_text("http://192.168.1.50").desired_width(240.0));
                ui.end_row();
                let flashforge = *host_kind == crate::profiles::HostKind::Flashforge;
                ui.label(crate::i18n::tr(if flashforge { "Serial and code" } else { "API key" }));
                let hint = if flashforge { "SERIAL:CHECKCODE from the printer's screen" } else { "if your printer needs one" };
                ui.add(egui::TextEdit::singleline(host_key).password(!flashforge).hint_text(hint).desired_width(240.0));
                ui.end_row();
            });
            if !sliced {
                ui.add_space(4.0);
                ui.label(RichText::new(crate::i18n::tr("Slice the plate first.")).small().color(ui_dim()));
            }
        });
        self.show_send = open;
        if find {
            self.find_printers();
        }
        if answer == Answer::Picked(0) {
            self.send_to_printer(&ctx);
            self.show_send = false;
        }
    }
}

pub fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A filled rectangle with an outline, handy for swatches.
pub fn swatch(ui: &mut egui::Ui, color: [u8; 3], size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    ui.painter().rect_filled(rect, 3.0, Color32::from_rgb(color[0], color[1], color[2]));
    ui.painter().rect_stroke(rect, 3.0, Stroke::new(1.0, ui_line()), StrokeKind::Inside);
    resp
}
