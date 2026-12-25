//! Plugins in the window: the Plugins menu, the Manage plugins window, installing a plugin (from
//! the menu or by dropping its `.wasm` file on the window) and asking the person first when the
//! plugin wants to do more than its own work, and what plugins add to the window: their cards,
//! menu items and toolbar buttons, the events these send to the plugin and the commands it
//! answers with. The plugins themselves are `crate::plugins`.

use super::theme::*;
use super::{App, ToastKind};
use crate::i18n;
use crate::plugins::commands::{self, Command, Tone};
use crate::plugins::items::{self, Item as CardItem};
use crate::plugins::manifest::{Card, Kind, Place, PlateTool, ToolbarButton};
use crate::plugins::overlay::{self, Overlay};
use crate::plugins::{Plugin, PluginSet};
use craft_dialogs::FileDialog;
use craft_menu::{CommandRef, Item, Node};
use egui::{Color32, Pos2, RichText, Vec2};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// What a plugin's card with its own items shows now, kept between frames.
#[derive(Default)]
pub struct CardState {
    items: Vec<CardItem>,
    /// The value of every field, as the person left it.
    values: Map<String, Value>,
    /// What the plugin asked to keep, given back with each event.
    state: Value,
    message: String,
    opened: bool,
    /// The selected models the card was last told about.
    seen: Option<Vec<u64>>,
    /// Why the last event failed; shown above the items.
    failed: Option<String>,
}

/// The cards' states, by plugin id and card id.
pub type CardStates = HashMap<(String, String), CardState>;

/// An SVG toolbar icon as outlines in a -1..1 square, or none when it can't be read.
pub type IconCache = HashMap<String, Option<Vec<Vec<Vec2>>>>;

/// A model plugin waiting for the person to set its values before it runs.
pub struct ModelRun {
    pub plugin: Arc<Plugin>,
    pub target: String,
    pub values: Map<String, Value>,
}

/// What the person did in a card this frame, sent to the plugin after drawing.
struct CardEvent {
    kind: &'static str,
    target: String,
    value: Value,
}

/// A plugin that asked for permissions, waiting for the person to agree before it is installed.
pub struct PendingInstall {
    pub file: PathBuf,
    pub plugin: Arc<Plugin>,
}

fn item(id: &str, label: &str) -> Item {
    Item::new(CommandRef::new(id), i18n::tr(label)).english(label)
}

/// What a permission lets a plugin do, in plain words.
fn permission_words(p: &str) -> &'static str {
    match p {
        "progress" => "Show how far it is and write notes to the log",
        "settings" => "Keep values of its own between sessions",
        "commands" => "Run these commands in HybridSlicer:",
        "ui.card" => "Add a card that it fills in itself",
        "ui.menu" => "Add menu items",
        "ui.toolbar" => "Add toolbar buttons",
        _ => "Something unknown",
    }
}

/// A file size in plain words.
fn size_words(bytes: usize) -> String {
    if bytes < 1024 * 1024 { format!("{} KB", bytes.div_ceil(1024)) } else { format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)) }
}

impl App {
    /// The Plugins menu, then each plugin's own items under its name.
    pub(super) fn plugins_menu(&self) -> Vec<Node> {
        let mut out: Vec<Node> = vec![item("plugins.manage", "Manage plugins…").into(), item("plugins.install", "Install plugin…").into(), item("plugins.reload", "Reload plugins").into()];
        let mut first = true;
        for p in &self.plugins.plugins {
            let items = plugin_items(p, "Plugins");
            if items.is_empty() {
                continue;
            }
            if first {
                out.push(Node::Separator);
                first = false;
            }
            out.push(Node::submenu(p.manifest.name.clone(), items).english(&p.manifest.name));
        }
        out
    }

    /// The items plugins add to the Add or the Calibrate menu, after a line.
    pub(super) fn plugin_menu_items(&self, menu: &str) -> Vec<Node> {
        let mut out: Vec<Node> = self.plugins.plugins.iter().flat_map(|p| plugin_items(p, menu)).collect();
        if !out.is_empty() {
            out.insert(0, Node::Separator);
        }
        out
    }

    /// Runs a plugin's menu item, `<plugin id>/<item id>` (the part of the command after
    /// `plugin/`; ids may hold dots, so a slash separates them).
    pub(super) fn run_plugin_item(&mut self, ctx: &egui::Context, what: &str) {
        let Some((id, target)) = what.split_once('/') else { return };
        let Some(p) = self.plugins.get(id).cloned() else { return };
        self.plugin_click(ctx, &p, target);
    }

    /// A menu item or toolbar button of a plugin was clicked. A model plugin makes or changes a
    /// model, after asking for its values when it has any; other plugins are sent the click.
    fn plugin_click(&mut self, ctx: &egui::Context, p: &Arc<Plugin>, target: &str) {
        if !matches!(p.manifest.kind, Kind::Generator | Kind::MeshTool) {
            self.plugin_event(ctx, p, None, "click", target, Value::Null);
            return;
        }
        if p.manifest.kind == Kind::MeshTool && self.selected().is_none() {
            self.toast(ctx, ToastKind::Info, i18n::tr("Select a model first."));
            return;
        }
        let values = self.plugin_values.get(p.id()).cloned().unwrap_or_default();
        if p.manifest.params.0.is_empty() {
            self.run_model_plugin(ctx, Arc::clone(p), target.to_owned(), values);
        } else {
            let values = p.manifest.resolve(&values).unwrap_or_else(|_| p.manifest.resolve(&Map::new()).unwrap_or_default());
            self.model_run = Some(ModelRun { plugin: Arc::clone(p), target: target.to_owned(), values });
        }
    }

    /// Runs a generator or a mesh tool in the background; the new or changed model is one step
    /// of Undo.
    fn run_model_plugin(&mut self, ctx: &egui::Context, p: Arc<Plugin>, target: String, values: Map<String, Value>) {
        use crate::plugins::hooks::mesh;
        let params = match p.manifest.resolve(&values) {
            Ok(v) => v,
            Err(e) => {
                self.toast(ctx, ToastKind::Bad, e);
                return;
            }
        };
        self.plugin_values.insert(p.id().to_owned(), values);
        let (bx, by) = self.bed();
        let context = mesh::context(p.manifest.kind, &target, if self.resin() { "resin" } else { "fdm" }, [bx, by, self.build_height()]);
        let name = p.manifest.name.clone();
        let label = i18n::tr("Running {name}").replace("{name}", &name);
        if p.manifest.kind == Kind::Generator {
            self.spawn_job(&label, move |progress| {
                let m = mesh::generate(&p, &params, context, &progress.plugin_hooks())?;
                Ok(super::JobOutcome::Imported(vec![(name, m, Vec::new())], Vec::new()))
            });
        } else {
            let Some(o) = self.selected() else { return };
            let (object, model) = (o.id, Arc::clone(&o.mesh));
            self.spawn_job(&label, move |progress| {
                let m = mesh::transform(&p, &model, &params, context, &progress.plugin_hooks())?;
                let note = format!("{name}: {} → {} triangles.", model.t.len(), m.t.len());
                Ok(super::JobOutcome::Remeshed { object, mesh: m, note })
            });
        }
    }

    /// Runs a Plugins menu command; false when `id` isn't one.
    pub(super) fn run_plugin_menu(&mut self, ctx: &egui::Context, id: &str) -> bool {
        match id {
            "plugins.manage" => self.show_plugins = true,
            "plugins.install" => self.install_plugin_dialog(),
            "plugins.reload" => self.reload_plugins(ctx),
            _ => return false,
        }
        true
    }

    pub fn install_plugin_dialog(&mut self) {
        let dialog = FileDialog::open_many().filter("HybridSlicer plugins", &["wasm", crate::plugins::package::EXTENSION]).title("Install plugin");
        self.dialogs.ask(dialog, super::dialogs::Pick::InstallPlugin);
    }

    pub fn reload_plugins(&mut self, ctx: &egui::Context) {
        self.plugins = PluginSet::installed();
        self.plugin_cards.clear();
        let text = i18n::tr("{count} plugins loaded.").replace("{count}", &self.plugins.plugins.len().to_string());
        let kind = if self.plugins.failed.is_empty() { ToastKind::Info } else { ToastKind::Bad };
        self.toast(ctx, kind, text);
    }

