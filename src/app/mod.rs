//! The window: holds what's on the plate and the chosen settings, and hands
//! heavy work to background threads so the interface never freezes.

mod about;
mod actions;
mod agent;
mod calibrate;
mod context;
mod control;
pub mod craft;
mod dialogs;
mod dock;
mod library;
mod menu;
pub mod frame;
pub mod placement;
mod mixes;
mod preferences;
mod panels;
mod patterns;
mod plugins;
mod preview;
mod settings;
mod joins;
mod strengths;
pub mod theme;
mod top;
mod updates;
pub use updates::finish_update;
mod view;

use crate::keys::Command;
use crate::fdm::{FdmResult, Feature};
use crate::mesh::Mesh;
use crate::profiles::*;
use crate::render::{Camera, GpuSeg, Viewport3d};
use crate::resin::gpu::GpuRaster;
use crate::resin::{ResinJob, ResinResult};
use crate::scene::*;
use crate::slicing::Progress;
use ahash::AHashMap;
use glam::{Quat, Vec3};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Filament,
    Resin,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Prepare,
    Preview,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Move,
    Rotate,
    Scale,
    LayFlat,
    Cut,
    SupportPoint,
    DrainHole,
    Measure,
    /// Paint filaments onto the model.
    Paint,
    /// A plugin's tool (`App::plugin_tool`): clicks and drags go to the plugin.
    Plugin,
}

/// Options of the model tools: simplify, and text or a drawing on a model.
#[derive(Clone, Debug)]
pub struct ShapeTools {
    /// How far a simplified surface may move, in mm.
    pub max_error: f32,
    pub text: String,
    /// A font family on this computer; empty takes a common bold sans.
    pub font: String,
    /// Height of capital letters, or of the whole drawing, in mm.
    pub height: f32,
    /// How far the text stands out, or how deep it is cut, in mm.
    pub depth: f32,
    pub cut: bool,
    pub face: crate::meshops::Face,
}

impl Default for ShapeTools {
    fn default() -> Self {
        ShapeTools { max_error: 0.05, text: String::new(), font: String::new(), height: 8.0, depth: 1.0, cut: false, face: crate::meshops::Face::Top }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaintMode {
    Brush,
    Fill,
    Erase,
}

/// What the paint tool puts on the surface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaintKind {
    Filament,
    SupportEnforcer,
    SupportBlocker,
    SeamEnforcer,
    SeamBlocker,
    Fuzzy,
}

impl PaintKind {
    pub const ALL: [PaintKind; 6] = [
        PaintKind::Filament,
        PaintKind::SupportEnforcer,
        PaintKind::SupportBlocker,
        PaintKind::SeamEnforcer,
        PaintKind::SeamBlocker,
        PaintKind::Fuzzy,
    ];
    pub fn label(self) -> &'static str {
        match self {
            PaintKind::Filament => "Filament",
            PaintKind::SupportEnforcer => "Support enforcer",
            PaintKind::SupportBlocker => "Support blocker",
            PaintKind::SeamEnforcer => "Seam enforcer",
            PaintKind::SeamBlocker => "Seam blocker",
            PaintKind::Fuzzy => "Fuzzy skin",
        }
    }
    /// What is stored on the triangles, or `None` for a filament.
    pub fn mark(self) -> Option<u8> {
        match self {
            PaintKind::Filament => None,
            PaintKind::SupportEnforcer => Some(crate::paint::SUPPORT_ENFORCER),
            PaintKind::SupportBlocker => Some(crate::paint::SUPPORT_BLOCKER),
            PaintKind::SeamEnforcer => Some(crate::paint::SEAM_ENFORCER),
            PaintKind::SeamBlocker => Some(crate::paint::SEAM_BLOCKER),
            PaintKind::Fuzzy => Some(crate::paint::FUZZY),
        }
    }
    pub fn channel(self) -> crate::scene::Channel {
        if self == PaintKind::Filament { crate::scene::Channel::Filament } else { crate::scene::Channel::Marks }
    }
}

/// Colour a mark is drawn in (RGB): green to add, red to forbid.
pub fn mark_colour(mark: u8) -> [u8; 3] {
    match mark {
        crate::paint::SUPPORT_ENFORCER => [60, 200, 90],
        crate::paint::SUPPORT_BLOCKER => [225, 70, 70],
        crate::paint::SEAM_ENFORCER => [70, 150, 235],
        crate::paint::SEAM_BLOCKER => [235, 150, 50],
        _ => [170, 90, 220],
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorScheme {
    Feature,
    Speed,
    Flow,
    LayerHeight,
    LineWidth,
    Fan,
    Temperature,
    LayerTime,
    Filament,
}

impl ColorScheme {
    pub const ALL: [ColorScheme; 9] = [
        ColorScheme::Feature,
        ColorScheme::Speed,
        ColorScheme::Flow,
        ColorScheme::LayerHeight,
        ColorScheme::LineWidth,
        ColorScheme::Fan,
        ColorScheme::Temperature,
        ColorScheme::LayerTime,
        ColorScheme::Filament,
    ];
    pub fn label(self) -> &'static str {
        match self {
            ColorScheme::Feature => "Line type",
            ColorScheme::Speed => "Speed",
            ColorScheme::Flow => "Flow rate",
            ColorScheme::LayerHeight => "Layer height",
            ColorScheme::LineWidth => "Line width",
            ColorScheme::Fan => "Fan speed",
            ColorScheme::Temperature => "Temperature",
            ColorScheme::LayerTime => "Layer time",
            ColorScheme::Filament => "Filament",
        }
    }
}

/// What a background job hands back.
pub enum JobOutcome {
    Fdm(Arc<FdmResult>, u64),
    Resin(Arc<ResinResult>, Arc<ResinJob>, u64),
    Hollow { object: u64, cavity: Arc<Mesh>, opening: Option<Arc<Mesh>>, scale: Vec3 },
    Saved(String),
    /// Printers that answered on the local network.
    Found(Vec<crate::network::Found>),
    /// A model whose triangles changed in its own coordinates (simplified, repaired).
    Remeshed { object: u64, mesh: Mesh, note: String },
    /// A new model, in plate coordinates, in place of `replace` (a boolean, text, a drawing).
    /// Its print settings come from `like`.
    Reshaped { replace: Vec<u64>, like: Option<u64>, name: String, mesh: Mesh, note: String },
    Imported(Vec<(String, Mesh, Vec<String>)>, Vec<String>),
}

pub struct RunningJob {
    pub progress: Progress,
    pub rx: Receiver<Result<JobOutcome, String>>,
    pub cancelled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Info,
    Good,
    Warn,
    Bad,
}

pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub until: f64,
}

