//! The agent panel on the right of the window (View › Agent), and the agent's tools run on the
//! open plate. What the agent is told and which tools it gets is in `crate::agent`.
//!
//! The agent's calls reach the window as `crate::agent::Call`s and run here at the start of a
//! frame, on the same plate the person sees. A call that starts the window's own work (reading
//! model files, slicing, saving) answers once that work is done, so the agent gets the print time
//! of the slice it asked for. Each change goes onto the undo list first.

use super::*;
use crate::agent::{Call, Forwarder, HybridContext};
use base64::Engine as _;
use craft_agent::panel::{AgentPanel, AgentPanelState};
use craft_agent::{AgentTools, Connection, Permission, Roots, ToolResult, Wanted};
use craft_mcp::roots::Access;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::path::Path;
use std::sync::RwLock;

/// The widest picture of the window the agent gets, in pixels.
const PICTURE_WIDTH: usize = 1280;

/// The panel, the calls waiting for the window and those waiting for its work to end.
pub struct AgentState {
    /// Taken out while it is drawn, so the rest of the app stays free to read.
    panel: Option<AgentPanelState>,
    context: Arc<HybridContext>,
    calls_tx: Sender<Call>,
    calls: Receiver<Call>,
    /// The agent folders, shared with the thread that answers the agent.
    roots: Arc<RwLock<Roots>>,
    waiting: Vec<Waiting>,
}

/// A call that answers when the window's work is done.
struct Waiting {
    name: String,
    reply: Sender<ToolResult>,
    wanted: Wanted,
    then: Then,
}

/// What a call reports once the window's work is done.
pub(super) enum Then {
    Slice,
    /// Model files read; the objects that were on the plate before.
    Import(Vec<u64>),
    Saved(PathBuf),
    /// A picture of the window, taken after the frame it was asked in.
    Picture(Receiver<ToolResult>),
}

/// How a call answers: now, or later (when the window's work is done, or its picture taken).
pub(super) enum Answer {
    Now(ToolResult),
    AfterJob(Then),
}

impl From<Result<Value, String>> for Answer {
    fn from(r: Result<Value, String>) -> Self {
        Answer::Now(match r {
            Ok(v) => ToolResult::json(&v),
            Err(e) => ToolResult::error(e),
        })
    }
}

impl AgentState {
    /// The panel set up from the person's choices; its chat is kept in `folder` between sessions.
    pub fn new(prefs: &crate::prefs::AgentPrefs, folder: Option<PathBuf>) -> Self {
        let context = Arc::new(HybridContext::new(prefs.review));
        let mut panel = AgentPanelState::new(context.clone());
        panel.set_folder(folder);
        panel.set_connection(Connection::new(prefs.program, prefs.model.clone()));
        panel.set_permission(if prefs.ask_first { Permission::Ask } else { Permission::Auto });
        let (calls_tx, calls) = std::sync::mpsc::channel();
        Self { panel: Some(panel), context, calls_tx, calls, roots: Arc::new(RwLock::new(prefs.roots())), waiting: Vec::new() }
    }

    /// Follow the choices made in Preferences.
    pub fn follow(&mut self, prefs: &crate::prefs::AgentPrefs) {
        self.context.review.store(prefs.review, Ordering::Relaxed);
        if let Ok(mut r) = self.roots.write() {
            *r = prefs.roots();
        }
        if let Some(panel) = &mut self.panel {
            let wanted = Connection::new(prefs.program, prefs.model.clone());
            if *panel.connection() != wanted {
                panel.set_connection(wanted);
            }
            panel.set_permission(if prefs.ask_first { Permission::Ask } else { Permission::Auto });
        }
    }

    fn roots(&self) -> Roots {
        self.roots.read().map(|r| r.clone()).unwrap_or_default()
    }
}

/// What the panel itself needs of the tools: the summary each request carries. The calls go
/// through `Forwarder`, never through here.
struct Summary(Option<String>);

impl AgentTools for Summary {
    fn tools(&mut self) -> Vec<Value> {
        crate::agent::tool_list()
    }

    fn call(&mut self, _name: &str, _args: &Value, _roots: &Roots) -> ToolResult {
        ToolResult::error("the window answers the agent's calls on its own thread")
    }

    fn context(&mut self) -> Option<String> {
        self.0.clone()
    }
}

/// How narrow the agent panel may get. craft-agent puts the program and model pickers (at most
/// 192 points each, 392 with the gap) and New chat on one line that doesn't wrap, so a narrower
/// panel cuts New chat short. Measured from its words in the chosen language, plus the button's
/// padding and the panel's margins.
fn agent_panel_least(ui: &egui::Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let label = ui.painter().layout_no_wrap(crate::i18n::tr("New chat").to_string(), font, egui::Color32::WHITE).size().x;
    (392.0 + label + 2.0 * 14.0 + 2.0 * 10.0 + 8.0).ceil()
}

/// The model ids a call names in `objects`: none when it names none, an error when one isn't a number.
fn ids(args: &Value) -> Result<Option<Vec<u64>>, String> {
    let Some(list) = args.get("objects").filter(|v| !v.is_null()) else { return Ok(None) };
    let list = list.as_array().ok_or("objects must be a list of model ids")?;
    list.iter().map(|v| v.as_u64().ok_or_else(|| format!("{v} is not a model id; window_state lists them"))).collect::<Result<_, _>>().map(Some)
}

fn round1(v: f32) -> f64 {
    (v as f64 * 10.0).round() / 10.0
}

/// The settings of `now` that differ from `base`, by name.
fn changed(now: &impl serde::Serialize, base: &impl serde::Serialize) -> Vec<String> {
    let (Ok(Value::Object(a)), Ok(Value::Object(b))) = (serde_json::to_value(now), serde_json::to_value(base)) else { return Vec::new() };
    a.iter().filter(|(k, v)| b.get(*k) != Some(*v) && k.as_str() != "name").map(|(k, _)| k.clone()).collect()
}