    /// Checks plugin files and installs them. One that asks for permissions waits for the person
    /// to agree in the install dialog.
    pub fn install_plugins_from(&mut self, ctx: &egui::Context, files: &[PathBuf]) {
        if crate::plugins::turned_off() {
            self.toast(ctx, ToastKind::Bad, i18n::tr("Plugins are turned off for this run."));
            return;
        }
        for f in files {
            match Plugin::from_file(f) {
                Err(e) => {
                    let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.toast(ctx, ToastKind::Bad, format!("{name}: {e}"));
                }
                Ok(p) if p.runtime_kind() == crate::plugins::manifest::RuntimeKind::Python && crate::plugins::process::check_python(&p.manifest.runtime.python).is_err() => {
                    let why = crate::plugins::process::check_python(&p.manifest.runtime.python).err().unwrap_or_default();
                    self.toast(ctx, ToastKind::Bad, format!("{}: {why}", p.manifest.name));
                }
                // A plugin that runs as a program of its own always asks first.
                Ok(p) if p.manifest.permissions.is_empty() && !p.trusted() => self.install_plugin_now(ctx, f),
                Ok(p) => self.pending_installs.push(PendingInstall { file: f.clone(), plugin: Arc::new(p) }),
            }
        }
    }

    fn install_plugin_now(&mut self, ctx: &egui::Context, file: &std::path::Path) {
        match self.plugins.install(file) {
            Ok(p) => {
                let id = p.id().to_owned();
                self.plugin_cards.retain(|k, _| k.0 != id);
                let text = i18n::tr("Installed the plugin {name}.").replace("{name}", &p.manifest.name);
                self.toast(ctx, ToastKind::Info, text);
            }
            Err(e) => self.toast(ctx, ToastKind::Bad, e),
        }
    }