#[derive(Clone)]
pub struct SupportCache {
    pub key: String,
    /// Supports and raft together: what gets sliced.
    pub mesh: Arc<Mesh>,
    /// For drawing, the supports without their raft (`mesh_id`) and the raft
    /// alone (`raft_id`), split at `raft_start` (see `supports::Structure`).
    pub mesh_id: u64,
    pub raft_id: u64,
    pub raft_start: usize,
    pub pillars: usize,
    pub branches: usize,
    pub landed: usize,
    pub unreachable: usize,
    /// Where those spots are, on the plate, less any that a support built
    /// close by holds: painted red on the model.
    pub unreachable_at: Vec<Vec3>,
    /// Every touch point no support could be built for, held or not.
    pub failed_at: Vec<Vec3>,
    pub skipped: usize,
    /// The straight pieces of the supports, for clicking on them.
    pub rods: Arc<Vec<crate::resin::links::Rod>>,
    /// Which of the object's links couldn't be built.
    pub loose: Vec<usize>,
    /// Touch points that couldn't branch from the support chosen for them, on the plate.
    pub apart: Vec<Vec3>,
}

/// The parts of one object that start in mid-air, kept relative to its
/// position sideways. They are found again when its shape, turn, size or place,
/// the layer height or the printer's pixels change.
#[derive(Clone)]
pub struct IslandCache {
    pub key: String,
    pub spots: Vec<crate::resin::supports::IslandSpot>,
    /// The id each spot's coloured surface is drawn with, one per spot.
    pub mesh_ids: Vec<u64>,
}

/// Islands still being looked for, away from the window so a large model
/// doesn't hold it up.
pub struct IslandJob {
    pub key: String,
    pub rx: Receiver<Vec<crate::resin::supports::IslandSpot>>,
}

/// Dragging a move, turn or size handle.
#[derive(Clone, Copy, Debug)]
pub enum Drag {
    Axis { axis: usize, start_pos: Vec3, press: egui::Pos2 },
    Plane { offset: Vec3 },
    Ring { axis: usize, start_rot: Quat, start_angle: f32 },
    Size { axis: Option<usize>, start_scale: Vec3, press: egui::Pos2, length: f32 },
}

pub struct App {
    pub cat: Catalogue,
    pub mode: Mode,
    pub stage: Stage,
    pub fdm_printer: FdmPrinter,
    pub fdm_process: FdmProcess,
    pub fdm_process_base: FdmProcess,
    pub filaments: Vec<Filament>,
    pub resin_printer: ResinPrinter,
    pub resin_process: ResinProcess,
    pub resin_process_base: ResinProcess,
    pub resin_mat: ResinMaterial,

    pub plates: Vec<Plate>,
    pub active: usize,
    pub selection: Vec<u64>,
    pub undo: Vec<(Vec<Plate>, usize)>,
    pub redo: Vec<(Vec<Plate>, usize)>,

    pub camera: Camera,
    pub tool: Tool,
    pub drag: Option<Drag>,
    /// Where the cut tool cuts: across X (0), Y (1) or Z (2), at this position.
    pub cut_axis: usize,
    pub cut_at: f32,
    /// Turn each piece so its cut face lies on the plate.
    pub cut_flat: bool,
    /// Find room for the pieces; otherwise they stay where they were, just apart.
    pub cut_place: bool,
    /// Copies for the array tool: across, deep, and the space between.
    pub array: (u32, u32, f32),
    /// Keyboard shortcuts, and the command waiting for its new key.
    pub keys: crate::keys::Keymap,
    /// The command waiting for a new key, and which of its keys it replaces (`None`: one more).
    pub capturing: Option<(crate::keys::Command, Option<usize>)>,
    pub key_notice: String,
    /// Theme, language, updates and the agent's setup.
    pub prefs: crate::prefs::Prefs,
    /// The agent panel and the agent's calls (`agent.rs`).
    pub agent: agent::AgentState,
    /// False in tests: nothing is written to the settings folder's session.
    pub keeps_session: bool,
    /// File › Preferences…, while it is open.
    pub preferences: Option<preferences::PrefsWindow>,
    pub measure: Vec<Vec3>,
    pub show_overhang: bool,
    pub lock_scale: bool,
    /// Space left between models when the plate is arranged, in mm: for filament, then resin.
    pub arrange_gap: [f32; 2],
    pub hover_point: Option<(Vec3, Vec3)>,
    /// Painting: filament slot, mode, brush size (mm) and crease angle for fill.
    pub paint_slot: usize,
    pub paint_mode: PaintMode,
    pub paint_kind: PaintKind,
    /// Colours made by alternating filaments layer by layer.
    pub mixes: Vec<crate::mixing::MixedFilament>,
    /// The mix the paint brush uses, instead of a single filament.
    pub paint_mix: Option<usize>,
    pub mix_edit: mixes::MixEdit,
    pub paint_radius: f32,
    pub paint_angle: f32,
    /// True while a brush stroke is being dragged, and where its last dab landed.
    pub painting: bool,
    /// A box being dragged over the view to select several models: start and current corner.
    pub marquee: Option<(egui::Pos2, egui::Pos2)>,
    pub last_dab: Option<Vec3>,
    pub drag_plane_z: f32,
    pub framed: bool,
    pub layout: dock::DockLayout,
    pub fit_layer_view: bool,
    pub was_split: bool,
    pub zoom_on_start: f32,
    pub export_to: Option<PathBuf>,
    pub pending_hollow: bool,
    pub section_z: Option<f32>,