impl App {
    /// Draw the agent panel at the right edge when it is shown. Before the card panels, so it
    /// sits outside them.
    pub(super) fn agent_panel(&mut self, ui: &mut egui::Ui) {
        if !self.prefs.agent.shown {
            return;
        }
        let Some(mut panel) = self.agent.panel.take() else { return };
        let mut summary = Summary(Some(self.agent_summary()));
        let least = agent_panel_least(ui);
        egui::Panel::right("agent")
            .resizable(true)
            .default_size(least)
            .size_range(least..=least.max(760.0))
            .frame(egui::Frame::new().fill(theme::ui_panel()).inner_margin(egui::Margin::same(10)))
            .show(ui, |ui| {
                let out = AgentPanel::new(&mut panel).show(ui, &mut summary);
                let _ = out.cards;
            });
        self.keep_agent_choices(&panel);
        self.agent.panel = Some(panel);
    }

    /// The program, the model and Ask first, as last picked in the panel, kept for the next start.
    fn keep_agent_choices(&mut self, panel: &AgentPanelState) {
        let c = panel.connection();
        let ask = panel.permission() == Permission::Ask;
        let a = &mut self.prefs.agent;
        if a.program != c.kind || a.model != c.model || a.ask_first != ask {
            a.program = c.kind;
            a.model = c.model.clone();
            a.ask_first = ask;
            self.prefs.save();
        }
    }

    /// Run the agent's waiting calls, answer those whose work is done and take in what the agent
    /// reported. Every frame, the panel shown or not, so a request keeps going while it is hidden.
    pub(super) fn serve_agent(&mut self, ctx: &egui::Context) {
        while let Ok(call) = self.agent.calls.try_recv() {
            if !(call.wanted)() {
                let _ = call.reply.send(ToolResult::error("not run: the request was stopped"));
                continue;
            }
            match self.agent_call(ctx, &call.name, &call.args, &call.roots) {
                Answer::Now(r) => {
                    let _ = call.reply.send(headed(&call.name, r));
                }
                Answer::AfterJob(then) => self.agent.waiting.push(Waiting { name: call.name, reply: call.reply, wanted: call.wanted, then }),
            }
        }
        self.answer_waiting();
        let roots = self.agent.roots();
        let Some(mut panel) = self.agent.panel.take() else { return };
        panel.serve(ctx, &mut Summary(None), &roots);
        // A new agent thread brings its own bridge: answered from a thread of ours, so a call can
        // wait for the window's work without holding up the window.
        if let Some(bridge) = panel.take_bridge() {
            crate::agent::serve(bridge, Forwarder::new(self.agent.calls_tx.clone(), ctx.clone()), self.agent.roots.clone());
        }
        if panel.running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.agent.panel = Some(panel);
    }

    /// Answer the calls that waited for the window's work (or its picture), once it is done.
    pub(super) fn answer_waiting(&mut self) {
        for w in std::mem::take(&mut self.agent.waiting) {
            let result = if !(w.wanted)() {
                Some(ToolResult::error("stopped"))
            } else if let Then::Picture(rx) = &w.then {
                rx.try_recv().ok()
            } else if self.job.is_some() {
                None
            } else {
                Some(match self.after_job(&w.then) {
                    Ok(v) => ToolResult::json(&v),
                    Err(e) => ToolResult::error(e),
                })
            };
            match result {
                Some(r) => {
                    let _ = w.reply.send(headed(&w.name, r));
                }
                None => self.agent.waiting.push(w),
            }
        }
    }

    fn after_job(&self, then: &Then) -> Result<Value, String> {
        if let Some(e) = &self.job_error {
            return Err(e.clone());
        }
        match then {
            Then::Slice => self.slice_report(),
            Then::Import(before) => {
                let added: Vec<Value> = self.plate().objects.iter().filter(|o| !before.contains(&o.id)).map(object_entry(&self.selection, &self.supports)).collect();
                if added.is_empty() {
                    return Err("no model could be read from those files".into());
                }
                Ok(json!({"added": added}))
            }
            Then::Picture(_) => Err("the picture is not ready".into()),
            Then::Saved(path) => {
                let size = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
                Ok(json!({"saved": path.display().to_string(), "bytes": size}))
            }
        }
    }