    /// The Manage plugins window and the install question.
    pub fn plugin_windows(&mut self, ui: &mut egui::Ui) {
        use craft_ui::sections::DialogRole;
        let ctx = ui.ctx().clone();

        let mut open = self.show_plugins;
        let mut remove = None;
        let plugins = self.plugins.plugins.clone();
        let failed = self.plugins.failed.clone();
        let answer = dialog(ui, "Plugins", &mut open, 520.0, vec![button("Install plugin…", DialogRole::Accept, true).stays_open(true)], |ui| {
            if crate::plugins::turned_off() {
                ui.label(RichText::new(i18n::tr("Plugins are turned off for this run.")).color(ui_dim()));
            } else if plugins.is_empty() {
                ui.label(i18n::tr("No plugins are installed. A plugin is a .wasm or .hsplugin file: install it here, or drop it on the window."));
            }
            for p in &plugins {
                let m = &p.manifest;
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&m.name).strong().color(ui_strong()));
                    ui.label(RichText::new(&m.version).color(ui_dim()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(i18n::tr("Remove")).clicked() {
                            remove = Some(m.id.clone());
                        }
                    });
                });
                let by = if m.author.is_empty() { String::new() } else { format!(" · {}", m.author) };
                let runs = if p.trusted() { format!(" · {}", i18n::tr(p.runtime_kind().label())) } else { String::new() };
                ui.label(RichText::new(format!("{}{by} · {}{runs}", i18n::tr(m.kind.label()), size_words(p.size))).small().color(ui_dim()));
                if !m.description.is_empty() {
                    ui.label(m.tr(&m.description));
                }
            }
            if !failed.is_empty() {
                section(ui, i18n::tr("DIDN'T LOAD"));
                for (file, why) in &failed {
                    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    ui.label(RichText::new(name).strong());
                    ui.label(RichText::new(why).small().color(ui_dim()));
                }
            }
            ui.add_space(8.0);
            ui.label(RichText::new(format!("{} {}", i18n::tr("Plugins folder:"), crate::plugins::folder().display())).small().color(ui_faint()));
        });
        self.show_plugins = open;
        if answer == Answer::Picked(0) {
            self.install_plugin_dialog();
        }
        if let Some(id) = remove {
            self.plugin_cards.retain(|k, _| k.0 != id);
            match self.plugins.remove(&id) {
                Ok(()) => self.toast(&ctx, ToastKind::Info, i18n::tr("Removed the plugin.")),
                Err(e) => self.toast(&ctx, ToastKind::Bad, e),
            }
        }

        if let Some(mut run) = self.model_run.take() {
            let mut open = true;
            let what = if run.plugin.manifest.kind == Kind::Generator { "Add" } else { "Apply" };
            let m = Arc::clone(&run.plugin);
            let answer = dialog(ui, &m.manifest.name, &mut open, 420.0, vec![button(what, DialogRole::Accept, true)], |ui| {
                if !m.manifest.description.is_empty() {
                    ui.label(RichText::new(m.manifest.tr(&m.manifest.description)).color(ui_dim()));
                    ui.add_space(4.0);
                }
                param_rows(ui, &m.manifest, &mut run.values);
            });
            if answer == Answer::Picked(0) {
                self.run_model_plugin(&ctx, run.plugin, run.target, run.values);
            } else if answer == Answer::Open && open {
                self.model_run = Some(run);
            }
        }

        let Some(pending) = self.pending_installs.first() else { return };
        let plugin = Arc::clone(&pending.plugin);
        let file = pending.file.clone();
        let mut open = true;
        let replaces = self.plugins.get(plugin.id()).map(|old| old.manifest.version.clone());
        let answer = dialog(ui, "Install plugin?", &mut open, 460.0, vec![button("Install", DialogRole::Accept, true)], |ui| {
            let m = &plugin.manifest;
            ui.horizontal(|ui| {
                ui.label(RichText::new(&m.name).strong().color(ui_strong()));
                ui.label(RichText::new(&m.version).color(ui_dim()));
            });
            if !m.author.is_empty() {
                ui.label(RichText::new(format!("{} {}", i18n::tr("By"), m.author)).color(ui_dim()));
            }
            if !m.description.is_empty() {
                ui.label(m.tr(&m.description));
            }
            if let Some(v) = &replaces {
                ui.label(i18n::tr("It replaces the installed version {version}.").replace("{version}", v));
            }
            if plugin.trusted() {
                ui.add_space(6.0);
                ui.label(RichText::new(i18n::tr("This plugin runs as a program on your computer ({runtime}). Like any program you start, it can read and change your files and use the network. Install it only if you trust where it comes from.").replace("{runtime}", i18n::tr(plugin.runtime_kind().label()))).color(ui_yellow()));
                if let Some(c) = plugin.command_line() {
                    // Where the package lies now is a temporary copy: show the file inside it.
                    let shown = c.replace(&format!("{}{}", plugin.file.display(), std::path::MAIN_SEPARATOR), "");
                    ui.label(RichText::new(shown).monospace().small().color(ui_dim()));
                }
                if let Some(t) = m.time {
                    ui.label(i18n::tr("It may work up to {seconds} seconds on one job.").replace("{seconds}", &t.to_string()));
                }
            }
            ui.add_space(6.0);
            if !m.permissions.is_empty() {
                ui.label(RichText::new(i18n::tr("This plugin may:")).strong());
            }
            for p in &m.permissions {
                ui.label(format!("• {}", i18n::tr(permission_words(p))));
                if p == "commands" {
                    for c in &m.command_allowlist {
                        ui.label(RichText::new(format!("    {c}")).monospace().small());
                    }
                }
            }
            if !plugin.trusted() {
                ui.add_space(6.0);
                ui.label(RichText::new(i18n::tr("Plugins can't read or change your files or use the network.")).small().color(ui_dim()));
            }
        });
        if answer != Answer::Open || !open {
            self.pending_installs.remove(0);
        }
        if answer == Answer::Picked(0) {
            self.install_plugin_now(&ctx, &file);
        }
    }

    /// What a plugin is told about the window with each event; each selected model comes with
    /// the data `plugin` keeps on it.
    fn plugin_context(&self, plugin: Option<&str>) -> Value {
        let objects = &self.plate().objects;
        let round = |x: f32| (x as f64 * 1000.0).round() / 1000.0;
        let selection: Vec<Value> = objects
            .iter()
            .filter(|o| self.selection.contains(&o.id))
            .map(|o| {
                let (a, b) = o.world_bounds();
                json!({"id": o.id, "name": o.name, "size": [round(b.x - a.x), round(b.y - a.y), round(b.z - a.z)], "pose": pose_of(o), "data": plugin.and_then(|id| o.plugin_data.get(id)).cloned().unwrap_or(Value::Null)})
            })
            .collect();
        let sliced = if self.resin() { self.resin_result.is_some() } else { self.fdm_result.is_some() };
        let stage = if self.stage == super::Stage::Preview { "preview" } else { "prepare" };
        json!({"printer": if self.resin() { "resin" } else { "fdm" }, "stage": stage, "selection": selection, "objects": objects.len(), "sliced": sliced})
    }

    fn plugin_uses(&self) -> &std::collections::BTreeMap<String, crate::profiles::PluginUse> {
        if self.resin() { &self.resin_process.plugins } else { &self.fdm_process.plugins }
    }

    /// Sends an event to a plugin's `hs_event` and does what it answers.
    fn plugin_event(&mut self, ctx: &egui::Context, p: &Arc<Plugin>, card: Option<&str>, kind: &str, target: &str, value: Value) {
        let key = card.map(|c| (p.id().to_owned(), c.to_owned()));
        // A plate tool's events keep a state of their own while the tool is on.
        let tool = card.is_none() && matches!(kind, "tool" | "pick" | "drag");
        let (values, state) = if tool { (Map::new(), self.plugin_tool_state.clone()) } else { key.as_ref().and_then(|k| self.plugin_cards.get(k)).map(|s| (s.values.clone(), s.state.clone())).unwrap_or_default() };
        let given = self.plugin_uses().get(p.id()).map(|u| u.params.clone()).unwrap_or_default();
        let params = p.manifest.resolve(&given).unwrap_or_else(|_| p.manifest.resolve(&Map::new()).unwrap_or_default());
        let event = json!({"type": kind, "card": card, "target": target, "value": value, "values": values, "state": state, "params": params, "context": self.plugin_context(Some(p.id()))});
        match p.event(&event, &Default::default()) {
            Ok(answer) => {
                if let Some(st) = answer.get("state").filter(|_| tool) {
                    if serde_json::to_vec(st).map_or(usize::MAX, |b| b.len()) <= items::MAX_STATE {
                        self.plugin_tool_state = st.clone();
                    }
                }
                self.plugin_answer(ctx, p, key, &answer, kind != "selection")
            }
            Err(e) => match key {
                Some(k) => self.plugin_cards.entry(k).or_default().failed = Some(e),
                None => self.toast(ctx, ToastKind::Bad, e),
            },
        }
    }

    /// Takes in a plugin's answer: new items, kept state, a message and commands to run.
    fn plugin_answer(&mut self, ctx: &egui::Context, p: &Arc<Plugin>, key: Option<(String, String)>, answer: &Value, may_run: bool) {
        let name = p.manifest.name.clone();
        let message = answer.get("message").and_then(Value::as_str).map(|m| m.chars().take(2000).collect::<String>());
        match key {
            Some(k) => {
                let s = self.plugin_cards.entry(k).or_default();
                s.failed = None;
                if let Some(list) = answer.get("items") {
                    s.items = items::parse(list);
                    s.values = items::values(&s.items, &s.values);
                }
                if let Some(st) = answer.get("state") {
                    if serde_json::to_vec(st).map_or(usize::MAX, |b| b.len()) <= items::MAX_STATE {
                        s.state = st.clone();
                    } else {
                        s.failed = Some(format!("The plugin {name} wanted to keep more than {} MiB.", items::MAX_STATE >> 20));
                    }
                }
                if let Some(m) = message {
                    s.message = m;
                }
            }
            None => {
                if let Some(m) = message.filter(|m| !m.is_empty()) {
                    self.toast(ctx, ToastKind::Info, m);
                }
            }
        }
        if let Some(v) = answer.get("overlay") {
            match v {
                Value::Null => {
                    self.plugin_shapes.entry(p.id().to_owned()).or_default().set_overlay(Overlay::default());
                }
                v => match overlay::parse(v) {
                    Ok(o) => self.plugin_shapes.entry(p.id().to_owned()).or_default().set_overlay(o),
                    Err(e) => self.toast(ctx, ToastKind::Bad, format!("{name}: {e}")),
                },
            }
        }
        if let Some(v) = answer.get("highlight") {
            let list = if v.is_null() { Ok(Vec::new()) } else { overlay::parse_highlight(v) };
            match list {
                Ok(list) => {
                    let meshes = self.highlight_meshes(&list);
                    self.plugin_shapes.entry(p.id().to_owned()).or_default().highlights = meshes;
                }
                Err(e) => self.toast(ctx, ToastKind::Bad, format!("{name}: {e}")),
            }
        }
        let Some(list) = answer.get("commands") else { return };
        if list.as_array().is_some_and(|l| l.is_empty()) {
            return;
        }
        let refused = if !may_run {
            Some("it can't run commands when the selection changes".to_string())
        } else if !p.manifest.has("commands") {
            Some("it didn't ask for the permission to run commands".to_string())
        } else {
            None
        };
        let run = match refused {
            Some(why) => Err(why),
            None => commands::parse(list, &p.manifest.command_allowlist),
        };
        match run.and_then(|cmds| self.run_plugin_commands(ctx, p, cmds)) {
            Ok(()) => {}
            Err(e) => self.toast(ctx, ToastKind::Bad, format!("{name}: {e}")),
        }
    }

    /// Runs the commands of one answer. Settings are checked first, so a wrong one stops them
    /// all; changes to the plate are one undo step.
    fn run_plugin_commands(&mut self, ctx: &egui::Context, p: &Arc<Plugin>, cmds: Vec<Command>) -> Result<(), String> {
        let (mut fdm, mut resin) = (self.fdm_process.clone(), self.resin_process.clone());
        for c in &cmds {
            if let Command::SettingSet { key, value } = c {
                if self.resin() {
                    resin = commands::set_field(&resin, key, value)?;
                } else {
                    fdm = commands::set_field(&fdm, key, value)?;
                }
            }
        }
        let undo = std::mem::take(&mut self.undo);
        let before = (self.plates.clone(), self.active);
        let mut plate_changed = false;
        let mut slice = false;
        for c in cmds {
            plate_changed |= c.changes_plate();
            match c {
                Command::SettingSet { .. } => {}
                Command::ParamsSet(values) => {
                    let uses = if self.resin() { &mut self.resin_process.plugins } else { &mut self.fdm_process.plugins };
                    let u = uses.entry(p.id().to_owned()).or_default();
                    for (k, v) in values {
                        if let Some(v) = p.manifest.params.get(&k).and_then(|param| param.check(&v)) {
                            u.params.insert(k, v);
                        }
                    }
                }
                Command::ObjectAdd { name, mesh } => self.add_shape(&name, mesh),
                Command::ObjectSelect(ids) => {
                    let ids: Vec<u64> = ids.into_iter().filter(|id| self.plate().objects.iter().any(|o| o.id == *id)).collect();
                    self.selection = ids;
                }
                Command::ObjectData { id, data } => {
                    if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
                        match data {
                            Some(d) => o.plugin_data.insert(p.id().to_owned(), d),
                            None => o.plugin_data.remove(p.id()),
                        };
                    }
                }
                Command::ObjectRotate { id, quat } => {
                    let floor = self.plate().objects.iter().find(|o| o.id == id).map(|o| self.floor_for(o));
                    if let (Some(floor), Some(o)) = (floor, self.plate_mut().objects.iter_mut().find(|o| o.id == id)) {
                        o.rot = (quat * o.rot).normalize();
                        o.drop_to_plate(floor);
                    }
                }
                Command::PlateArrange => self.arrange_now(ctx),
                Command::SliceStart => slice = true,
                Command::Toast { text, tone } => {
                    let kind = match tone {
                        Tone::Info => ToastKind::Info,
                        Tone::Warn => ToastKind::Warn,
                        Tone::Bad => ToastKind::Bad,
                    };
                    self.toast(ctx, kind, text);
                }
                Command::UiOpen(what) => {
                    self.open_window(&what);
                }
            }
        }
        // The settings go in after the rest, so a plugin's own params set above stay.
        let plugins = (std::mem::take(&mut self.fdm_process.plugins), std::mem::take(&mut self.resin_process.plugins));
        self.fdm_process = fdm;
        self.resin_process = resin;
        self.fdm_process.plugins = plugins.0;
        self.resin_process.plugins = plugins.1;
        self.undo = undo;
        if plate_changed {
            self.undo.push(before);
            if self.undo.len() > 60 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        if slice && self.job.is_none() {
            self.start_slice();
        }
        Ok(())
    }

    /// Puts every card a plugin adds next to the model tools into the side panels, at the end
    /// of the right one, so it can be folded and moved like the app's own cards.
    pub(super) fn dock_plugin_cards(&mut self) {
        for p in &self.plugins.plugins {
            for c in p.manifest.contributes.cards.iter().filter(|c| c.place == Place::Object) {
                let sec = super::dock::Section::plugin(p.id(), &c.id);
                if !self.layout.left.contains(&sec) && !self.layout.right.contains(&sec) {
                    self.layout.right.push(sec);
                }
            }
        }
    }

    /// The plugin and its card behind a docked card, if that plugin is on and the card shows
    /// for this kind of printer.
    pub(super) fn docked_plugin_card(&self, sec: &super::dock::Section) -> Option<(Arc<Plugin>, Card)> {
        let resin = self.resin();
        self.plugins.plugins.iter().find_map(|p| {
            let c = p.manifest.contributes.cards.iter().find(|c| c.place == Place::Object && c.printer.shows(resin) && super::dock::Section::plugin(p.id(), &c.id) == *sec)?;
            Some((Arc::clone(p), c.clone()))
        })
    }

    /// What a docked plugin card holds; its title is on the card's own bar.
    pub(super) fn plugin_card_body(&mut self, ui: &mut egui::Ui, sec: &super::dock::Section) {
        let Some((p, c)) = self.docked_plugin_card(sec) else { return };
        if c.dynamic {
            self.dynamic_card(ui, &p, &c, false);
        } else {
            self.plugin_param_card(ui, &p, &c, false);
        }
    }

    /// The cards plugins add at `place` for this kind of printer, `width` wide in the right
    /// panel. Cards in the print settings that only show params are drawn by the Plugins tab.
    pub(super) fn plugin_cards_at(&mut self, ui: &mut egui::Ui, place: Place, width: f32) -> usize {
        let resin = self.resin();
        let cards: Vec<(Arc<Plugin>, Card)> = self
            .plugins
            .plugins
            .iter()
            .flat_map(|p| p.manifest.contributes.cards.iter().filter(|c| c.place == place && c.printer.shows(resin)).map(move |c| (Arc::clone(p), c.clone())))
            .filter(|(_, c)| c.dynamic || place != Place::Settings)
            .collect();
        for (p, c) in &cards {
            if place == Place::Settings {
                self.dynamic_card(ui, p, c, true);
                continue;
            }
            // In the right panel a card gets the same frame as the cards around it.
            ui.add_space(8.0);
            let frame = egui::Frame::new().fill(ui_card()).stroke(egui::Stroke::new(1.0, ui_card_line())).corner_radius(6.0).inner_margin(egui::Margin { left: 8, right: 8, top: 4, bottom: 8 });
            let inner = (width - 18.0).max(60.0);
            frame.show(ui, |ui| {
                ui.set_min_width(inner);
                ui.set_max_width(inner);
                if c.dynamic {
                    self.dynamic_card(ui, p, c, true);
                } else {
                    self.plugin_param_card(ui, p, c, true);
                }
            });
        }
        cards.len()
    }

    /// A card whose items come from the plugin, under its title when `heading` is set.
    fn dynamic_card(&mut self, ui: &mut egui::Ui, p: &Arc<Plugin>, c: &Card, heading: bool) {
        let key = (p.id().to_owned(), c.id.clone());
        let m = &p.manifest;
        if heading {
            section(ui, m.tr(&c.title));
        }
        let mut s = self.plugin_cards.remove(&key).unwrap_or_default();
        let mut events = Vec::new();
        if !s.opened {
            s.opened = true;
            events.push(CardEvent { kind: "open", target: String::new(), value: Value::Null });
        }
        // Only models still on the plate count: Undo can leave a removed one's id selected.
        let selected: Vec<u64> = self.selection.iter().copied().filter(|id| self.plate().objects.iter().any(|o| o.id == *id)).collect();
        if c.selection && s.seen.as_ref() != Some(&selected) {
            if s.seen.is_some() {
                events.push(CardEvent { kind: "selection", target: String::new(), value: Value::Null });
            }
            s.seen = Some(selected);
        }
        if let Some(e) = &s.failed {
            ui.label(RichText::new(e).small().color(Color32::from_rgb(230, 110, 100)));
        }
        let salt = egui::Id::NULL.with(("plugin_card", &key));
        draw_items(ui, &s.items, &mut s.values, &mut events, m, salt);
        if !s.message.is_empty() {
            ui.label(RichText::new(m.tr(&s.message)).small().color(ui_dim()));
        }
        self.plugin_cards.insert(key, s);
        let ctx = ui.ctx().clone();
        for e in events {
            self.plugin_event(&ctx, p, Some(&c.id), e.kind, &e.target, e.value);
        }
    }

    /// The toolbar buttons plugins add, below the built-in ones.
    pub(super) fn plugin_toolbar(&self) -> Vec<(Arc<Plugin>, ToolbarButton)> {
        self.plugins.plugins.iter().flat_map(|p| p.manifest.contributes.toolbar.iter().map(move |b| (Arc::clone(p), b.clone()))).collect()
    }

    /// Draws one plugin toolbar button and runs it when clicked.
    pub(super) fn plugin_tool_button(&mut self, ui: &mut egui::Ui, p: &Arc<Plugin>, b: &ToolbarButton) {
        if self.plugin_icon_button(ui, p, &b.icon, &b.tip, false) {
            let ctx = ui.ctx().clone();
            self.plugin_click(&ctx, p, &b.id);
        }
    }

    /// The plate tools plugins add, among the model tools.
    pub(super) fn plugin_plate_tools(&self) -> Vec<(Arc<Plugin>, PlateTool)> {
        let resin = self.resin();
        self.plugins.plugins.iter().filter(|p| p.manifest.printer.shows(resin) || p.manifest.kind != Kind::Support).flat_map(|p| p.manifest.contributes.tools.iter().map(move |t| (Arc::clone(p), t.clone()))).collect()
    }

    /// Draws a plugin's plate tool; a click turns it on, or off when it is on.
    pub(super) fn plugin_plate_tool_button(&mut self, ui: &mut egui::Ui, p: &Arc<Plugin>, t: &PlateTool) {
        let on = self.tool == super::Tool::Plugin && self.plugin_tool.as_ref().is_some_and(|(q, u)| q.id() == p.id() && u.id == t.id);
        if self.plugin_icon_button(ui, p, &t.icon, &t.tip, on) {
            if on {
                self.tool = super::Tool::Move;
            } else {
                let ctx = ui.ctx().clone();
                self.use_plugin_tool(&ctx, Arc::clone(p), t.clone());
            }
        }
    }

    /// Turns a plugin's plate tool on; the one before hears that it is off.
    pub fn use_plugin_tool(&mut self, ctx: &egui::Context, p: Arc<Plugin>, t: PlateTool) {
        // Tell the tool that was on, if any, that it is left, before this one takes over.
        if let Some((old, t)) = self.plugin_tool.take() {
            self.plugin_event(ctx, &old, None, "tool", &t.id, Value::Bool(false));
        }
        self.plugin_drag = None;
        self.plugin_tool_state = Value::Null;
        self.tool = super::Tool::Plugin;
        let id = t.id.clone();
        self.plugin_tool = Some((Arc::clone(&p), t));
        self.plugin_event(ctx, &p, None, "tool", &id, Value::Bool(true));
    }

    /// Notices that the plugin tool was left (another tool, Escape, a new mode) and tells it.
    pub(super) fn follow_plugin_tool(&mut self, ctx: &egui::Context) {
        if self.tool == super::Tool::Plugin && self.plugin_tool.is_some() {
            return;
        }
        if self.tool == super::Tool::Plugin {
            self.tool = super::Tool::Move;
        }
        self.plugin_drag = None;
        if let Some((p, t)) = self.plugin_tool.take() {
            self.plugin_event(ctx, &p, None, "tool", &t.id, Value::Bool(false));
        }
    }

    /// Sends what is under the pointer to the plugin tool that is on: a `pick` for a click, a
    /// `drag` with its `phase` (start, move, end) while the primary button is held.
    pub(super) fn plugin_tool_event(&mut self, ctx: &egui::Context, kind: &str, phase: Option<&str>, hit: Option<(u64, glam::Vec3, glam::Vec3, usize)>, ray: (glam::Vec3, glam::Vec3), modifiers: egui::Modifiers) {
        let Some((p, t)) = self.plugin_tool.clone() else { return };
        let r = |v: glam::Vec3| [(v.x as f64 * 1e4).round() / 1e4, (v.y as f64 * 1e4).round() / 1e4, (v.z as f64 * 1e4).round() / 1e4];
        // Off the models, where the ray meets the plate.
        let on_plate = (ray.1.z.abs() > 1e-6).then(|| ray.0 + ray.1 * (-ray.0.z / ray.1.z)).filter(|_| -ray.0.z / ray.1.z > 0.0);
        let mut value = match hit {
            Some((id, at, n, face)) => json!({"object": id, "point": r(at), "normal": r(n), "face": face, "pose": self.plate().objects.iter().find(|o| o.id == id).map(pose_of), "data": self.plate().objects.iter().find(|o| o.id == id).and_then(|o| o.plugin_data.get(p.id())).cloned()}),
            None => json!({"object": null, "point": on_plate.map(r), "normal": null, "face": null}),
        };
        value["ray"] = json!({"from": r(ray.0), "dir": r(ray.1)});
        value["button"] = json!("primary");
        value["modifiers"] = json!({"shift": modifiers.shift, "ctrl": modifiers.command, "alt": modifiers.alt});
        if let Some(ph) = phase {
            value["phase"] = json!(ph);
        }
        self.plugin_event(ctx, &p, None, kind, &t.id, value);
    }

    /// Draws a plugin's icon button, one of the app's icons or its own SVG drawing.
    fn plugin_icon_button(&mut self, ui: &mut egui::Ui, p: &Arc<Plugin>, icon: &str, tip: &str, active: bool) -> bool {
        let accent = self.accent();
        let tip = if tip.is_empty() { p.manifest.name.clone() } else { p.manifest.tr(tip).to_string() };
        match named_icon(icon) {
            Some(icon) => icon_button(ui, icon, active, accent, &tip).clicked(),
            None => {
                let outline = self.plugin_icons.entry(icon.to_owned()).or_insert_with(|| svg_outline(icon)).clone();
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::click());
                let resp = resp.on_hover_text(&tip);
                let painter = ui.painter();
                if active {
                    painter.rect_filled(rect, 5.0, accent.gamma_multiply(0.28));
                } else if resp.hovered() {
                    painter.rect_filled(rect, 5.0, Color32::from_rgb(52, 58, 70));
                }
                let color = if resp.hovered() || active { Color32::WHITE } else { CANVAS_DIM };
                let inner = rect.shrink(7.0);
                match outline {
                    Some(loops) => {
                        for l in loops {
                            let pts: Vec<Pos2> = l.iter().map(|v| inner.center() + *v * (inner.width() * 0.5)).collect();
                            painter.add(egui::Shape::closed_line(pts, egui::Stroke::new(1.3, color)));
                        }
                    }
                    None => draw_icon(painter, inner, Icon::Plus, color),
                }
                resp.clicked()
            }
        }
    }

    /// Meshes of the highlighted faces, each raised a little off its model so it shows on top.
    /// Faces a model doesn't have are left out.
    fn highlight_meshes(&self, list: &[overlay::Highlight]) -> Vec<HighlightMesh> {
        let mut out = Vec::new();
        for h in list {
            let Some(o) = self.plate().objects.iter().find(|o| o.id == h.object) else { continue };
            let mut m = crate::mesh::Mesh::default();
            for &f in h.faces.iter().filter(|&&f| (f as usize) < o.mesh.t.len()) {
                let t = o.mesh.t[f as usize];
                let (a, b, c) = (o.mesh.v[t[0] as usize], o.mesh.v[t[1] as usize], o.mesh.v[t[2] as usize]);
                let lift = (b - a).cross(c - a).normalize_or_zero() * 0.03;
                let k = m.v.len() as u32;
                m.v.extend([a + lift, b + lift, c + lift]);
                m.t.push([k, k + 1, k + 2]);
            }
            if !m.t.is_empty() {
                let c = h.tone.rgba();
                out.push(HighlightMesh { object: o.id, mesh_of: o.mesh_id, id: crate::scene::next_id(), mesh: Arc::new(m), color: [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0] });
            }
        }
        out
    }

    /// What plugins draw that has depth: their meshes and highlighted faces, and their lines and
    /// arrows, into the plate's draw list.
    pub(super) fn plugin_draw(&self, objects: &mut Vec<crate::render::DrawObject>, lines: &mut Vec<crate::render::LineVertex>) {
        use crate::render::{push_line, DrawObject};
        for s in self.plugin_shapes.values() {
            for (id, _, c) in &s.meshes {
                objects.push(DrawObject { mesh_id: *id, model: glam::Mat4::IDENTITY, color: *c, selected: false, overhang: false, ghost: c[3] < 1.0, mark: false, spots: false });
            }
            for h in &s.highlights {
                // Only while the model is the one it was made for.
                if let Some(o) = self.plate().objects.iter().find(|o| o.id == h.object && o.mesh_id == h.mesh_of && o.visible) {
                    objects.push(DrawObject { mesh_id: h.id, model: o.matrix(), color: h.color, selected: false, overhang: false, ghost: false, mark: false, spots: false });
                }
            }
            for (pts, c, closed) in &s.overlay.lines {
                for w in pts.windows(2) {
                    push_line(lines, w[0], w[1], *c);
                }
                if *closed && pts.len() > 2 {
                    push_line(lines, pts[pts.len() - 1], pts[0], *c);
                }
            }
            for (a, b, c) in &s.overlay.arrows {
                push_line(lines, *a, *b, *c);
                let d = *b - *a;
                let len = d.length();
                if len > 1e-4 {
                    let dir = d / len;
                    let side = dir.any_orthonormal_vector() * (len * 0.12).min(3.0);
                    let back = *b - dir * (len * 0.2).min(5.0);
                    push_line(lines, *b, back + side, *c);
                    push_line(lines, *b, back - side, *c);
                }
            }
        }
    }

    /// A plugin's mesh for the plate view, by its draw id.
    pub(super) fn plugin_mesh(&self, id: u64) -> Option<Arc<crate::mesh::Mesh>> {
        self.plugin_shapes.values().find_map(|s| s.meshes.iter().find(|m| m.0 == id).map(|m| Arc::clone(&m.1)).or_else(|| s.highlights.iter().find(|h| h.id == id).map(|h| Arc::clone(&h.mesh))))
    }

    /// What plugins draw flat on top: points and labels.
    pub(super) fn plugin_markers(&self, painter: &egui::Painter, to_screen: impl Fn(glam::Vec3) -> Option<Pos2>) {
        for s in self.plugin_shapes.values() {
            for (at, c, size) in &s.overlay.points {
                if let Some(p) = to_screen(*at) {
                    painter.circle(p, *size * 0.5, Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]), egui::Stroke::new(1.0, Color32::BLACK));
                }
            }
            for (at, text) in &s.overlay.labels {
                if let Some(p) = to_screen(*at) {
                    let galley = painter.layout_no_wrap(text.clone(), egui::FontId::proportional(12.0), Color32::WHITE);
                    let bg = egui::Rect::from_center_size(p + Vec2::new(0.0, -14.0), galley.size() + Vec2::new(10.0, 4.0));
                    painter.rect_filled(bg, 4.0, Color32::from_black_alpha(190));
                    painter.galley(bg.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
                }
            }
        }
    }
}