    pub viewport: Option<Viewport3d>,
    pub raster: Option<GpuRaster>,
    pub gpu_label: String,
    pub job: Option<RunningJob>,
    /// Why the last background job failed, until the next one starts: the agent's slice and
    /// save answer with it.
    pub job_error: Option<String>,

    pub fdm_result: Option<Arc<FdmResult>>,
    pub fdm_fingerprint: u64,
    pub resin_result: Option<Arc<ResinResult>>,
    pub resin_job: Option<Arc<ResinJob>>,
    pub resin_fingerprint: u64,
    pub toolpath_ready: bool,
    pub seg_colors_dirty: bool,
    pub gpu_segs: Vec<GpuSeg>,

    pub layer_high: usize,
    pub layer_low: usize,
    /// G-code being typed for a layer action.
    pub layer_gcode_text: String,
    pub move_end: f32,
    pub scheme: ColorScheme,
    pub feature_on: [bool; Feature::COUNT],
    pub playing: bool,
    pub resin_layer: usize,
    pub layer_texture: Option<egui::TextureHandle>,
    pub layer_tex_key: (usize, [u32; 2], [i32; 3]),
    pub layer_zoom: f32,
    pub layer_pan: egui::Vec2,

    pub supports: AHashMap<u64, SupportCache>,
    /// Where each object's parts start in mid-air, for the support tool
    /// (see `App::refresh_islands`), and the ones still being looked for.
    pub islands: AHashMap<u64, IslandCache>,
    pub island_jobs: AHashMap<u64, IslandJob>,
    /// The support tool's *Islands* and *Show specks* switches.
    pub show_islands: bool,
    pub show_specks: bool,
    /// Islands the person chose to ignore, by object and lowest point relative
    /// to the object's place. Forgotten when the support tool closes.
    pub island_ignored: Vec<(u64, Vec3)>,
    /// The island the navigator shows, and its place in the list, which the
    /// next one takes over once it is held.
    pub island_pick: Option<(u64, Vec3)>,
    pub island_pos: usize,
    /// The settings each object's automatic supports were last placed with
    /// (`supports::placement_key`), so the panel can say when they no longer match.
    pub support_placed_with: AHashMap<u64, [f32; 8]>,
    pub toasts: Vec<Toast>,
    /// File dialogs asked for and not answered yet.
    pub dialogs: craft_dialogs::Dialogs<dialogs::Pick>,
    pub settings_filter: String,
    pub advanced: bool,
    pub settings_tab: usize,
    pub show_printer: bool,
    /// What the last profile import could not carry over, shown until closed.
    pub import_notes: Option<Vec<String>>,
    /// The small window about one of the person's own support strengths.
    /// What a click with the support tool places, the first end of one that needs two, and
    /// what the pointer is on while placing such a one.
    pub support_kind: joins::SupportKind,
    pub join_from: Option<joins::JoinEnd>,
    pub join_hover: Option<joins::JoinEnd>,
    pub strength_ask: Option<strengths::StrengthAsk>,
    /// The name of the own strength chosen last, still meant after a setting of it changed.
    pub strength_used: Option<String>,
    pub show_material: bool,
    /// The resin list also shows resins tested on other printers.
    pub resins_for_all_printers: bool,
    /// The window where presets are shown or hidden in the lists.
    pub show_lists: bool,
    /// The window that adds a printer from an installed slicer's profiles.
    pub show_library: bool,
    /// The range dialog of a calibration print, while it is open.
    pub cal_setup: Option<crate::shapes::CalSetup>,
    pub library: library::LibraryPicker,
    /// The installed plugins (`crate::plugins`).
    pub plugins: crate::plugins::PluginSet,
    /// The Manage plugins window is open.
    pub show_plugins: bool,
    /// Plugins waiting for the person to agree to their permissions before they are installed.
    pub pending_installs: Vec<plugins::PendingInstall>,
    /// What each plugin card that fills itself shows now.
    pub plugin_cards: plugins::CardStates,
    pub plugin_icons: plugins::IconCache,
    /// The plugin tool that is on, while `tool` is `Tool::Plugin`.
    pub plugin_tool: Option<(Arc<crate::plugins::Plugin>, crate::plugins::manifest::PlateTool)>,
    /// What plugins draw on the plate, by plugin id.
    pub plugin_shapes: std::collections::BTreeMap<String, plugins::PluginShapes>,
    /// While a plugin tool drags: when the last `move` went out.
    pub plugin_drag: Option<f64>,
    /// What the plate tool that is on asked to keep (`state` in its answers).
    pub plugin_tool_state: serde_json::Value,
    /// The support plugin's supports shown on the plate before slicing.
    pub support_preview: plugins::SupportPreview,
    /// A model plugin asking for its values, and the values each one ran with last.
    pub model_run: Option<plugins::ModelRun>,
    pub plugin_values: std::collections::HashMap<String, serde_json::Map<String, serde_json::Value>>,
    /// Help › About was asked for, or is open.
    pub show_about: bool,
    pub about: about::About,
    /// New releases: the check, its dialogs and the update (`updates.rs`).
    pub updates: updates::Updates,
    pub show_shortcuts: bool,
    pub show_note: bool,
    pub show_send: bool,
    /// Printers found on the network for the send dialog; `None` until the person looks.
    pub found_printers: Option<Vec<crate::network::Found>>,
    /// Options of the model tools in the MODEL section.
    pub shape: ShapeTools,
    pub project_path: Option<PathBuf>,
    pub resin_format: crate::resin::export::ResinFormat,
    /// A plugin's file format chosen instead of `resin_format`, by the plugin's id.
    pub resin_plugin_format: Option<String>,
    pub last_export_gcode: Option<PathBuf>,

    pub screenshot: Option<PathBuf>,
    pub frames: u32,
    /// What the craft-ui runtime is told before each frame (`craft.rs`).
    craft: craft::Runtime,
    /// Menu entries chosen last frame, run at the start of this one.
    menu_fired: Vec<craft_menu::CommandRef>,
    /// A key bound to Delete was pressed this frame, as the window reported it before the
    /// craft-ui runtime routed the keys. `handle_keys` deletes on it when the key didn't reach
    /// it the usual way, which happened on Windows (#128).
    delete_pressed: bool,
    /// The field or button that held the keyboard in the last frame, and whether something was
    /// typed into it since: only then is Ctrl+Z its own.
    typed_in: (Option<egui::Id>, bool),
    /// The plate view's id in the last frame, the window's document canvas.
    plate_view: Option<egui::Id>,
    /// The control server, when `HYBRIDSLICER_CONTROL_PORT` asks for one (craft-automation).
    control: Option<control::Control>,
    pub screenshot_sent: bool,
    pub auto_slice: bool,
    pub frame_times: [f32; 30],
    pub frame_index: usize,
    pub last_frame: f64,
}