    /// One line per fact the agent should have with each request: what is on the plate, and the
    /// folders it may use.
    fn agent_summary(&self) -> String {
        let (printer, material) = if self.resin() {
            (self.resin_printer.name.clone(), self.resin_mat.name.clone())
        } else {
            (self.fdm_printer.name.clone(), self.filaments.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", "))
        };
        let profile = if self.resin() { &self.resin_process.name } else { &self.fdm_process.name };
        let objects: Vec<String> = self.plate().objects.iter().map(|o| format!("{} (id {})", o.name, o.id)).collect();
        let roots = self.agent.roots();
        let folders: Vec<String> = roots.read().iter().map(|p| p.display().to_string()).collect();
        format!(
            "HybridSlicer, {} mode. Printer: {printer}. Material: {material}. Print profile: {profile}. On the plate: {}. Agent folders: {}.",
            if self.resin() { "resin" } else { "filament" },
            if objects.is_empty() { "nothing".to_owned() } else { objects.join(", ") },
            if folders.is_empty() { "none (opening and saving files is not allowed)".to_owned() } else { folders.join(", ") },
        )
    }

    /// The models a call names (an empty list names none), else the selected ones, else all.
    fn agent_targets(&self, args: &Value) -> Result<Vec<u64>, String> {
        Ok(match ids(args)? {
            Some(v) => v,
            None if !self.selection.is_empty() => self.selection.clone(),
            None => self.plate().objects.iter().map(|o| o.id).collect(),
        })
    }

    /// A file the agent may read or write: inside the folders the call came with, and inside the
    /// agent folders as they are now, so one taken out in Preferences meanwhile counts at once.
    fn agent_path(&self, roots: &Roots, path: &str, access: Access) -> Result<PathBuf, String> {
        let p = roots.check(Path::new(path), access).map_err(|e| e.to_string())?;
        self.agent.roots().check(&p, access).map_err(|e| e.to_string())
    }

    /// Run one of the agent's tools on the open plate.
    pub(super) fn agent_call(&mut self, ctx: &egui::Context, name: &str, args: &Value, roots: &Roots) -> Answer {
        let busy = || Answer::Now(ToolResult::error("the window is busy (slicing or saving); try again when it is done"));
        match name {
            "window_state" => Ok(self.window_state()).into(),
            "list_catalog" => mcp_answer(crate::mcp::tools::list_catalog(args)),
            "describe_settings" => mcp_answer(crate::mcp::tools::describe_settings(args)),
            "inspect_model" => {
                let Some(path) = args.get("path").and_then(Value::as_str) else { return Err("path is required".to_owned()).into() };
                match self.agent_path(roots, path, Access::Read) {
                    Ok(p) => mcp_answer(crate::mcp::tools::inspect_model(&json!({"path": p}))),
                    Err(e) => Err(e).into(),
                }
            }
            "set_mode" => {
                let mode = match args.get("mode").and_then(Value::as_str) {
                    Some("filament") => Mode::Filament,
                    Some("resin") => Mode::Resin,
                    _ => return Err("mode must be filament or resin".to_owned()).into(),
                };
                if mode != self.mode {
                    self.set_mode(mode);
                }
                Ok(json!({"mode": args["mode"]})).into()
            }
            "choose" => self.agent_choose(args).into(),
            "change_settings" => self.agent_settings(args).into(),
            "open_model" => {
                if self.job.is_some() {
                    return busy();
                }
                let paths: Vec<&str> = args.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                if paths.is_empty() {
                    return Err("paths is required".to_owned()).into();
                }
                let mut files = Vec::new();
                for p in paths {
                    match self.agent_path(roots, p, Access::Read) {
                        Ok(f) => files.push(f),
                        Err(e) => return Err(e).into(),
                    }
                }
                let before = self.plate().objects.iter().map(|o| o.id).collect();
                self.import_files(files);
                Answer::AfterJob(Then::Import(before))
            }
            "add_shape" => {
                let (label, mesh) = match args.get("shape").and_then(Value::as_str) {
                    Some("bear") => ("Starter bear", crate::shapes::starter_bear(0.5)),
                    Some("cube") => ("Cube", crate::shapes::cube(20.0)),
                    Some("cylinder") => ("Cylinder", crate::shapes::cylinder(10.0, 20.0)),
                    Some("sphere") => ("Sphere", crate::shapes::sphere_mesh(10.0)),
                    _ => return Err("shape must be bear, cube, cylinder or sphere".to_owned()).into(),
                };
                self.add_shape(label, mesh);
                let added = self.plate().objects.last().map(object_entry(&self.selection, &self.supports));
                Ok(json!({"added": added})).into()
            }
            "select" => {
                if args.get("all").and_then(Value::as_bool) == Some(true) {
                    self.select_all();
                } else {
                    let want = match ids(args) {
                        Ok(v) => v.unwrap_or_default(),
                        Err(e) => return Err(e).into(),
                    };
                    self.selection = self.plate().objects.iter().filter(|o| want.contains(&o.id)).map(|o| o.id).collect();
                }
                Ok(json!({"selected": self.selection})).into()
            }
            "transform" => self.agent_transform(args).into(),
            "arrange" => {
                self.arrange_now(ctx);
                Ok(json!({"objects": self.plate().objects.iter().map(object_entry(&self.selection, &self.supports)).collect::<Vec<_>>()})).into()
            }
            "delete_objects" => {
                let targets = match self.agent_targets(args) {
                    Ok(t) => t,
                    Err(e) => return Err(e).into(),
                };
                if targets.is_empty() {
                    return Ok(json!({"deleted": [], "left": self.plate().objects.len()})).into();
                }
                self.selection = targets.clone();
                self.delete_selected();
                Ok(json!({"deleted": targets, "left": self.plate().objects.len()})).into()
            }
            "auto_supports" => self.agent_supports(args).into(),
            "slice" => {
                if self.job.is_some() {
                    return busy();
                }
                let toasts = self.toasts.len();
                self.start_slice();
                if self.job.is_none() {
                    let why = self.toasts.get(toasts..).and_then(|t| t.last()).map(|t| t.text.clone()).unwrap_or_else(|| "the slice didn't start".into());
                    return Err(why).into();
                }
                Answer::AfterJob(Then::Slice)
            }
            "save_print" => {
                if self.job.is_some() {
                    return busy();
                }
                let Some(path) = args.get("path").and_then(Value::as_str) else { return Err("path is required".to_owned()).into() };
                if !self.result_is_current() {
                    return Err("slice the plate first: there is no slice of what is on the plate now".to_owned()).into();
                }
                let path = match self.agent_path(roots, path, Access::Write) {
                    Ok(p) => p,
                    Err(e) => return Err(e).into(),
                };
                if self.resin() {
                    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or(&self.resin_printer.format).to_owned();
                    let Some(format) = crate::resin::export::ResinFormat::from_extension(&ext) else {
                        return Err(format!("HybridSlicer can't write .{ext} files; use the printer's ending, .{}", self.resin_printer.format)).into();
                    };
                    // .pwmx, .pm5s and the other Anycubic endings share a writer that picks the
                    // variant from the printer's format: give it the ending asked for.
                    let variant = (format == crate::resin::export::ResinFormat::Anycubic).then(|| ext.to_lowercase());
                    self.export_resin_variant(ctx, format, variant, path.clone());
                } else {
                    self.export_gcode_to(ctx, path.clone());
                }
                if self.job.is_none() {
                    return Err("the print could not be saved".to_owned()).into();
                }
                Answer::AfterJob(Then::Saved(path))
            }
            "view_picture" => Answer::AfterJob(Then::Picture(self.agent_picture(ctx))),
            "undo" => {
                if self.undo.is_empty() {
                    return Err("there is nothing to undo".to_owned()).into();
                }
                self.do_undo();
                Ok(json!({"objects": self.plate().objects.len()})).into()
            }
            other => Err(format!("there is no tool called {other}")).into(),
        }
    }

    fn window_state(&self) -> Value {
        let resin = self.resin();
        let (printer, bed) = if resin {
            (self.resin_printer.name.clone(), [self.resin_printer.size_x, self.resin_printer.size_y])
        } else {
            (self.fdm_printer.name.clone(), [self.fdm_printer.bed_x, self.fdm_printer.bed_y])
        };
        let (profile, profile_changed) = if resin {
            (self.resin_process.name.clone(), changed(&self.resin_process, &self.resin_process_base))
        } else {
            (self.fdm_process.name.clone(), changed(&self.fdm_process, &self.fdm_process_base))
        };
        let materials: Vec<String> = if resin { vec![self.resin_mat.name.clone()] } else { self.filaments.iter().map(|f| f.name.clone()).collect() };
        json!({
            "mode": if resin { "resin" } else { "filament" },
            "stage": match self.stage { Stage::Prepare => "prepare", Stage::Preview => "preview" },
            "busy": self.job.is_some(),
            "printer": printer,
            "bed_mm": bed,
            "materials": materials,
            "profile": profile,
            "profile_changed_settings": profile_changed,
            "objects": self.plate().objects.iter().map(object_entry(&self.selection, &self.supports)).collect::<Vec<_>>(),
            "slice": self.slice_report().unwrap_or(Value::Null),
        })
    }

    /// The current slice, or why there is none.
    fn slice_report(&self) -> Result<Value, String> {
        if !self.result_is_current() {
            return Err("there is no slice of the plate as it is now".into());
        }
        if self.resin() {
            let r = self.resin_result.as_ref().ok_or("no slice")?;
            Ok(json!({
                "print_time": crate::mcp::tools::time_text(r.total_time),
                "layers": r.layers.len(),
                "resin_ml": round1(r.volume_ml),
                "resin_g": round1(r.weight_g),
                "cost": round1(r.cost),
                "floating_parts": r.unsupported_islands,
                "warnings": r.warnings,
            }))
        } else {
            let r = self.fdm_result.as_ref().ok_or("no slice")?;
            Ok(json!({
                "print_time": crate::mcp::tools::time_text(r.total_time),
                "layers": r.layers.len(),
                "filament_g": r.filament_g.iter().map(|g| round1(*g)).collect::<Vec<_>>(),
                "filament_m": r.filament_mm.iter().map(|m| round1(*m / 1000.0)).collect::<Vec<_>>(),
                "cost": round1(r.cost),
                "tool_changes": r.tool_changes,
                "warnings": r.warnings,
            }))
        }
    }

    /// Choose printer, materials and print profile by name. Every name is checked first, so a
    /// wrong one leaves the window as it was.
    fn agent_choose(&mut self, args: &Value) -> Result<Value, String> {
        use crate::mcp::tools::pick;
        let text = |k: &str| args.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        if self.resin() {
            if args.get("filaments").is_some() {
                return Err("the window is in resin mode: choose a resin, or switch with set_mode".into());
            }
            let printer = text("printer").map(|w| pick(&self.cat.resin_printers, Some(w), |p| &p.name, "resin printer")).transpose()?;
            let resin = text("resin").map(|w| pick(&self.cat.resins, Some(w), |m| &m.name, "resin")).transpose()?;
            let profile = text("profile").map(|w| pick(&self.cat.resin_processes, Some(w), |p| &p.name, "resin print profile")).transpose()?;
            if let Some(p) = printer {
                let i = self.cat.resin_printers.iter().position(|x| x.name == p.name).unwrap_or(0);
                self.choose_resin_printer(i);
            }
            if let Some(m) = resin {
                self.resin_mat = m;
            }
            if let Some(p) = profile {
                self.resin_process = p;
                self.resin_process_base = self.resin_process.clone();
            }
        } else {
            if args.get("resin").is_some() {
                return Err("the window is in filament mode: choose filaments, or switch with set_mode".into());
            }
            let printer = text("printer").map(|w| pick(&self.cat.fdm_printers, Some(w), |p| &p.name, "filament printer")).transpose()?;
            let slots = (printer.as_ref().unwrap_or(&self.fdm_printer).extruders as usize).max(1);
            let filaments = match args.get("filaments") {
                None => None,
                Some(v) => {
                    let list = v.as_array().ok_or("filaments must be a list of filament names, one for each tool head")?;
                    if list.len() > slots {
                        let name = &printer.as_ref().unwrap_or(&self.fdm_printer).name;
                        return Err(format!("{name} has {slots} tool head(s); give at most {slots} filaments"));
                    }
                    Some(list.iter().map(|n| pick(&self.cat.filaments, Some(n.as_str().ok_or("filaments must be names")?), |f| &f.name, "filament")).collect::<Result<Vec<_>, _>>()?)
                }
            };
            let profile = text("profile").map(|w| pick(&self.cat.fdm_processes, Some(w), |p| &p.name, "print profile")).transpose()?;
            if let Some(p) = printer {
                let i = self.cat.fdm_printers.iter().position(|x| x.name == p.name).unwrap_or(0);
                self.choose_fdm_printer(i);
            }
            for (slot, f) in filaments.into_iter().flatten().enumerate() {
                if slot < self.filaments.len() {
                    self.filaments[slot] = f;
                } else {
                    self.filaments.push(f);
                }
            }
            if let Some(p) = profile {
                self.fdm_process = p;
                self.fdm_process_base = self.fdm_process.clone();
            }
        }
        Ok(self.window_state())
    }

    fn agent_settings(&mut self, args: &Value) -> Result<Value, String> {
        use crate::mcp::tools::with_settings;
        let group = args.get("group").and_then(Value::as_str).ok_or("group is required")?;
        let values = args.get("values").filter(|v| v.is_object()).ok_or("values must be an object of setting names and values")?;
        match group {
            "filament_process" => self.fdm_process = with_settings(&self.fdm_process, Some(values), group)?,
            "filament_printer" => {
                let printer = with_settings(&self.fdm_printer, Some(values), group)?;
                // The printer editor offers 1 to 16 tool heads; the window keeps a filament for each.
                if !(1..=16).contains(&printer.extruders) {
                    return Err(format!("extruders must be between 1 and 16, not {}", printer.extruders));
                }
                self.fdm_printer = printer;
            }
            "filament" => {
                let slot = args.get("slot").and_then(Value::as_u64).map(|s| s as usize);
                if let Some(s) = slot.filter(|s| *s == 0 || *s > self.filaments.len()) {
                    return Err(format!("slot {s} doesn't exist; there are {} filaments", self.filaments.len()));
                }
                let mut changed = self.filaments.clone();
                for (i, f) in changed.iter_mut().enumerate() {
                    if slot.is_none_or(|s| s == i + 1) {
                        *f = with_settings(f, Some(values), group)?;
                    }
                }
                self.filaments = changed;
            }
            "resin_process" => self.resin_process = with_settings(&self.resin_process, Some(values), group)?,
            "resin_printer" => self.resin_printer = with_settings(&self.resin_printer, Some(values), group)?,
            "resin_material" => self.resin_mat = with_settings(&self.resin_mat, Some(values), group)?,
            _ => return Err("group must be one of filament_process, filament_printer, filament, resin_process, resin_printer, resin_material".into()),
        }
        Ok(json!({"changed": values, "group": group}))
    }

    fn agent_transform(&mut self, args: &Value) -> Result<Value, String> {
        let num = |k: &str| args.get(k).and_then(Value::as_f64).map(|v| v as f32);
        let targets = self.agent_targets(args)?;
        if targets.is_empty() {
            return Err("no models named: there are no models on the plate, or objects was empty".into());
        }
        if let Some(s) = num("scale").filter(|s| !(0.01..=100.0).contains(s)) {
            return Err(format!("scale {s} is out of range; give a factor between 0.01 and 100"));
        }
        let turn = Quat::from_rotation_z(num("rotate_z").unwrap_or(0.0).to_radians())
            * Quat::from_rotation_y(num("rotate_y").unwrap_or(0.0).to_radians())
            * Quat::from_rotation_x(num("rotate_x").unwrap_or(0.0).to_radians());
        self.push_undo();
        let (x, y, scale) = (num("x"), num("y"), num("scale"));
        for o in self.plate_mut().objects.iter_mut().filter(|o| targets.contains(&o.id)) {
            // A model lifted for its supports stays lifted.
            let bottom = o.world_bounds().0.z.max(0.0);
            o.rot = (turn * o.rot).normalize();
            if let Some(s) = scale {
                o.scale = Vec3::splat(s);
            }
            if x.is_some() || y.is_some() {
                let (a, b) = o.world_bounds();
                let mid = (a + b) * 0.5;
                o.pos.x += x.map_or(0.0, |x| x - mid.x);
                o.pos.y += y.map_or(0.0, |y| y - mid.y);
            }
            o.drop_to_plate(bottom);
        }
        Ok(json!({"objects": self.plate().objects.iter().filter(|o| targets.contains(&o.id)).map(object_entry(&self.selection, &self.supports)).collect::<Vec<_>>()}))
    }

    fn agent_supports(&mut self, args: &Value) -> Result<Value, String> {
        if !self.resin() {
            return Err("supports are placed by hand only for resin. For filament, set the print setting \"support\" with change_settings (group filament_process, e.g. {\"support\": \"Tree\"})".into());
        }
        let targets = self.agent_targets(args)?;
        if targets.is_empty() {
            return Err("no models named: there are no models on the plate, or objects was empty".into());
        }
        self.push_undo();
        let placed: Vec<(u64, usize)> = targets.iter().map(|id| (*id, self.auto_support(*id))).collect();
        self.refresh_supports();
        let report: Vec<Value> = placed
            .iter()
            .map(|(id, points)| {
                let s = self.supports.get(id);
                json!({"id": id, "points": points, "pillars": s.map_or(0, |s| s.pillars), "branches": s.map_or(0, |s| s.branches), "unreachable": s.map_or(0, |s| s.unreachable)})
            })
            .collect();
        Ok(json!({"supports": report}))
    }

    /// A picture of the window as it shows now: taken once this frame is drawn, and handed over
    /// at the start of a later one.
    fn agent_picture(&mut self, ctx: &egui::Context) -> Receiver<ToolResult> {
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        ctx.request_screenshot(move |image| {
            let _ = tx.send(picture_result(&image));
            wake.request_repaint();
        });
        ctx.request_repaint();
        rx
    }
}