/// A model's placement for plugins: its own coordinates to the plate's, as 16 numbers
/// column by column (`[x axis, y axis, z axis, position]`, each with a 4th number).
fn pose_of(o: &crate::scene::PlateObject) -> Vec<f64> {
    o.matrix().to_cols_array().iter().map(|&x| (x as f64 * 1e6).round() / 1e6).collect()
}

/// The name the support preview's shapes go by in `App::plugin_shapes`; no plugin id starts
/// with `#`.
pub const SUPPORT_SHAPES: &str = "#supports";

/// A support plugin's supports shown on the plate before slicing: built in the background
/// whenever the models or the settings change, and drawn with the marks the plugin made.
#[derive(Default)]
pub struct SupportPreview {
    /// What the shown supports were built for; 0 when none are shown.
    pub key: u64,
    /// A build that is running, with what it is for.
    pub running: Option<(u64, crate::slicing::Progress, std::sync::mpsc::Receiver<Result<Vec<(u64, Arc<crate::plugins::hooks::support::Answer>)>, String>>)>,
    /// The plugin's report lines, each after the name of its model.
    pub report: Vec<String>,
    pub error: Option<String>,
}

impl App {
    /// What the support preview depends on: the models and where they are, the printer and
    /// print settings, and the support plugin with its values.
    fn support_preview_key(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325;
        for o in self.plate().objects.iter().filter(|o| o.visible) {
            let data = serde_json::to_string(&o.plugin_data).unwrap_or_default();
            h = super::actions::hash_text(&format!("{} {} {} {:?} {:?} {:?} {:?} {:?} {data}", o.id, o.mesh_id, o.name, o.rot, o.scale, o.pos, o.pivot, (o.extruder, o.support_extruder, o.support_interface_extruder)), h);
        }
        if let Ok(t) = serde_json::to_string(&(&self.fdm_printer, &self.fdm_process, self.filaments.len())) {
            h = super::actions::hash_text(&t, h);
        }
        let plugin = self.plugins.get(&self.fdm_process.support_plugin).map(|p| p.hash.as_str()).unwrap_or("missing");
        super::actions::hash_text(plugin, h).max(1)
    }