/// Choices from the command line, mostly for automated checks.
#[derive(Default, Clone)]
pub struct StartOptions {
    pub screenshot: Option<PathBuf>,
    /// A plugin to use for this run without installing it (`--plugin-run`), and its values.
    pub plugin_run: Option<PathBuf>,
    pub plugin_params: serde_json::Map<String, serde_json::Value>,
    pub resin: bool,
    pub slice: bool,
    pub auto_supports: bool,
    pub files: Vec<PathBuf>,
    pub empty: bool,
    pub zoom: f32,
    pub export: Option<PathBuf>,
    pub hollow: bool,
    pub show_cut: bool,
    pub printer: Option<String>,
    // The rest set up the window for pictures in the manual.
    pub tool: Option<String>,
    pub tab: Option<usize>,
    pub find: Option<String>,
    /// Cards of the side panels to fold, by their saved names.
    pub fold: Vec<String>,
    pub window: Option<String>,
    pub scheme: Option<String>,
    pub demo_paint: bool,
    pub demo_mixes: bool,
    /// Start without the saved preferences, the last session, the saved chat and the update check (tests).
    pub no_session: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: StartOptions) -> Self {
        Self::build(&cc.egui_ctx, cc.wgpu_render_state.as_ref(), opts)
    }

    /// The window's state, without a window for tests (`render` is then `None`: no graphics card).
    pub fn build(egui_ctx: &egui::Context, render: Option<&eframe::egui_wgpu::RenderState>, opts: StartOptions) -> Self {
        // Tests start from the defaults and leave the language alone: not the person's own
        // choices, and not a language other tests running at the same time don't expect.
        let prefs = if opts.no_session { crate::prefs::Prefs::default() } else { crate::prefs::Prefs::load() };
        if !opts.no_session {
            prefs.apply(egui_ctx);
        }
        let agent_chat = (!opts.no_session).then(|| crate::profiles::config_dir().join("agent"));
        let cat = Catalogue::load();
        let fdm_printer = cat.fdm_printers.first().cloned().unwrap_or_default();
        let fdm_process = cat
            .fdm_processes
            .iter()
            .find(|p| p.name == "0.20 mm Balanced")
            .or(cat.fdm_processes.first())
            .cloned()
            .unwrap_or_default();
        let filaments = vec![cat.filaments.first().cloned().unwrap_or_default()];
        let resin_printer = cat.resin_printers.first().cloned().unwrap_or_default();
        let resin_process = cat
            .resin_processes
            .iter()
            .find(|p| p.name == "0.05 mm Standard")
            .or(cat.resin_processes.first())
            .cloned()
            .unwrap_or_default();
        let resin_mat = cat.resins.first().cloned().unwrap_or_default();

        let mut viewport = None;
        let mut raster = None;
        let mut gpu_label = "No graphics card found".to_string();
        if let Some(rs) = render {
            viewport = Some(Viewport3d::new(&rs.device, &rs.queue));
            raster = Some(GpuRaster::new(&rs.adapter, &rs.device, &rs.queue));
            let info = rs.adapter.get_info();
            gpu_label = format!("{} ({:?})", info.name, info.backend);
        }

        let mut feature_on = [true; Feature::COUNT];
        feature_on[Feature::Travel as usize] = false;

        let mut app = Self {
            cat,
            mode: if opts.resin { Mode::Resin } else { Mode::Filament },
            stage: Stage::Prepare,
            fdm_process_base: fdm_process.clone(),
            fdm_printer,
            fdm_process,
            filaments,
            resin_process_base: resin_process.clone(),
            resin_printer,
            resin_process,
            resin_mat,
            plates: vec![Plate::default()],
            active: 0,
            selection: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            camera: Camera {
                target: Vec3::new(110.0, 110.0, 20.0),
                yaw: 0.6,
                pitch: 0.55,
                dist: 420.0,
                aspect: 1.5,
            },
            tool: Tool::Move,
            drag: None,
            cut_axis: 2,
            cut_at: 10.0,
            cut_flat: true,
            cut_place: true,
            array: (2, 2, 5.0),
            keys: crate::keys::Keymap::load(),
            capturing: None,
            key_notice: String::new(),
            agent: agent::AgentState::new(&prefs.agent, agent_chat),
            keeps_session: !opts.no_session,
            preferences: None,
            prefs,
            measure: Vec::new(),
            show_overhang: false,
            lock_scale: true,
            arrange_gap: [5.0, 5.0],
            hover_point: None,
            paint_slot: 1,
            paint_mode: PaintMode::Brush,
            paint_kind: PaintKind::Filament,
            mixes: Vec::new(),
            paint_mix: None,
            mix_edit: Default::default(),
            paint_radius: 3.0,
            paint_angle: 30.0,
            painting: false,
            marquee: None,
            last_dab: None,
            drag_plane_z: 0.0,
            framed: false,
            layout: dock::DockLayout::default(),
            fit_layer_view: true,
            was_split: false,
            zoom_on_start: opts.zoom,
            export_to: opts.export.clone(),
            pending_hollow: opts.hollow,
            section_z: None,
            viewport,
            raster,
            gpu_label,
            job: None,
            job_error: None,
            fdm_result: None,
            fdm_fingerprint: 0,
            resin_result: None,
            resin_job: None,
            resin_fingerprint: 0,
            toolpath_ready: false,
            seg_colors_dirty: false,
            gpu_segs: Vec::new(),
            layer_high: 0,
            layer_low: 0,
            layer_gcode_text: String::new(),
            move_end: 1.0,
            scheme: ColorScheme::Feature,
            feature_on,
            playing: false,
            resin_layer: 0,
            layer_texture: None,
            layer_tex_key: (usize::MAX, [0, 0], [0, 0, 0]),
            layer_zoom: 1.0,
            layer_pan: egui::Vec2::ZERO,
            supports: AHashMap::new(),
            islands: AHashMap::new(),
            island_jobs: AHashMap::new(),
            show_islands: true,
            show_specks: false,
            island_ignored: Vec::new(),
            island_pick: None,
            island_pos: 0,
            support_placed_with: AHashMap::new(),
            toasts: Vec::new(),
            dialogs: {
                let ctx = egui_ctx.clone();
                craft_dialogs::Dialogs::new(craft_dialogs::Wake::new(move || ctx.request_repaint()))
            },
            settings_filter: String::new(),
            advanced: false,
            settings_tab: 0,
            show_printer: false,
            import_notes: None,
            support_kind: Default::default(),
            join_from: None,
            join_hover: None,
            strength_ask: None,
            strength_used: None,
            show_material: false,
            resins_for_all_printers: false,
            show_lists: false,
            show_library: false,
            cal_setup: None,
            library: Default::default(),
            plugins: crate::plugins::PluginSet::installed(),
            show_plugins: false,
            pending_installs: Vec::new(),
            plugin_cards: Default::default(),
            plugin_icons: Default::default(),
            plugin_tool: None,
            plugin_shapes: Default::default(),
            plugin_drag: None,
            plugin_tool_state: serde_json::Value::Null,
            support_preview: Default::default(),
            model_run: None,
            plugin_values: Default::default(),
            show_about: false,
            about: Default::default(),
            updates: updates::Updates::default(),
            show_shortcuts: false,
            show_note: false,
            show_send: false,
            found_printers: None,
            shape: ShapeTools::default(),
            project_path: None,
            resin_format: crate::resin::export::ResinFormat::Sl1,
            resin_plugin_format: None,
            last_export_gcode: None,
            screenshot: opts.screenshot.clone(),
            frames: 0,
            craft: craft::Runtime::default(),
            menu_fired: Vec::new(),
            delete_pressed: false,
            typed_in: (None, false),
            plate_view: None,
            control: if opts.no_session { None } else { control::Control::start(egui_ctx) },
            screenshot_sent: false,
            auto_slice: opts.slice,
            frame_times: [0.016; 30],
            frame_index: 0,
            last_frame: 0.0,
        };

        // Pick up where the last session left off.
        // An automated run says what it wants, so an old session mustn't change it.
        let automated = opts.screenshot.is_some()
            || opts.slice
            || opts.export.is_some()
            || opts.hollow
            || opts.auto_supports
            || opts.printer.is_some()
            || opts.tool.is_some()
            || opts.window.is_some()
            || opts.no_session;
        if !automated {
            app.load_session();
            // A quiet look for a newer release (when the setting allows it); says something only
            // if there is one. A development build, a picture or a scripted run never asks GitHub
            // by itself; Help › Check for updates… still does.
            let automatic = !cfg!(debug_assertions) && app.control.is_none() && std::env::var_os("HYBRIDSLICER_NO_UPDATE_CHECK").is_none();
            app.updates = updates::Updates::new(automatic);
        }

        if let Some(name) = &opts.printer {
            let want = name.to_lowercase();
            if let Some(p) = app.cat.fdm_printers.iter().find(|p| p.name.to_lowercase().contains(&want)) {
                app.fdm_printer = p.clone();
            } else if let Some(p) = app.cat.resin_printers.iter().find(|p| p.name.to_lowercase().contains(&want)) {
                app.resin_printer = p.clone();
            } else {
                eprintln!("No printer named like {name}; using the default.");
            }
        }

        // Load what was asked for, or give new users something to try.
        if opts.files.is_empty() {
            if !opts.empty {
                let mut o = PlateObject::new("Starter bear", crate::shapes::starter_bear(0.5));
                o.drop_to_plate(0.0);
                app.plate_mut().objects.push(o);
                app.place_new_objects();
                let id = app.plate().objects[0].id;
                app.selection = vec![id];
            }
        } else if let Some(proj) = opts.files.iter().find(|f| crate::project::is_project(f)) {
            // A saved project given on the command line opens as a project.
            app.load_project_from(egui_ctx, proj.clone());
        } else {
            app.import_files_now(&opts.files);
        }
        if opts.auto_supports {
            if opts.resin {
                app.auto_support_all();
            } else {
                app.fdm_process.support = SupportKind::Tree;
            }
        }
        app.apply_picture_options(&opts);
        if let Some(file) = &opts.plugin_run {
            match crate::plugins::Plugin::from_file(file) {
                // A file format is used by the name given to --export.
                Ok(p) if p.manifest.kind == crate::plugins::manifest::Kind::Exporter => {
                    app.plugins.add_for_this_run(p);
                }
                Ok(p) if matches!(p.manifest.kind, crate::plugins::manifest::Kind::Generator | crate::plugins::manifest::Kind::MeshTool) => {
                    if let Err(e) = app.run_model_plugin_now(egui_ctx, p, &opts.plugin_params) {
                        eprintln!("{e}");
                        crate::exit(2);
                    }
                }
                // A support plugin becomes the support type.
                Ok(p) if p.manifest.kind == crate::plugins::manifest::Kind::Support => {
                    let p = app.plugins.add_for_this_run(p);
                    let u = crate::profiles::PluginUse { enabled: false, params: opts.plugin_params.clone() };
                    app.fdm_process.support = SupportKind::Plugin;
                    app.fdm_process.support_plugin = p.id().to_string();
                    app.fdm_process.plugins.insert(p.id().to_string(), u);
                }
                Ok(p) => {
                    let p = app.plugins.add_for_this_run(p);
                    let u = crate::profiles::PluginUse { enabled: true, params: opts.plugin_params.clone() };
                    let id = p.id().to_string();
                    if opts.resin {
                        app.resin_process.plugins.insert(id, u);
                    } else {
                        app.fdm_process.plugins.insert(id, u);
                    }
                }
                Err(e) => {
                    eprintln!("{}: {e}", file.display());
                    crate::exit(2);
                }
            }
        }
        if opts.show_cut {
            let top = world_bounds_of(&app.plate().objects).map(|(_, b)| b.z).unwrap_or(10.0);
            app.section_z = Some(top * 0.5);
        }
        app.frame_all();
        app
    }

    /// Settings used to set the window up for the pictures in the manual.
    fn apply_picture_options(&mut self, opts: &StartOptions) {
        if let Some(t) = &opts.tool {
            self.tool = match t.as_str() {
                "rotate" => Tool::Rotate,
                "scale" => Tool::Scale,
                "lay-flat" => Tool::LayFlat,
                "cut" => Tool::Cut,
                "support-point" => Tool::SupportPoint,
                "drain-hole" => Tool::DrainHole,
                "measure" => Tool::Measure,
                "paint" => Tool::Paint,
                _ => Tool::Move,
            };
        }
        if let Some(t) = opts.tab {
            self.settings_tab = t;
        }
        if let Some(f) = &opts.find {
            self.settings_filter = f.clone();
        }
        if !opts.fold.is_empty() {
            self.layout.fold(&opts.fold);
        }
        if let Some(s) = &opts.scheme {
            if let Some(c) = ColorScheme::ALL.iter().find(|c| c.label().to_lowercase() == s.to_lowercase()) {
                self.scheme = *c;
            }
        }
        if opts.demo_mixes {
            // The panel fills the filament slots later; make them now to see every pair.
            let slots = (self.fdm_printer.extruders as usize).clamp(2, 4);
            while self.filaments.len() < slots {
                let next = self.cat.filaments.get(self.filaments.len() % self.cat.filaments.len().max(1)).cloned().unwrap_or_default();
                self.filaments.push(next);
            }
            self.mixes = crate::mixing::auto_pairs(slots);
        }
        if opts.demo_paint {
            // The front of the model in the second filament, or in the first mix when there is one.
            let value = if self.mixes.is_empty() { 2 } else { crate::mixing::paint_value(0) };
            if let Some(o) = self.plates[self.active].objects.first_mut() {
                let paint: Vec<u8> = (0..o.mesh.t.len()).map(|i| if o.mesh.tri_normal(i).y < -0.5 { value } else { 0 }).collect();
                o.paint = Some(Arc::new(paint));
                o.refresh_paint();
            }
        }
        if let Some(what) = opts.window.as_deref() {
            self.open_window(what);
        }
    }

    /// Opens a window by name, as `--window` (and the control server's `ui.open`) asks for:
    /// printer, material, send, note, lists, library, update (a check for updates), update-prompt
    /// (the prompt for a made-up release), mixes, about, shortcuts, preferences (or one of its
    /// pages: `preferences:agent`) or agent (the agent panel). False for an unknown name.
    pub fn open_window(&mut self, what: &str) -> bool {
        match what {
            "printer" => self.show_printer = true,
            "material" => self.show_material = true,
            "send" => self.show_send = true,
            "note" => self.show_note = true,
            "lists" => self.show_lists = true,
            "library" => self.show_library = true,
            "about" => self.show_about = true,
            "preferences" => self.open_preferences(None),
            page if page.starts_with("preferences:") => self.open_preferences(page.strip_prefix("preferences:")),
            "agent" => self.prefs.agent.shown = true,
            "plugins" => self.show_plugins = true,
            "shortcuts" => self.show_shortcuts = true,
            "update" => self.updates.check_now(),
            // The prompt for a made-up newer release, for pictures of it.
            "update-prompt" => self.updates.preview("99.0.0"),
            "mixes" => self.open_mix_editor(None),
            _ => return false,
        }
        true
    }

    /// File › Preferences…, on `page` (appearance, language, updates or agent) when given.
    pub fn open_preferences(&mut self, page: Option<&str>) {
        let w = preferences::PrefsWindow::new(&self.prefs);
        self.preferences = Some(match page {
            Some(p) => w.at(p),
            None => w,
        });
    }

    /// One pass of the Preferences window while it is open; saved choices take effect at once.
    fn preferences_window(&mut self, ui: &mut egui::Ui) {
        let Some(mut w) = self.preferences.take() else { return };
        let (saved, closed) = w.show(ui, self.screenshot.is_some());
        if let Some(mut prefs) = saved {
            // Whether the agent panel shows is the View menu's, not the window's.
            prefs.agent.shown = self.prefs.agent.shown;
            self.prefs = prefs;
            self.prefs.apply(ui.ctx());
            self.agent.follow(&self.prefs.agent);
        }
        if !closed {
            self.preferences = Some(w);
        }
    }

    pub fn plate(&self) -> &Plate {
        &self.plates[self.active]
    }
    pub fn plate_mut(&mut self) -> &mut Plate {
        &mut self.plates[self.active]
    }
    pub fn resin(&self) -> bool {
        self.mode == Mode::Resin
    }
    pub fn accent(&self) -> egui::Color32 {
        theme::accent(self.resin())
    }
    /// Plate width and depth for the current printer type.
    pub fn bed(&self) -> (f32, f32) {
        if self.resin() {
            (self.resin_printer.size_x, self.resin_printer.size_y)
        } else {
            (self.fdm_printer.bed_x, self.fdm_printer.bed_y)
        }
    }
    /// Parts of the bed nothing may sit on.
    /// The space between models that arranging leaves for the current mode, in mm.
    pub fn arrange_gap(&self) -> f32 {
        self.arrange_gap[usize::from(self.resin())].max(0.0)
    }

    pub fn exclude_areas(&self) -> Vec<[f32; 4]> {
        if self.resin() { Vec::new() } else { self.fdm_printer.exclude_areas.clone() }
    }
    pub fn build_height(&self) -> f32 {
        if self.resin() {
            self.resin_printer.height
        } else {
            self.fdm_printer.height
        }
    }

    pub fn toast(&mut self, ctx: &egui::Context, kind: ToastKind, text: impl Into<String>) {
        let now = ctx.input(|i| i.time);
        let text = text.into();
        let text = crate::i18n::tr(&text).to_string();
        let seconds = match kind {
            ToastKind::Bad => 10.0,
            ToastKind::Warn => 7.0,
            _ => 4.0,
        };
        self.toasts.push(Toast { text, kind, until: now + seconds });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    /// Start something slow on a background thread. A crash inside it comes
    /// back as an error message rather than taking the program down.
    pub fn spawn_job<F>(&mut self, label: &str, work: F)
    where
        F: FnOnce(&Progress) -> Result<JobOutcome, String> + Send + 'static,
    {
        if self.job.is_some() {
            return;
        }
        let progress = Progress::default();
        progress.set(0.0, label);
        let (tx, rx) = channel();
        self.job_error = None;
        let p = progress.clone();
        let spawned = std::thread::Builder::new().name("slice-job".into()).spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&p)));
            let message = match outcome {
                Ok(r) => r,
                Err(e) => {
                    let detail = e
                        .downcast_ref::<String>()
                        .map(|s| s.as_str())
                        .or_else(|| e.downcast_ref::<&str>().copied())
                        .unwrap_or("unknown problem");
                    Err(format!("Something went wrong while working on this: {detail}"))
                }
            };
            let _ = tx.send(message);
        });
        match spawned {
            Ok(_) => {
                self.job = Some(RunningJob {
                    progress,
                    rx,
                    cancelled: false,
                });
            }
            Err(e) => {
                self.toasts.push(Toast {
                    text: format!("Couldn't start the job: {e}"),
                    kind: ToastKind::Bad,
                    until: f64::MAX,
                });
            }
        }
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let Ok(result) = job.rx.try_recv() else {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
            return;
        };
        let was_cancelled = job.cancelled;
        self.job = None;
        match result {
            Ok(outcome) => self.finish_job(ctx, outcome),
            Err(e) if was_cancelled || e == "Cancelled" => {
                self.job_error = Some(e);
                self.toast(ctx, ToastKind::Info, crate::i18n::tr("Cancelled"));
            }
            Err(e) => {
                self.job_error = Some(e.clone());
                self.toast(ctx, ToastKind::Bad, e);
            }
        }
    }

    fn finish_job(&mut self, ctx: &egui::Context, outcome: JobOutcome) {
        match outcome {
            JobOutcome::Fdm(res, fingerprint) => {
                for w in &res.warnings {
                    self.toast(ctx, ToastKind::Warn, w.clone());
                }
                self.layer_high = res.layers.len().saturating_sub(1);
                self.layer_low = 0;
                self.move_end = 1.0;
                self.toolpath_ready = false;
                self.gpu_segs.clear();
                self.fdm_fingerprint = fingerprint;
                self.fdm_result = Some(res);
                self.stage = Stage::Preview;
                self.save_session();
                self.seg_colors_dirty = true;
            }
            JobOutcome::Resin(res, job, fingerprint) => {
                for w in &res.warnings {
                    self.toast(ctx, ToastKind::Warn, w.clone());
                }
                self.resin_layer = res.layers.len() / 2;
                self.resin_fingerprint = fingerprint;
                self.resin_result = Some(res);
                self.resin_job = Some(job);
                self.layer_tex_key.0 = usize::MAX;
                self.fit_layer_view = true;
                self.stage = Stage::Preview;
                self.save_session();
            }
            JobOutcome::Hollow { object, cavity, opening, scale } => {
                self.push_undo();
                let open = opening.is_some();
                if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == object) {
                    o.cavity = Some(cavity);
                    o.opening = opening;
                    o.cavity_id = next_id();
                    o.cavity_scale = scale;
                }
                if open {
                    self.toast(ctx, ToastKind::Good, crate::i18n::tr("Model hollowed and left open on one face."));
                } else {
                    self.toast(ctx, ToastKind::Good, crate::i18n::tr("Model hollowed. Add a drain hole so resin can get out."));
                }
            }
            JobOutcome::Saved(message) => self.toast(ctx, ToastKind::Good, message),
            JobOutcome::Found(found) => {
                if found.is_empty() {
                    self.toast(ctx, ToastKind::Info, crate::i18n::tr("No printers answered. Type the address instead."));
                }
                self.found_printers = Some(found);
            }
            JobOutcome::Remeshed { object, mesh, note } => {
                self.push_undo();
                if let Some(o) = self.plate_mut().objects.iter_mut().find(|o| o.id == object) {
                    o.report = mesh.report();
                    o.mesh = Arc::new(mesh);
                    o.mesh_id = next_id();
                    // The triangles are new, so painting no longer lines up.
                    o.clear_paint(crate::scene::Channel::Filament);
                    o.clear_paint(crate::scene::Channel::Marks);
                }
                self.toast(ctx, ToastKind::Good, note);
            }
            JobOutcome::Reshaped { replace, like, name, mesh, note } => {
                self.reshaped(replace, like, name, mesh);
                self.toast(ctx, ToastKind::Good, note);
            }
            JobOutcome::Imported(items, errors) => self.finish_import(ctx, items, errors),
        }
    }
}