/// `r` with a plain line first: the panel shows a result's first line on its card, and a line
/// of JSON neither reads well nor wraps. The agent reads the JSON after it.
fn headed(name: &str, r: ToolResult) -> ToolResult {
    if r.is_error {
        return r;
    }
    let Ok(v) = serde_json::from_str::<Value>(r.first_text()) else { return r };
    let tr = crate::i18n::tr;
    let n = |key: &str| v[key].as_array().map_or(0, Vec::len).to_string();
    let names = |key: &str| v[key].as_array().map(|a| a.iter().filter_map(|o| o["name"].as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let line = match name {
        "window_state" => tr("{n} models on the plate").replace("{n}", &n("objects")),
        "list_catalog" => tr("Catalogue read").to_owned(),
        "describe_settings" => tr("Setting names read").to_owned(),
        "inspect_model" => tr("Model file read").to_owned(),
        "set_mode" if v["mode"] == "resin" => tr("Switched to resin").to_owned(),
        "set_mode" => tr("Switched to filament").to_owned(),
        "choose" => format!("{} · {}", v["printer"].as_str().unwrap_or(""), v["profile"].as_str().unwrap_or("")),
        "change_settings" => tr("Changed: {names}").replace("{names}", &v["changed"].as_object().map(|m| m.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default()),
        "open_model" => tr("Added: {names}").replace("{names}", &names("added")),
        "add_shape" => tr("Added: {names}").replace("{names}", v["added"]["name"].as_str().unwrap_or("")),
        "select" => tr("{n} selected").replace("{n}", &n("selected")),
        "transform" => tr("Placed: {names}").replace("{names}", &names("objects")),
        "arrange" => tr("Plate arranged").to_owned(),
        "delete_objects" => tr("{n} left on the plate").replace("{n}", &v["left"].to_string()),
        "auto_supports" => {
            let points: u64 = v["supports"].as_array().into_iter().flatten().filter_map(|s| s["points"].as_u64()).sum();
            tr("{n} support points placed").replace("{n}", &points.to_string())
        }
        "slice" => tr("Print time {time}, {layers} layers").replace("{time}", v["print_time"].as_str().unwrap_or("")).replace("{layers}", &v["layers"].to_string()),
        "save_print" => tr("Saved {file}").replace("{file}", v["saved"].as_str().unwrap_or("")),
        "undo" => tr("Last change undone").to_owned(),
        _ => return r,
    };
    ToolResult::text(format!("{line}\n{v}"))
}

fn mcp_answer(r: Result<crate::mcp::tools::Output, String>) -> Answer {
    r.map(|o| o.value).into()
}

/// One model as the agent sees it.
fn object_entry<'a>(selection: &'a [u64], supports: &'a AHashMap<u64, SupportCache>) -> impl Fn(&PlateObject) -> Value + 'a {
    move |o| {
        let (a, b) = o.world_bounds();
        json!({
            "id": o.id,
            "name": o.name,
            "position_mm": [round1((a.x + b.x) * 0.5), round1((a.y + b.y) * 0.5)],
            "bottom_mm": round1(a.z),
            "size_mm": [round1(b.x - a.x), round1(b.y - a.y), round1(b.z - a.z)],
            "selected": selection.contains(&o.id),
            "support_points": o.support_points.len(),
            "support_links": o.support_links.len(),
            "support_pillars": supports.get(&o.id).map_or(0, |s| s.pillars),
        })
    }
}

/// The window's picture as an image block, at most `PICTURE_WIDTH` wide.
fn picture_result(image: &egui::ColorImage) -> ToolResult {
    let [w, h] = image.size;
    let step = w.div_ceil(PICTURE_WIDTH).max(1);
    let (sw, sh) = (w / step, h / step);
    let mut rgba = Vec::with_capacity(sw * sh * 4);
    for y in 0..sh {
        for x in 0..sw {
            rgba.extend_from_slice(&image.pixels[y * step * w + x * step].to_srgba_unmultiplied());
        }
    }
    match crate::resin::export::encode_png(sw as u32, sh as u32, &rgba, craft_png::Layout::Rgba) {
        Ok(png) => ToolResult::from_content(vec![json!({"type": "image", "mimeType": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(png)})], false),
        Err(e) => ToolResult::error(format!("the picture could not be made: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window's state without the window, its session or the saved chat.
    fn app() -> (App, egui::Context) {
        let ctx = egui::Context::default();
        let app = App::build(&ctx, None, StartOptions { empty: true, no_session: true, ..Default::default() });
        (app, ctx)
    }

    #[test]
    fn the_agent_panel_leaves_room_for_new_chat() {
        // craft-agent's header needs 476 points for its pickers and New chat in English (measured
        // in its own tests); the panel adds 10 points of margin on each side.
        let ctx = egui::Context::default();
        let mut least = 0.0;
        let mut out = ctx.run_ui(Default::default(), |ui| least = agent_panel_least(ui));
        out.textures_delta.clear();
        assert!(least >= 476.0 + 20.0, "the panel may get narrower than its header: {least}");
        assert!(least <= 760.0, "the least width is wider than the panel may be: {least}");
    }

    /// Run a tool as the agent would, waiting for the window's work when it starts some.
    /// The agent folders in Preferences are the ones the call came with, unless a test changes them.
    fn call(app: &mut App, ctx: &egui::Context, name: &str, args: Value, roots: &Roots) -> Result<Value, String> {
        *app.agent.roots.write().unwrap() = roots.clone();
        call_as_now(app, ctx, name, args, roots)
    }

    /// Run a tool with the agent folders as Preferences has them now.
    fn call_as_now(app: &mut App, ctx: &egui::Context, name: &str, args: Value, roots: &Roots) -> Result<Value, String> {
        match app.agent_call(ctx, name, &args, roots) {
            Answer::Now(r) if r.is_error => Err(r.first_text().to_owned()),
            Answer::Now(r) => Ok(serde_json::from_str(r.first_text()).unwrap_or(Value::Null)),
            Answer::AfterJob(then) => {
                let start = std::time::Instant::now();
                while app.job.is_some() {
                    assert!(start.elapsed().as_secs() < 120, "{name} took too long");
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    app.poll_job(ctx);
                }
                app.after_job(&then)
            }
        }
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hsc-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn settings_change_by_name_and_a_typo_is_explained() {
        let (mut app, ctx) = app();
        let none = Roots::default();
        call(&mut app, &ctx, "change_settings", json!({"group": "filament_process", "values": {"walls": 7, "infill_density": 35.0}}), &none).unwrap();
        assert_eq!(app.fdm_process.walls, 7);
        assert_eq!(app.fdm_process.infill_density, 35.0);
        let state = call(&mut app, &ctx, "window_state", json!({}), &none).unwrap();
        let changed: Vec<&str> = state["profile_changed_settings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(changed.contains(&"walls") && changed.contains(&"infill_density"), "{changed:?}");
        let e = call(&mut app, &ctx, "change_settings", json!({"group": "filament_process", "values": {"wals": 3}}), &none).unwrap_err();
        assert!(e.contains("unknown setting \"wals\""), "{e}");
        assert_eq!(app.fdm_process.walls, 7, "a refused change leaves the settings alone");
        // One filament of several, by its slot.
        app.filaments = vec![Filament::default(), Filament::default()];
        call(&mut app, &ctx, "change_settings", json!({"group": "filament", "slot": 2, "values": {"nozzle": 231.0}}), &none).unwrap();
        assert_eq!((app.filaments[0].nozzle, app.filaments[1].nozzle), (Filament::default().nozzle, 231.0));
    }

    #[test]
    fn models_open_only_from_the_agent_folders() {
        let (mut app, ctx) = app();
        let inside = folder("open-in");
        let outside = folder("open-out");
        let cube = crate::shapes::cube(20.0);
        cube.write_stl(&inside.join("cube.stl")).unwrap();
        cube.write_stl(&outside.join("cube.stl")).unwrap();
        let roots = Roots::new(std::slice::from_ref(&inside), std::slice::from_ref(&inside)).unwrap();
        let e = call(&mut app, &ctx, "open_model", json!({"paths": [outside.join("cube.stl")]}), &roots).unwrap_err();
        assert!(e.contains("outside"), "{e}");
        assert!(app.plate().objects.is_empty());
        let added = call(&mut app, &ctx, "open_model", json!({"paths": [inside.join("cube.stl")]}), &roots).unwrap();
        assert_eq!(app.plate().objects.len(), 1);
        let size: Vec<f64> = added["added"][0]["size_mm"].as_array().unwrap().iter().filter_map(Value::as_f64).collect();
        assert_eq!(size, [20.0, 20.0, 20.0]);
        assert_eq!(added["added"][0]["bottom_mm"], 0.0);
        let _ = std::fs::remove_dir_all(&inside);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn models_move_turn_and_resize_and_stay_on_the_plate() {
        let (mut app, ctx) = app();
        let none = Roots::default();
        call(&mut app, &ctx, "add_shape", json!({"shape": "cube"}), &none).unwrap();
        let id = app.plate().objects[0].id;
        let out = call(&mut app, &ctx, "transform", json!({"objects": [id], "x": 50.0, "y": 60.0, "scale": 2.0, "rotate_z": 45.0}), &none).unwrap();
        let o = &out["objects"][0];
        assert_eq!(o["position_mm"], json!([50.0, 60.0]));
        assert_eq!(o["bottom_mm"], 0.0);
        // 40 mm across after doubling, turned 45 degrees: the diagonal, 56.6 mm.
        assert_eq!(o["size_mm"], json!([56.6, 56.6, 40.0]));
        assert!(call(&mut app, &ctx, "transform", json!({"scale": 0.0}), &none).is_err());
        call(&mut app, &ctx, "undo", json!({}), &none).unwrap();
        let (a, b) = app.plate().objects[0].world_bounds();
        assert!(((b - a).x - 20.0).abs() < 0.01, "undo takes the change back");
    }

    #[test]
    fn resin_supports_hold_a_sphere() {
        let (mut app, ctx) = app();
        let none = Roots::default();
        call(&mut app, &ctx, "set_mode", json!({"mode": "resin"}), &none).unwrap();
        call(&mut app, &ctx, "add_shape", json!({"shape": "sphere"}), &none).unwrap();
        let out = call(&mut app, &ctx, "auto_supports", json!({}), &none).unwrap();
        let s = &out["supports"][0];
        assert!(s["points"].as_u64().unwrap() > 0, "{out}");
        assert!(s["pillars"].as_u64().unwrap() > 0, "{out}");
        // The sphere was lifted off the plate to stand on its supports.
        assert!(app.plate().objects[0].world_bounds().0.z > 0.5);
        call(&mut app, &ctx, "set_mode", json!({"mode": "filament"}), &none).unwrap();
        let e = call(&mut app, &ctx, "auto_supports", json!({}), &none).unwrap_err();
        assert!(e.contains("support"), "{e}");
    }

    #[test]
    fn a_slice_answers_with_its_result_and_saves_only_in_the_folders() {
        let (mut app, ctx) = app();
        let out_dir = folder("save");
        let roots = Roots::new(std::slice::from_ref(&out_dir), std::slice::from_ref(&out_dir)).unwrap();
        let e = call(&mut app, &ctx, "slice", json!({}), &roots).unwrap_err();
        assert!(e.contains("nothing on the plate"), "{e}");
        call(&mut app, &ctx, "add_shape", json!({"shape": "cube"}), &roots).unwrap();
        assert!(call(&mut app, &ctx, "save_print", json!({"path": out_dir.join("a.gcode")}), &roots).is_err(), "nothing sliced yet");
        let r = call(&mut app, &ctx, "slice", json!({}), &roots).unwrap();
        assert!(r["layers"].as_u64().unwrap() > 50, "{r}");
        assert!(r["filament_g"][0].as_f64().unwrap() > 1.0, "{r}");
        let state = call(&mut app, &ctx, "window_state", json!({}), &roots).unwrap();
        assert_eq!(state["slice"]["layers"], r["layers"]);
        let e = call(&mut app, &ctx, "save_print", json!({"path": std::env::temp_dir().join("hsc-agent-elsewhere.gcode")}), &roots).unwrap_err();
        assert!(e.contains("outside"), "{e}");
        let saved = call(&mut app, &ctx, "save_print", json!({"path": out_dir.join("a.gcode")}), &roots).unwrap();
        assert!(saved["bytes"].as_u64().unwrap() > 10_000, "{saved}");
        let gcode = std::fs::read_to_string(out_dir.join("a.gcode")).unwrap();
        assert!(gcode.contains("G1"));
        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn each_answer_starts_with_a_plain_line_for_its_card() {
        let r = headed("slice", ToolResult::json(&json!({"print_time": "36m 3s", "layers": 256})));
        let text = r.first_text();
        let (line, rest) = text.split_once('\n').unwrap();
        assert_eq!(line, "Print time 36m 3s, 256 layers");
        assert_eq!(serde_json::from_str::<Value>(rest).unwrap()["layers"], 256);
        let r = headed("change_settings", ToolResult::json(&json!({"changed": {"walls": 3, "infill_density": 20}, "group": "filament_process"})));
        assert!(r.first_text().starts_with("Changed: infill_density, walls\n") || r.first_text().starts_with("Changed: walls, infill_density\n"), "{}", r.first_text());
        // Errors and pictures stay as they are.
        assert_eq!(headed("slice", ToolResult::error("busy")).first_text(), "busy");
    }

    #[test]
    fn an_empty_list_names_no_models_and_a_bad_id_is_refused() {
        let (mut app, ctx) = app();
        let none = Roots::default();
        call(&mut app, &ctx, "add_shape", json!({"shape": "cube"}), &none).unwrap();
        call(&mut app, &ctx, "add_shape", json!({"shape": "sphere"}), &none).unwrap();
        let out = call(&mut app, &ctx, "delete_objects", json!({"objects": []}), &none).unwrap();
        assert_eq!(out["left"], 2, "an empty list deleted models: {out}");
        assert!(call(&mut app, &ctx, "delete_objects", json!({"objects": ["one"]}), &none).is_err());
        assert!(call(&mut app, &ctx, "transform", json!({"objects": [], "x": 10.0}), &none).is_err());
        assert_eq!(app.plate().objects.len(), 2);
        app.selection.clear();
        call(&mut app, &ctx, "delete_objects", json!({}), &none).unwrap();
        assert!(app.plate().objects.is_empty(), "no list and nothing selected: every model");
    }

    #[test]
    fn a_folder_taken_out_in_preferences_counts_for_calls_already_sent() {
        let (mut app, ctx) = app();
        let dir = folder("taken-out");
        crate::shapes::cube(20.0).write_stl(&dir.join("cube.stl")).unwrap();
        let sent_with = Roots::new(std::slice::from_ref(&dir), std::slice::from_ref(&dir)).unwrap();
        *app.agent.roots.write().unwrap() = Roots::default();
        let e = call_as_now(&mut app, &ctx, "open_model", json!({"paths": [dir.join("cube.stl")]}), &sent_with).unwrap_err();
        assert!(e.contains("root") || e.contains("outside"), "{e}");
        assert!(app.plate().objects.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tool_head_count_the_window_cant_hold_is_refused() {
        let (mut app, ctx) = app();
        let none = Roots::default();
        let e = call(&mut app, &ctx, "change_settings", json!({"group": "filament_printer", "values": {"extruders": 4294967295u64}}), &none).unwrap_err();
        assert!(e.contains("extruders"), "{e}");
        assert_eq!(app.fdm_printer.extruders, FdmPrinter::default().extruders);
        call(&mut app, &ctx, "change_settings", json!({"group": "filament_printer", "values": {"extruders": 2}}), &none).unwrap();
        assert_eq!(app.fdm_printer.extruders, 2);
    }

    #[test]
    fn a_wrong_name_in_choose_changes_nothing() {
        let (mut app, ctx) = app();
        let none = Roots::default();
        let before = app.fdm_printer.name.clone();
        let other = app.cat.fdm_printers.iter().find(|p| p.name != before).expect("a second printer").name.clone();
        assert!(call(&mut app, &ctx, "choose", json!({"printer": other, "profile": "no such profile at all"}), &none).is_err());
        assert_eq!(app.fdm_printer.name, before, "the printer changed although the profile was wrong");
        assert!(call(&mut app, &ctx, "choose", json!({"printer": other, "filaments": ["no such filament"]}), &none).is_err());
        assert_eq!(app.fdm_printer.name, before);
        call(&mut app, &ctx, "choose", json!({"printer": other}), &none).unwrap();
        assert_eq!(app.fdm_printer.name, other);
    }

    #[test]
    fn the_catalogue_names_choose_profiles() {
        let (mut app, ctx) = app();
        let none = Roots::default();
        let state = call(&mut app, &ctx, "choose", json!({"profile": "0.20 mm Vase"}), &none).unwrap();
        assert_eq!(state["profile"], "0.20 mm Vase");
        assert_eq!(app.fdm_process_base.name, "0.20 mm Vase");
        assert!(call(&mut app, &ctx, "choose", json!({"profile": "no such profile at all"}), &none).is_err());
        assert!(call(&mut app, &ctx, "choose", json!({"resin": "Standard grey"}), &none).is_err(), "a resin in filament mode");
        assert!(call(&mut app, &ctx, "no_such_tool", json!({}), &none).is_err());
    }
}