    /// Keeps the support preview in step with the plate: starts a build when something it
    /// depends on changed, and shows the supports, marks and report when the build is done.
    pub(super) fn follow_support_preview(&mut self, ctx: &egui::Context) {
        // Shapes of plugins that were taken away go with them.
        let plugins = &self.plugins;
        self.plugin_shapes.retain(|id, _| id == SUPPORT_SHAPES || plugins.get(id).is_some());
        let wanted = !self.resin() && self.fdm_process.support == crate::profiles::SupportKind::Plugin && self.plugins.get(&self.fdm_process.support_plugin).is_some();
        if !wanted {
            if self.support_preview.key != 0 || self.support_preview.running.is_some() || self.support_preview.error.is_some() {
                self.clear_support_preview();
            }
            return;
        }
        if let Some((key, _, rx)) = &self.support_preview.running {
            match rx.try_recv() {
                Ok(answer) => {
                    let key = *key;
                    self.support_preview.running = None;
                    self.show_support_preview(key, answer);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.support_preview.running = None,
            }
        }
        // Not while a model is being moved: once it is let go.
        if self.drag.is_some() {
            return;
        }
        let key = self.support_preview_key();
        if key == self.support_preview.key || self.support_preview.running.as_ref().is_some_and(|r| r.0 == key) {
            return;
        }
        if let Some((_, progress, _)) = self.support_preview.running.take() {
            progress.cancel();
        }
        // The shown supports no longer fit; they come back when the new ones are built.
        if self.support_preview.key != 0 {
            self.plugin_shapes.remove(SUPPORT_SHAPES);
            self.support_preview.key = 0;
        }
        self.start_support_preview(ctx, key);
    }

    fn clear_support_preview(&mut self) {
        if let Some((_, progress, _)) = self.support_preview.running.take() {
            progress.cancel();
        }
        self.plugin_shapes.remove(SUPPORT_SHAPES);
        self.support_preview = SupportPreview::default();
    }

    /// Starts building the preview in the background, for the visible models.
    fn start_support_preview(&mut self, ctx: &egui::Context, key: u64) {
        let objects: Vec<crate::scene::PlateObject> = self.plate().objects.iter().filter(|o| o.visible).cloned().collect();
        let step = match crate::plugins::hooks::support::step(&self.plugins, &self.fdm_process.support_plugin, &self.fdm_process.plugins, false) {
            Ok((Some(step), _)) => step,
            Ok((None, _)) => return,
            Err(e) => {
                self.support_preview.key = key;
                self.support_preview.error = Some(e);
                return;
            }
        };
        let job = crate::fdm::FdmJob {
            objects: Vec::new(),
            printer: self.fdm_printer.clone(),
            filaments: self.filaments.clone(),
            mixes: self.mixes.clone(),
            process: self.fdm_process.clone(),
            z_changes: self.plate().z_changes.clone(),
            layer_actions: self.plate().layer_actions.clone(),
            thumbnails: Vec::new(),
        };
        let progress = crate::slicing::Progress::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let (p, ctx2) = (progress.clone(), ctx.clone());
        let spawned = std::thread::Builder::new().name("support-preview".into()).spawn(move || {
            let mut job = job;
            job.objects = objects.iter().map(super::actions::job_object).collect();
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::fdm::plugin_support_answers(&job, &step, &p)));
            let answer = match run {
                Ok(r) => r.map(|list| objects.iter().zip(list).filter_map(|(o, a)| Some((o.id, a?))).collect()),
                Err(_) => Err(format!("The plugin {} stopped with a problem.", step.plugin.manifest.name)),
            };
            if !p.cancelled() {
                let _ = tx.send(answer);
                ctx2.request_repaint();
            }
        });
        if spawned.is_ok() {
            self.support_preview.running = Some((key, progress, rx));
        }
    }

    /// Shows a finished build: the pieces in their role's colour and the marks on the models.
    fn show_support_preview(&mut self, key: u64, answer: Result<Vec<(u64, Arc<crate::plugins::hooks::support::Answer>)>, String>) {
        use crate::plugins::hooks::support::Role;
        self.support_preview.key = key;
        self.support_preview.report.clear();
        self.support_preview.error = None;
        let list = match answer {
            Ok(list) => list,
            Err(e) => {
                self.plugin_shapes.remove(SUPPORT_SHAPES);
                self.support_preview.error = Some(e);
                return;
            }
        };
        let mut shapes = PluginShapes::default();
        let mut marks = Vec::new();
        for (id, a) in &list {
            let name = self.plate().objects.iter().find(|o| o.id == *id).map(|o| o.name.clone()).unwrap_or_default();
            self.support_preview.report.extend(a.report.iter().chain(&a.warnings).map(|l| format!("{name}: {l}")));
            for (role, mesh) in &a.pieces {
                let color = match role {
                    Role::Part => [0.95, 0.72, 0.35, 0.9],
                    Role::Support => [0.62, 0.68, 0.76, 0.8],
                    Role::Interface => [0.35, 0.78, 0.72, 0.85],
                };
                shapes.meshes.push((crate::scene::next_id(), Arc::clone(mesh), color));
            }
            marks.extend(a.marks.iter().map(|(faces, tone)| overlay::Highlight { object: *id, faces: faces.clone(), tone: *tone }));
        }
        shapes.highlights = self.highlight_meshes(&marks);
        self.plugin_shapes.insert(SUPPORT_SHAPES.to_owned(), shapes);
    }

    /// The preview's state under the support plugin's cards on the Support tab: building,
    /// the plugin's report, or why it failed.
    pub(super) fn support_preview_ui(&self, ui: &mut egui::Ui) {
        if self.support_preview.running.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(i18n::tr("Building the supports to show them on the plate…")).color(ui_dim()));
            });
        }
        if let Some(e) = &self.support_preview.error {
            ui.label(RichText::new(e).color(Color32::from_rgb(232, 110, 100)));
        }
        if !self.support_preview.report.is_empty() {
            ui.add_space(4.0);
            for l in &self.support_preview.report {
                ui.label(RichText::new(l).color(ui_dim()).small());
            }
        }
    }
}