impl eframe::App for App {
    /// Pictures for the docs are taken without a mouse pointer, so a hover
    /// tooltip under wherever the window opened doesn't end up in them.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // What the runtime gathered last frame (the menu entries chosen), and what it needs for
        // this one.
        let model = self.menu_bar(frame::fullscreen(ctx));
        let accent = self.accent();
        let mut fired = Vec::new();
        craft_ui::shell::embed::before_input(ctx, |output| {
            fired = craft::Runtime::fired(&output);
            self.craft.frame_input(model, accent)
        });
        self.menu_fired.extend(fired);
        self.delete_pressed = actions::delete_pressed(&self.keys, &raw_input.events);
        if self.screenshot.is_some() {
            raw_input.events.retain(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. }));
            raw_input.events.push(egui::Event::PointerGone);
        }
    }

    fn on_exit(&mut self) {
        self.save_session();
        placement::save();
        // An update that is ready installs once the window has gone.
        self.updates.exit();
    }

    /// Closing the window goes through the runtime's close path (craft-ui), which quits the
    /// way the system expects (on macOS through the application, which otherwise can crash
    /// while the window goes away). The session is still saved in `on_exit`.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.run_control(ctx);
        craft_ui::shell::embed::logic(ctx, || craft_ui::shell::embed::CloseDecision::Close);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        craft_ui::shell::embed::before_ui(ui.ctx(), frame);
        let ctx = ui.ctx().clone();
        for command in std::mem::take(&mut self.menu_fired) {
            self.run_menu(&ctx, &command);
        }
        // An Escape that no field or menu took reaches the window as a cancel (craft-ui): it
        // stops waiting for a new key in the shortcut list.
        // Escape leaves a plugin's tool, and the plugin hears that its tool is off.
        if self.tool == Tool::Plugin && self.capturing.is_none() {
            let mut cancelled = false;
            craft_ui::runtime::keys::with_window_intents(&ctx, false, |intents| {
                cancelled = intents.take(craft_ui::runtime::keys::Intent::Cancel);
                cancelled
            });
            if cancelled {
                self.tool = Tool::Move;
            }
        }
        // It also drops a brace or bridge whose second end is still awaited.
        if self.join_from.is_some() && self.capturing.is_none() {
            craft_ui::runtime::keys::with_window_intents(&ctx, false, |intents| {
                let cancelled = intents.take(craft_ui::runtime::keys::Intent::Cancel);
                if cancelled {
                    self.join_from = None;
                }
                cancelled
            });
        }
        self.follow_plugin_tool(&ctx);
        self.follow_support_preview(&ctx);
        if self.capturing.is_some() {
            let mut cancelled = false;
            craft_ui::runtime::keys::with_window_intents(&ctx, false, |intents| {
                cancelled = intents.take(craft_ui::runtime::keys::Intent::Cancel);
                cancelled
            });
            if cancelled {
                self.capturing = None;
                self.key_notice.clear();
            }
        }
        let now = ctx.input(|i| i.time);
        self.frame_times[self.frame_index % 30] = (now - self.last_frame) as f32;
        self.frame_index += 1;
        self.last_frame = now;
        self.frames += 1;

        theme::follow_system(&ctx);
        theme::follow_mode(&ctx, self.resin());
        self.poll_job(&ctx);
        self.serve_agent(&ctx);
        self.take_dialog_answers(&ctx);
        self.handle_keys(&ctx);
        self.handle_dropped_files(&ctx);
        self.toasts.retain(|t| t.until > now);

        // Startup requests from the command line, one at a time.
        if self.frames >= 3 && self.job.is_none() {
            if self.pending_hollow {
                self.pending_hollow = false;
                if let Some(id) = self.plate().objects.first().map(|o| o.id) {
                    self.selection = vec![id];
                    self.start_hollow(&ctx);
                }
            } else if self.auto_slice {
                self.auto_slice = false;
                self.start_slice();
            } else if self.export_to.is_some() {
                self.run_cli_export(&ctx);
            }
        }
        self.drive_screenshot(&ctx);

        // The window is transparent so its corners can be round; fill the rest.
        if frame::rounded() {
            ui.painter().rect_filled(ctx.content_rect(), frame::window_corners(&ctx), theme::ui_bg());
        }
        self.window_title(&ctx);
        self.top_bar(ui);
        self.status_bar(ui);
        self.agent_panel(ui);
        self.dock_panels(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::ui_bg()))
            .show(ui, |ui| {
                self.central(ui, frame);
            });
        self.windows(ui);
        self.plugin_windows(ui);
        // Help › About, on its own dialog host like the updater's.
        self.about.show(ui, &mut self.show_about, &self.gpu_label);
        self.preferences_window(ui);
        // The updater's dialogs, over the window. An update waits while a slice or an export runs.
        match self.updates.show(ui, self.prefs.updates.check_at_start, self.job.is_none()) {
            Some(updates::Wish::OpenUrl(url)) => updates::open_in_browser(&url),
            Some(updates::Wish::Close) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            None => {}
        }
        self.draw_toasts(&ctx);
        frame::window_edges(&ctx);
        if self.screenshot.is_none() {
            placement::track(&ctx);
        }
        if let Some(control) = &mut self.control {
            control.after_ui(&ctx);
        }
        // Last, so a dialog asked for anywhere this frame shows now, over this window.
        self.dialogs.show_pending(Some(&*frame));
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if frame::rounded() {
            return [0.0; 4];
        }
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