/// What one plugin draws on the plate (`overlay` and `highlight` in its answers).
#[derive(Default)]
pub struct PluginShapes {
    pub overlay: Overlay,
    /// The overlay's meshes with their draw ids and colours.
    pub meshes: Vec<(u64, Arc<crate::mesh::Mesh>, [f32; 4])>,
    pub highlights: Vec<HighlightMesh>,
}

impl PluginShapes {
    fn set_overlay(&mut self, mut o: Overlay) {
        self.meshes = std::mem::take(&mut o.meshes).into_iter().map(|(m, c)| (crate::scene::next_id(), Arc::new(m), [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, c[3] as f32 / 255.0])).collect();
        self.overlay = o;
    }
}

/// Highlighted faces of one model, as a mesh in its own coordinates.
pub struct HighlightMesh {
    pub object: u64,
    /// The model's mesh it was made from; a changed model drops it.
    pub mesh_of: u64,
    pub id: u64,
    pub mesh: Arc<crate::mesh::Mesh>,
    pub color: [f32; 4],
}

/// A plugin's items for one menu, with command ids `plugin/<plugin id>/<item id>`. A
/// generator without menu items of its own is in the Add menu, and a mesh tool's items are all
/// in the right-click menu of a model (`Model`); a mesh tool without items has one of its name
/// there and in the Plugins menu.
fn plugin_items(p: &Plugin, menu: &str) -> Vec<Node> {
    let m = &p.manifest;
    let entry = |id: &str, label: &str| -> Node { Item::new(CommandRef::new(format!("plugin/{}/{id}", m.id)), m.tr(label)).english(label).into() };
    let tool = m.kind == Kind::MeshTool && menu == "Model";
    let mut out: Vec<Node> = m.contributes.menu.iter().filter(|i| i.menu == menu || tool).map(|i| entry(&i.id, &i.label)).collect();
    let auto = matches!((m.kind, menu), (Kind::Generator, "Add") | (Kind::MeshTool, "Model" | "Plugins"));
    if auto && m.contributes.menu.is_empty() {
        let label = if m.params.0.is_empty() { m.name.clone() } else { format!("{}…", m.name) };
        out.push(entry("run", &label));
    }
    out
}

/// Rows for a plugin's values, as the model plugins ask for them before they run.
fn param_rows(ui: &mut egui::Ui, m: &crate::plugins::manifest::Manifest, values: &mut Map<String, Value>) {
    use crate::plugins::manifest::ParamType;
    egui::Grid::new(("plugin_values", &m.id)).num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        for (name, p) in &m.params.0 {
            let label = ui.label(m.tr(p.shown_name(name)));
            if !p.tip.is_empty() {
                label.on_hover_text(m.tr(&p.tip));
            }
            let v = values.get(name).cloned().unwrap_or_else(|| p.default_value());
            let new = match p.kind {
                ParamType::Number | ParamType::Int => {
                    let mut x = v.as_f64().unwrap_or(0.0);
                    let mut drag = egui::DragValue::new(&mut x).range(p.min.unwrap_or(-1e6)..=p.max.unwrap_or(1e6)).speed(if p.kind == ParamType::Int { 1.0 } else { 0.1 });
                    if p.kind == ParamType::Int {
                        drag = drag.max_decimals(0);
                    }
                    if !p.unit.is_empty() {
                        drag = drag.suffix(format!(" {}", m.tr(&p.unit)));
                    }
                    ui.add(drag);
                    if p.kind == ParamType::Int { Value::from(x.round() as i64) } else { Value::from(x) }
                }
                ParamType::Bool => {
                    let mut b = v.as_bool().unwrap_or(false);
                    ui.checkbox(&mut b, "");
                    Value::Bool(b)
                }
                ParamType::Choice => {
                    let mut c = v.as_str().unwrap_or_default().to_string();
                    egui::ComboBox::from_id_salt(("plugin_value", &m.id, name)).selected_text(m.tr(&c)).show_ui(ui, |ui| {
                        for o in &p.options {
                            ui.selectable_value(&mut c, o.clone(), m.tr(o));
                        }
                    });
                    Value::String(c)
                }
                ParamType::String | ParamType::Color => {
                    let mut t = v.as_str().unwrap_or_default().to_string();
                    ui.text_edit_singleline(&mut t);
                    Value::String(t)
                }
            };
            if let Some(ok) = p.check(&new) {
                values.insert(name.clone(), ok);
            }
            ui.end_row();
        }
    });
}