impl App {
    /// Runs what scripts asked for through the control server.
    fn run_control(&mut self, ctx: &egui::Context) {
        let Some(mut control) = self.control.take() else { return };
        let wishes = control.run(ctx, self);
        self.control = Some(control);
        for wish in wishes {
            match wish {
                control::Wish::Menu(command) => self.menu_fired.push(command),
                control::Wish::Window(what) => {
                    if !self.open_window(&what) {
                        eprintln!("hybridslicer: no window called `{what}`");
                    }
                }
                control::Wish::Open(path) if crate::project::is_project(&path) => self.load_project_from(ctx, path),
                // A plugin is installed, as when its file is dropped on the window.
                control::Wish::Open(path) if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wasm")) || crate::plugins::package::is_package_file(&path) => {
                    self.install_plugins_from(ctx, &[path])
                }
                control::Wish::Open(path) => self.import_files(vec![path]),
            }
        }
    }

    fn drive_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else { return };
        // Wait for any requested slice to land before taking the picture.
        let settled = self.frames >= 120
            && self.job.is_none()
            && !self.auto_slice
            && !self.pending_hollow
            && self.export_to.is_none();
        ctx.request_repaint();
        if settled && !self.screenshot_sent {
            self.screenshot_sent = true;
            let ctx2 = ctx.clone();
            ctx.request_screenshot(move |image| {
                let [w, h] = image.size;
                let mut rgba = Vec::with_capacity(w * h * 4);
                for c in &image.pixels {
                    rgba.extend_from_slice(&c.to_srgba_unmultiplied());
                }
                let result = save_png(&path, w as u32, h as u32, &rgba);
                match result {
                    Ok(()) => println!("Saved window picture to {}", path.display()),
                    Err(e) => eprintln!("Couldn't save the window picture: {e}"),
                }
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx2.request_repaint();
            });
        }
    }
}

fn save_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
    }
    let bytes = crate::resin::export::encode_png(w, h, rgba, craft_png::Layout::Rgba)?;
    crate::save::write(path, &bytes)
}