/// The app's icon a toolbar button names, if it names one.
fn named_icon(name: &str) -> Option<Icon> {
    Some(match name {
        "move" => Icon::Move,
        "rotate" => Icon::Rotate,
        "scale" => Icon::Scale,
        "lay-flat" => Icon::LayFlat,
        "cut" => Icon::Cut,
        "support" => Icon::Support,
        "drain" => Icon::Drain,
        "measure" => Icon::Measure,
        "paint" => Icon::Paint,
        "arrange" => Icon::Arrange,
        "orient" => Icon::Orient,
        "plus" => Icon::Plus,
        "eye" => Icon::Eye,
        "trash" => Icon::Trash,
        "home" => Icon::Home,
        "layers" => Icon::Layers,
        "close" => Icon::Close,
        "undo" => Icon::Undo,
        _ => return None,
    })
}

/// The filled shapes of a small SVG as outlines that fit a -1..1 square, y down as on screen.
fn svg_outline(svg: &str) -> Option<Vec<Vec<Vec2>>> {
    let region = crate::meshops::svg_region(svg, 0.0).ok()?;
    let (lo, hi) = crate::geom::bbox(&region)?;
    let size = (hi.x - lo.x).max(hi.y - lo.y);
    if size <= 1e-9 {
        return None;
    }
    let mid = (lo + hi) * 0.5;
    let loops = region
        .iter()
        .map(|l| {
            l.iter()
                .map(|q| {
                    let v = (crate::geom::from_pt(q) - mid) * (2.0 / size);
                    Vec2::new(v.x as f32, -v.y as f32)
                })
                .collect()
        })
        .collect();
    Some(loops)
}

/// Draws a card's items. A change goes into `values` at once; it is sent to the plugin when the
/// person lets go of a slider or leaves a text field, not on every frame.
fn draw_items(ui: &mut egui::Ui, list: &[CardItem], values: &mut Map<String, Value>, events: &mut Vec<CardEvent>, m: &crate::plugins::manifest::Manifest, salt: egui::Id) {
    for (n, item) in list.iter().enumerate() {
        let salt = salt.with(n);
        match item {
            CardItem::Heading(t) => {
                ui.add_space(4.0);
                ui.label(RichText::new(m.tr(t)).strong().color(ui_strong()));
            }
            CardItem::Text(t) => {
                ui.label(m.tr(t));
            }
            CardItem::Separator => {
                ui.separator();
            }
            CardItem::Button { id, label, enabled } => {
                if ui.add_enabled(*enabled, egui::Button::new(m.tr(label))).clicked() {
                    events.push(CardEvent { kind: "click", target: id.clone(), value: Value::Null });
                }
            }
            CardItem::Number { id, label, min, max, step, unit, whole, .. } => {
                let mut v = values.get(id).and_then(Value::as_f64).unwrap_or(0.0);
                ui.horizontal(|ui| {
                    ui.label(m.tr(label));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut drag = egui::DragValue::new(&mut v).range(*min..=*max).speed(*step);
                        if *whole {
                            drag = drag.max_decimals(0);
                        }
                        if !unit.is_empty() {
                            drag = drag.suffix(format!(" {}", m.tr(unit)));
                        }
                        let r = ui.add(drag);
                        if r.changed() {
                            let shown = if *whole { Value::from(v.round() as i64) } else { Value::from(v) };
                            values.insert(id.clone(), shown);
                        }
                        if (r.changed() && !r.dragged()) || r.drag_stopped() {
                            events.push(CardEvent { kind: "change", target: id.clone(), value: values.get(id).cloned().unwrap_or_default() });
                        }
                    });
                });
            }
            CardItem::Bool { id, label, .. } => {
                let mut v = values.get(id).and_then(Value::as_bool).unwrap_or(false);
                if ui.checkbox(&mut v, m.tr(label)).changed() {
                    values.insert(id.clone(), Value::Bool(v));
                    events.push(CardEvent { kind: "change", target: id.clone(), value: Value::Bool(v) });
                }
            }
            CardItem::Choice { id, label, options, .. } => {
                let mut v = values.get(id).and_then(Value::as_str).unwrap_or_default().to_string();
                let before = v.clone();
                ui.horizontal(|ui| {
                    ui.label(m.tr(label));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        egui::ComboBox::from_id_salt(salt).selected_text(m.tr(&v)).width(128.0).show_ui(ui, |ui| {
                            for o in options {
                                ui.selectable_value(&mut v, o.clone(), m.tr(o));
                            }
                        });
                    });
                });
                if v != before {
                    values.insert(id.clone(), Value::String(v.clone()));
                    events.push(CardEvent { kind: "change", target: id.clone(), value: Value::String(v) });
                }
            }
            CardItem::Field { id, label, multiline, .. } => {
                let mut v = values.get(id).and_then(Value::as_str).unwrap_or_default().to_string();
                if !label.is_empty() {
                    ui.label(m.tr(label));
                }
                let edit = if *multiline { egui::TextEdit::multiline(&mut v).desired_rows(3) } else { egui::TextEdit::singleline(&mut v) };
                let r = ui.add(edit.id(salt).desired_width(ui.available_width()));
                if r.changed() {
                    values.insert(id.clone(), Value::String(v.clone()));
                }
                if r.lost_focus() {
                    events.push(CardEvent { kind: "change", target: id.clone(), value: Value::String(v) });
                }
            }
            CardItem::Row(inner) => {
                ui.horizontal_wrapped(|ui| draw_items(ui, inner, values, events, m, salt));
            }
            CardItem::Group { label, items: inner, open } => {
                egui::CollapsingHeader::new(m.tr(label)).id_salt(salt).default_open(*open).show(ui, |ui| draw_items(ui, inner, values, events, m, salt));
            }
        }
    }
}

impl App {
    /// `--plugin-run` with a generator or a mesh tool: adds its model, or changes every model on
    /// the plate, before anything is sliced.
    pub(super) fn run_model_plugin_now(&mut self, ctx: &egui::Context, p: Plugin, values: &Map<String, Value>) -> Result<(), String> {
        use crate::plugins::hooks::mesh;
        let params = p.manifest.resolve(values)?;
        let (bx, by) = self.bed();
        let context = mesh::context(p.manifest.kind, "run", if self.resin() { "resin" } else { "fdm" }, [bx, by, self.build_height()]);
        if p.manifest.kind == Kind::Generator {
            let m = mesh::generate(&p, &params, context, &Default::default())?;
            self.finish_import(ctx, vec![(p.manifest.name.clone(), m, Vec::new())], Vec::new());
            return Ok(());
        }
        let jobs: Vec<(u64, Arc<crate::mesh::Mesh>)> = self.plate().objects.iter().map(|o| (o.id, Arc::clone(&o.mesh))).collect();
        for (id, model) in jobs {
            let m = mesh::transform(&p, &model, &params, context.clone(), &Default::default())?;
            if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == id) {
                o.report = m.report();
                o.mesh = Arc::new(m);
                o.mesh_id = crate::scene::next_id();
                o.clear_paint(crate::scene::Channel::Filament);
                o.clear_paint(crate::scene::Channel::Marks);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::testing::{event_body, manifest, module};

    /// A plugin's tool hears that it is on, gets a click with what is under it, and answers
    /// with lines, a label and highlighted faces for the plate and data kept on the model,
    /// which Undo takes back. Leaving the tool tells it so.
    #[test]
    fn a_plugin_tool_draws_on_the_plate_and_keeps_data_on_the_model() {
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, super::super::StartOptions { empty: true, no_session: true, ..Default::default() });
        app.add_shape("cube", crate::mesh::make_box(glam::Vec3::splat(10.0)));
        let id = app.plate().objects[0].id;
        let answer = format!(
            r#"{{"overlay": {{"lines": [{{"points": [[0, 0, 0], [5, 5, 5]]}}], "labels": [{{"at": [1, 1, 1], "text": "Fin"}}], "meshes": [{{"vertices": [[0, 0, 0], [1, 0, 0], [0, 1, 0]], "triangles": [[0, 1, 2]]}}]}},
                "highlight": [{{"object": {id}, "faces": [0, 1, 999], "tone": "bad"}}],
                "commands": [{{"command": "object.data.set", "id": {id}, "data": {{"fins": 1}}}}]}}"#
        );
        let m = manifest("org.test.tool", "ui", r#", "permissions": ["ui.tool", "commands"], "commandAllowlist": ["object.data.set"], "contributes": {"tools": [{"id": "draw", "icon": "paint", "drag": true}]}"#);
        let p = Arc::new(Plugin::from_bytes(&module(&m, &event_body(&answer)), PathBuf::new()).unwrap());
        app.plugins.plugins.push(Arc::clone(&p));
        assert_eq!(app.plugin_plate_tools().len(), 1);
        let undo_before = app.undo.len();

        app.use_plugin_tool(&ctx, Arc::clone(&p), p.manifest.contributes.tools[0].clone());
        assert_eq!(app.tool, super::super::Tool::Plugin);
        let hit = Some((id, glam::Vec3::new(5.0, 5.0, 10.0), glam::Vec3::Z, 0usize));
        app.plugin_tool_event(&ctx, "pick", None, hit, (glam::Vec3::new(5.0, 5.0, 50.0), -glam::Vec3::Z), egui::Modifiers::default());
        let s = &app.plugin_shapes["org.test.tool"];
        assert_eq!((s.overlay.lines.len(), s.overlay.labels.len(), s.meshes.len()), (1, 1, 1));
        // Face 999 isn't the cube's, so two faces are highlighted.
        assert_eq!(s.highlights[0].mesh.t.len(), 2);
        let (mesh_id, highlight_id) = (s.meshes[0].0, s.highlights[0].id);
        assert!(app.plugin_mesh(mesh_id).is_some() && app.plugin_mesh(highlight_id).is_some());
        let (mut objects, mut lines) = (Vec::new(), Vec::new());
        app.plugin_draw(&mut objects, &mut lines);
        assert_eq!((objects.len(), lines.len()), (2, 2));
        assert_eq!(app.plate().objects[0].plugin_data["org.test.tool"]["fins"], 1);

        // The tool's "on" and the click each kept the data: two steps of Undo.
        assert_eq!(app.undo.len(), undo_before + 2);
        app.do_undo();
        app.do_undo();
        assert!(app.plate().objects[0].plugin_data.is_empty());

        app.tool = super::super::Tool::Move;
        app.follow_plugin_tool(&ctx);
        assert!(app.plugin_tool.is_none());
    }

    /// A support plugin's supports show on the plate before slicing, with its marks and its
    /// report on the Support tab. Moving the model takes them away until they are built again,
    /// and another support type clears them.
    #[test]
    fn the_support_plugin_shows_its_supports_before_slicing() {
        use crate::plugins::hooks;
        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, super::super::StartOptions { empty: true, no_session: true, ..Default::default() });
        app.mode = super::super::Mode::Filament;
        app.add_shape("cube", crate::mesh::make_box(glam::Vec3::splat(10.0)));
        let id = app.plate().objects[0].id;
        let pillar = crate::mesh::make_box(glam::Vec3::new(4.0, 4.0, 8.0));
        let roles = vec![1u8; pillar.t.len()];
        let header = json!({"report": ["1 pillar"], "warnings": ["Check the corner."], "marks": [{"faces": [0, 1], "tone": "warn"}]});
        let answer = hooks::export::container_with(hooks::support::ANSWER_MAGIC, &header, &[&hooks::mesh::encode(&pillar), &roles]);
        let wasm = crate::plugins::testing::module(&crate::plugins::testing::manifest("org.test.pillar", "support", r#", "printer": "fdm""#), &crate::plugins::testing::answering(&answer));
        app.plugins.plugins.push(Arc::new(Plugin::from_bytes(&wasm, PathBuf::new()).unwrap()));
        app.fdm_process.support = crate::profiles::SupportKind::Plugin;
        app.fdm_process.support_plugin = "org.test.pillar".into();

        let settle = |app: &mut App| {
            for _ in 0..500 {
                app.follow_support_preview(&ctx);
                if app.support_preview.running.is_none() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the preview never finished");
        };
        settle(&mut app);
        assert!(app.support_preview.error.is_none(), "{:?}", app.support_preview.error);
        let s = &app.plugin_shapes[SUPPORT_SHAPES];
        assert_eq!(s.meshes.len(), 1);
        assert_eq!(s.meshes[0].1.t.len(), pillar.t.len());
        assert_eq!((s.highlights.len(), s.highlights[0].object, s.highlights[0].mesh.t.len()), (1, id, 2));
        assert_eq!(app.support_preview.report, vec!["cube: 1 pillar".to_string(), "cube: Check the corner.".to_string()]);
        let (mut objects, mut lines) = (Vec::new(), Vec::new());
        app.plugin_draw(&mut objects, &mut lines);
        assert_eq!(objects.len(), 2);

        // Moved: the old supports go at once, and new ones come.
        app.plate_mut().objects[0].pos.x += 20.0;
        app.follow_support_preview(&ctx);
        assert!(!app.plugin_shapes.contains_key(SUPPORT_SHAPES));
        settle(&mut app);
        assert!(app.plugin_shapes.contains_key(SUPPORT_SHAPES));

        app.fdm_process.support = crate::profiles::SupportKind::Normal;
        app.follow_support_preview(&ctx);
        assert!(!app.plugin_shapes.contains_key(SUPPORT_SHAPES) && app.support_preview.report.is_empty());
    }


    /// The Support fins plugin's fin tool, its real Python (events don't need its engine):
    /// two clicks on a model keep a wall in the model's own coordinates, a Shift-click on it
    /// takes it away again, Undo brings it back, and the object card counts and clears them.
    #[test]
    fn the_support_fins_tool_keeps_drawn_walls_on_the_model() {
        if crate::plugins::process::python_version().is_err() {
            eprintln!("no Python here; skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("hs-fins-tool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for f in ["manifest.json", "main.py"] {
            std::fs::copy(root.join("plugins/support-fins").join(f), dir.join(f)).unwrap();
        }
        std::fs::copy(root.join("plugins/sdk-python/hybridslicer_plugin.py"), dir.join("hybridslicer_plugin.py")).unwrap();
        let p = Arc::new(Plugin::from_folder(&dir).unwrap());

        let ctx = egui::Context::default();
        let mut app = App::build(&ctx, None, super::super::StartOptions { empty: true, no_session: true, ..Default::default() });
        app.mode = super::super::Mode::Filament;
        app.add_shape("cube", crate::mesh::make_box(glam::Vec3::splat(20.0)));
        app.plate_mut().objects[0].pos.x += 30.0;
        let (id, m) = (app.plate().objects[0].id, app.plate().objects[0].matrix());
        app.plugins.plugins.push(Arc::clone(&p));
        app.use_plugin_tool(&ctx, Arc::clone(&p), p.manifest.contributes.tools[0].clone());
        let (a, b) = (glam::Vec3::new(-6.0, 1.0, 20.0), glam::Vec3::new(6.0, 1.0, 20.0));
        let ray = (glam::Vec3::new(0.0, 0.0, 100.0), -glam::Vec3::Z);
        let click = |app: &mut App, local: glam::Vec3, shift: bool| {
            let hit = Some((id, m.transform_point3(local), glam::Vec3::Z, 0usize));
            app.plugin_tool_event(&ctx, "pick", None, hit, ray, egui::Modifiers { shift, ..Default::default() });
        };
        click(&mut app, a, false);
        let s = &app.plugin_shapes[p.id()];
        assert_eq!((s.overlay.points.len(), s.overlay.labels.len()), (1, 1), "the start is shown");
        assert!(app.plugin_tool_state.get("start").is_some());
        click(&mut app, b, false);
        let walls = app.plate().objects[0].plugin_data[p.id()]["walls"].clone();
        let got: Vec<Vec<Vec<f64>>> = serde_json::from_value(walls).unwrap();
        assert_eq!(got.len(), 1);
        for (end, want) in got[0].iter().zip([a, b]) {
            assert!((0..3).all(|k| (end[k] - want[k] as f64).abs() < 1e-3), "{end:?} isn't {want:?} in the model's coordinates");
        }
        assert!(app.plugin_tool_state.is_null(), "the next click starts a new wall");

        // The object card counts the wall and clears it.
        app.selection = vec![id];
        app.plugin_event(&ctx, &p, Some("drawn"), "open", "", Value::Null);
        let shown = format!("{:?}", app.plugin_cards[&(p.id().to_owned(), "drawn".to_owned())].items);
        assert!(shown.contains("One wall drawn by hand on cube."), "{shown}");

        // A Shift-click near it takes it away; Undo brings it back.
        click(&mut app, glam::Vec3::new(0.5, 2.0, 20.0), true);
        assert!(!app.plate().objects[0].plugin_data.contains_key(p.id()));
        app.do_undo();
        assert!(app.plate().objects[0].plugin_data.contains_key(p.id()));
        app.plugin_event(&ctx, &p, Some("drawn"), "click", "clear", Value::Null);
        assert!(!app.plate().objects[0].plugin_data.contains_key(p.id()));
        crate::plugins::process::stop(&p.hash);
        let _ = std::fs::remove_dir_all(&dir);
    }

}
