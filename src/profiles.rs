//! Every setting the slicers understand, plus the built-in starting profiles.
//! Custom profiles are stored as JSON in the user's settings folder.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Firmware {
    #[default]
    Marlin,
    Klipper,
    RepRap,
    /// Marlin 1.x, before input shaping, object labels and the M601 pause.
    MarlinLegacy,
    Repetier,
    Smoothie,
}

/// Settings that change for one model between two heights, e.g. a stronger
/// part of a tall bracket.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LayerRange {
    /// Heights above the plate in mm; the range covers layers from `from` up to `to`.
    pub from: f32,
    pub to: f32,
    pub walls: Option<u32>,
    /// Sparse infill density in percent.
    pub infill: Option<f32>,
    pub pattern: Option<InfillPattern>,
}

impl Default for LayerRange {
    fn default() -> Self {
        Self { from: 0.0, to: 10.0, walls: None, infill: None, pattern: None }
    }
}

/// What a part added to a model does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PartKind {
    /// Cut out of the model: nothing is printed where it is.
    #[default]
    Negative,
    /// Other walls, infill or pattern inside it.
    Modifier,
    /// No support where it is.
    SupportBlocker,
    /// Support where it is, even with supports off.
    SupportEnforcer,
}

impl PartKind {
    pub const ALL: [PartKind; 4] = [PartKind::Negative, PartKind::Modifier, PartKind::SupportBlocker, PartKind::SupportEnforcer];
    pub fn label(self) -> &'static str {
        match self {
            PartKind::Negative => "Cut-out",
            PartKind::Modifier => "Settings modifier",
            PartKind::SupportBlocker => "Support blocker",
            PartKind::SupportEnforcer => "Support enforcer",
        }
    }
}

/// The shape of an added part.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PartShape {
    #[default]
    Box,
    Cylinder,
    Sphere,
}

impl PartShape {
    pub const ALL: [PartShape; 3] = [PartShape::Box, PartShape::Cylinder, PartShape::Sphere];
    pub fn label(self) -> &'static str {
        match self {
            PartShape::Box => "Box",
            PartShape::Cylinder => "Cylinder",
            PartShape::Sphere => "Sphere",
        }
    }
}

/// A simple shape added to a model that cuts it, changes its settings inside, or blocks or
/// adds support. It sits in the model's own coordinates, so it moves, turns and scales with it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModifierPart {
    pub kind: PartKind,
    pub shape: PartShape,
    /// Middle of the shape, in the model's own coordinates (mm).
    pub centre: [f32; 3],
    /// Width, depth and height in mm.
    pub size: [f32; 3],
    /// For a settings modifier: wall loops of the islands inside it.
    pub walls: Option<u32>,
    /// For a settings modifier: sparse infill density in percent inside it.
    pub infill: Option<f32>,
    pub pattern: Option<InfillPattern>,
}

impl Default for ModifierPart {
    fn default() -> Self {
        Self { kind: PartKind::Negative, shape: PartShape::Box, centre: [0.0; 3], size: [10.0; 3], walls: None, infill: None, pattern: None }
    }
}

impl ModifierPart {
    /// The shape as a closed mesh, in the model's own coordinates.
    pub fn mesh(&self) -> crate::mesh::Mesh {
        use glam::Vec3;
        let size = Vec3::from(self.size).max(Vec3::splat(0.01));
        let centre = Vec3::from(self.centre);
        let unit = match self.shape {
            PartShape::Box => crate::mesh::make_box(Vec3::ONE).transformed(&glam::Mat4::from_translation(Vec3::splat(-0.5))),
            PartShape::Cylinder => crate::mesh::make_cylinder(0.5, 1.0, 48).transformed(&glam::Mat4::from_translation(Vec3::new(0.0, 0.0, -0.5))),
            PartShape::Sphere => crate::mesh::make_sphere(Vec3::ZERO, 0.5, 48, 24),
        };
        unit.transformed(&glam::Mat4::from_scale_rotation_translation(size, glam::Quat::IDENTITY, centre))
    }
}

/// What kind of print server a network printer runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HostKind {
    /// OctoPrint, or Moonraker (Klipper), which takes the same upload.
    #[default]
    OctoPrint,
    PrusaLink,
    /// Duet boards (RepRapFirmware) with their web interface.
    Duet,
    /// Creality's Klipper printers (K1, K2, Ender-3 V3): Moonraker on port 7125.
    Creality,
    /// Flashforge printers in LAN mode (Adventurer 5M, AD5X), with serial number and check code.
    Flashforge,
    /// Elegoo's resin printers on the network (Saturn and Mars with Wi-Fi).
    ElegooResin,
}

impl HostKind {
    pub const ALL: [HostKind; 6] = [HostKind::OctoPrint, HostKind::Creality, HostKind::PrusaLink, HostKind::Duet, HostKind::Flashforge, HostKind::ElegooResin];
    /// The ones a filament printer can be.
    pub const FDM: [HostKind; 5] = [HostKind::OctoPrint, HostKind::Creality, HostKind::PrusaLink, HostKind::Duet, HostKind::Flashforge];
    /// The ones a resin printer can be.
    pub const RESIN: [HostKind; 2] = [HostKind::ElegooResin, HostKind::PrusaLink];
    pub fn label(self) -> &'static str {
        match self {
            HostKind::OctoPrint => "OctoPrint / Moonraker",
            HostKind::PrusaLink => "PrusaLink",
            HostKind::Duet => "Duet",
            HostKind::Creality => "Creality (Klipper)",
            HostKind::Flashforge => "Flashforge",
            HostKind::ElegooResin => "Elegoo resin (Wi-Fi)",
        }
    }
}

/// How the nozzle lifts over a long travel move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ZHopType {
    /// Straight up, across, straight down.
    #[default]
    Normal,
    /// Rises along the way and comes down the same way, at a gentle angle.
    Slope,
    /// Rises in a small circle, which leaves no mark when the nozzle lifts.
    Spiral,
}

impl ZHopType {
    pub const ALL: [ZHopType; 3] = [ZHopType::Normal, ZHopType::Slope, ZHopType::Spiral];
    pub fn label(self) -> &'static str {
        match self {
            ZHopType::Normal => "Normal",
            ZHopType::Slope => "Slope",
            ZHopType::Spiral => "Spiral",
        }
    }
}

impl Firmware {
    pub const ALL: [Firmware; 6] = [Firmware::Marlin, Firmware::MarlinLegacy, Firmware::Klipper, Firmware::RepRap, Firmware::Repetier, Firmware::Smoothie];
    pub fn label(self) -> &'static str {
        match self {
            Firmware::Marlin => "Marlin",
            Firmware::Klipper => "Klipper",
            Firmware::RepRap => "RepRapFirmware",
            Firmware::MarlinLegacy => "Marlin 1.x (older)",
            Firmware::Repetier => "Repetier",
            Firmware::Smoothie => "Smoothieware",
        }
    }
}

impl Firmware {
    /// The command that pauses a print, for when the printer doesn't name its own.
    pub fn pause_command(self) -> &'static str {
        match self {
            Firmware::Marlin => "M601",
            Firmware::Klipper => "PAUSE",
            Firmware::RepRap => "M226",
            // Pause the print from the memory card.
            Firmware::MarlinLegacy | Firmware::Repetier | Firmware::Smoothie => "M25",
        }
    }

    /// The command that swaps filament partway through a print.
    pub fn filament_change_command(self) -> &'static str {
        "M600"
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct FdmPrinter {
    pub name: String,
    pub bed_x: f32,
    pub bed_y: f32,
    pub height: f32,
    pub origin_center: bool,
    pub round_bed: bool,
    /// Parts of the bed nothing may sit on (a clip, a wiper), as x, y, width, depth in mm.
    pub exclude_areas: Vec<[f32; 4]>,
    pub nozzle: f32,
    pub extruders: u32,
    /// Nozzle size of each tool when they differ; empty means all use `nozzle`.
    pub tool_nozzles: Vec<f32>,
    pub firmware: Firmware,
    pub max_speed: f32,
    pub max_accel: f32,
    pub corner_speed: f32,
    /// Send the limits to the printer at the start of the print. Z and extruder
    /// limits of zero are left to the printer.
    pub emit_limits: bool,
    pub max_speed_z: f32,
    pub max_accel_z: f32,
    pub max_speed_e: f32,
    pub max_accel_e: f32,
    pub retract_length: f32,
    pub retract_speed: f32,
    pub deretract_speed: f32,
    pub z_hop: f32,
    pub z_hop_type: ZHopType,
    /// Angle of the ramps for a slope lift, in degrees.
    pub z_hop_slope_angle: f32,
    /// Only lift above this height, and below the other one (zero means no limit).
    pub z_hop_above: f32,
    pub z_hop_below: f32,
    /// Always retract when moving up to the next layer, however short the move.
    pub retract_layer_change: bool,
    pub wipe_on_retract: f32,
    pub relative_e: bool,
    pub arc_fitting: bool,
    /// Input shaper frequencies in Hz; zero leaves the printer's own setting.
    pub shaper_freq_x: f32,
    pub shaper_freq_y: f32,
    /// Mark each object in the G-code so the printer can skip a failed one.
    pub label_objects: bool,
    /// Pictures of the plate for the printer's screen: sizes and formats, for example
    /// `48x48/PNG, 300x300/PNG`. Formats PNG, JPG, QOI and BTT_TFT; empty writes none.
    pub thumbnails: String,
    pub start_gcode: String,
    pub end_gcode: String,
    pub tool_change_gcode: String,
    /// Sent at a pause or filament change the user adds at a layer. Empty uses
    /// the usual command for the firmware.
    pub pause_gcode: String,
    pub filament_change_gcode: String,
    /// Sent at every layer change, before the nozzle moves up, and after it has. They can
    /// use {layer_num} (counting from 1) and {layer_z}.
    pub before_layer_gcode: String,
    pub layer_gcode: String,
    /// Probe the bed only where the print goes: a lone `G29` or `BED_MESH_CALIBRATE` in
    /// the start script gets the printed area added.
    pub adaptive_mesh: bool,
    /// The name offered when saving, with {name}, {print_time}, {filament_type},
    /// {layer_height}, {nozzle} and {printer}. Empty uses the first model's name.
    pub file_name: String,
    /// Save binary G-code (`.bgcode`), as Prusa's newer printers read it.
    pub binary_gcode: bool,
    /// Address of a network printer ("http://192.168.1.50"), Moonraker or OctoPrint.
    pub host: String,
    pub host_kind: HostKind,
    pub host_key: String,
}

impl Default for FdmPrinter {
    fn default() -> Self {
        Self {
            name: "Custom printer".into(),
            bed_x: 220.0,
            bed_y: 220.0,
            height: 250.0,
            origin_center: false,
            round_bed: false,
            exclude_areas: Vec::new(),
            nozzle: 0.4,
            extruders: 1,
            tool_nozzles: Vec::new(),
            firmware: Firmware::Marlin,
            max_speed: 300.0,
            max_accel: 3000.0,
            corner_speed: 9.0,
            emit_limits: false,
            max_speed_z: 0.0,
            max_accel_z: 0.0,
            max_speed_e: 0.0,
            max_accel_e: 0.0,
            retract_length: 0.8,
            retract_speed: 40.0,
            deretract_speed: 30.0,
            z_hop: 0.2,
            z_hop_type: ZHopType::Normal,
            z_hop_slope_angle: 10.0,
            z_hop_above: 0.0,
            z_hop_below: 0.0,
            retract_layer_change: false,
            wipe_on_retract: 0.0,
            relative_e: true,
            arc_fitting: false,
            shaper_freq_x: 0.0,
            shaper_freq_y: 0.0,
            label_objects: false,
            thumbnails: "220x124/PNG".into(),
            start_gcode: DEFAULT_START.into(),
            end_gcode: DEFAULT_END.into(),
            tool_change_gcode: String::new(),
            pause_gcode: String::new(),
            filament_change_gcode: String::new(),
            before_layer_gcode: String::new(),
            layer_gcode: String::new(),
            adaptive_mesh: false,
            file_name: String::new(),
            binary_gcode: false,
            host: String::new(),
            host_kind: HostKind::OctoPrint,
            host_key: String::new(),
        }
    }
}

impl FdmPrinter {
    /// The nozzle fitted to a tool.
    pub fn nozzle_for(&self, tool: usize) -> f32 {
        self.tool_nozzles
            .get(tool)
            .copied()
            .filter(|n| *n > 0.0)
            .unwrap_or(self.nozzle)
    }

    /// How much wider than the print settings' lines this tool's lines are.
    /// Print settings are written for the printer's main nozzle.
    pub fn width_scale(&self, tool: usize) -> f64 {
        (self.nozzle_for(tool) / self.nozzle.max(0.05)) as f64
    }

    /// True when the tools don't all share one nozzle size.
    pub fn mixed_nozzles(&self) -> bool {
        let n = self.extruders.max(1) as usize;
        (1..n).any(|t| (self.nozzle_for(t) - self.nozzle_for(0)).abs() > 1e-4)
    }
}

pub const DEFAULT_START: &str = "G90 ; absolute positions\nM82 ; absolute extruder for the prime line\nM140 S{bed_temp}\nM104 S{nozzle_temp}\nG28 ; home all axes\nM190 S{bed_temp}\nM109 S{nozzle_temp}\nG92 E0\nG1 Z0.3 F600\nG1 X5 Y5 F6000\nG1 X100 E12 F1200 ; prime line\nG92 E0\nG1 Z0.6 F600";
/// Snapmaker U1 start and end scripts, taken from OrcaSlicer's profile for this
/// printer. They call the U1's own Klipper macros.
pub const U1_START: &str = "SET_PRINT_AUTO_BED_LEVELING ENABLE=1
SET_TIME_LAPSE_CAMERA ENABLE=1
PRINT_START
DEFECT_DETECTION_START
TIMELAPSE_START
M140 S{bed_temp}
M104 T0 S140
M204 S10000
G28 X Y
DEFECT_DETECT_NOODLE_FIRST
T0
G90
DEFECT_DETECTION_DETECT_BED
SM_PRINT_CHECK_SWITCH_EXTRUDER
; Load, check and prime every tool
SM_PRINT_EXTRUDER_PREHEAT EXTRUDER=1 TEMP=140
SM_PRINT_AUTO_FEED EXTRUDER=0
SM_PRINT_FLOW_CALIBRATE EXTRUDER=0
SM_PRINT_EXTRUDER_PREHEAT EXTRUDER=2 TEMP=140
SM_PRINT_AUTO_FEED EXTRUDER=1
SM_PRINT_FLOW_CALIBRATE EXTRUDER=1
SM_PRINT_EXTRUDER_PREHEAT EXTRUDER=3 TEMP=140
SM_PRINT_AUTO_FEED EXTRUDER=2
SM_PRINT_FLOW_CALIBRATE EXTRUDER=2
SM_PRINT_AUTO_FEED EXTRUDER=3
SM_PRINT_FLOW_CALIBRATE EXTRUDER=3
M104 S0 T0 A0
M104 S0 T1 A0
M104 S0 T2 A0
M104 S0 T3 A0
M104 T0 S{nozzle_temp}
T0
M109 T0 S{nozzle_temp}
SM_PRINT_PREEXTRUDE_FILAMENT INDEX=0
M104 T0 S{nozzle_temp-90}
; Rough homing and nozzle cleaning
T0
M106 S255
M106 P2 S0
MOVE_TO_DISCARD_FILAMENT_POSITION
M109 T0 S{nozzle_temp-90}
ROUGHLY_CLEAN_NOZZLE_WITH_DISCARD
MOVE_TO_XY_IDLE_POSITION_EXTRUDER
M107
G28 Z I140 J140
M107
DETECT_BED_PLATE
M106 S255
G90
G0 Z5 F10000
MOVE_TO_DISCARD_FILAMENT_POSITION
M109 S{nozzle_temp-50}
ROUGHLY_CLEAN_NOZZLE
MOVE_TO_XY_IDLE_POSITION_EXTRUDER
FINELY_CLEAN_NOZZLE_STAGE_1
M104 S{nozzle_temp-90}
G0 Z5 F10000
MOVE_TO_DISCARD_FILAMENT_POSITION
ROUGHLY_CLEAN_NOZZLE
MOVE_TO_XY_IDLE_POSITION_EXTRUDER
FINELY_CLEAN_NOZZLE_STAGE_2
; Final homing and bed levelling
M106 S255
M109 S{nozzle_temp-90}
M190 S{bed_temp}
M107 P2
G90
G0 Z5 F10000
WAIT_CHAMBER_TEMP TIMEOUT=180
M107
G28 Z
M107
BED_MESH_CALIBRATE mesh_min=3,3 mesh_max=267,267 ADAPTIVE=0 ADAPTIVE_MARGIN=0
; Prime line
G90
G1 Z1.5
G0 X85 Y1 Z2 F18000
M109 S{nozzle_temp}
G1 Z0.2
M83
G1 X185 E15 F360
G1 Z1.5
G90
M106 S0";
pub const U1_END: &str = "PRINT_END
TIMELAPSE_STOP";
/// Lifts the nozzle before the printer swaps tool heads.
pub const U1_TOOL_CHANGE: &str = "G91
G1 Z1.5 F600
G90
M400";
pub const DEFAULT_END: &str = "M104 S0\nM140 S0\nM107\nG91\nG1 E-1 F1800\nG1 Z5 F600\nG90\nG1 X5 Y{bed_y} F6000\nM84\nM300 S880 P200";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Filament {
    pub name: String,
    pub kind: String,
    pub diameter: f32,
    pub density: f32,
    pub cost_per_kg: f32,
    pub nozzle_first: f32,
    pub nozzle: f32,
    pub bed_first: f32,
    pub bed: f32,
    pub fan_min: f32,
    pub fan_max: f32,
    pub fan_off_layers: u32,
    /// Fan speed in percent while bridges and overhangs print.
    pub fan_bridge: f32,
    /// Fan speed for support interface and ironing; below zero keeps the layer's speed.
    pub fan_interface: f32,
    pub fan_ironing: f32,
    pub slow_layer_time: f32,
    pub min_layer_time: f32,
    pub min_speed: f32,
    pub flow: f32,
    pub pressure_advance: f32,
    /// Pressure advance that follows each move's flow and acceleration, from `pa_points`.
    pub adaptive_pa: bool,
    /// Measured points, one per line: flow in mm³/s, acceleration in mm/s², pressure advance.
    pub pa_points: String,
    pub max_volumetric: f32,
    pub color: [u8; 3],
    /// Chamber temperature in °C, set at the start of the print; 0 leaves the chamber alone.
    pub chamber_temp: f32,
}

impl Default for Filament {
    fn default() -> Self {
        Self {
            name: "Custom filament".into(),
            kind: "PLA".into(),
            diameter: 1.75,
            density: 1.24,
            cost_per_kg: 22.0,
            nozzle_first: 215.0,
            nozzle: 210.0,
            bed_first: 60.0,
            bed: 55.0,
            fan_min: 60.0,
            fan_max: 100.0,
            fan_off_layers: 1,
            fan_bridge: 100.0,
            fan_interface: -1.0,
            fan_ironing: -1.0,
            slow_layer_time: 15.0,
            min_layer_time: 6.0,
            min_speed: 15.0,
            flow: 0.98,
            pressure_advance: 0.0,
            adaptive_pa: false,
            pa_points: String::new(),
            max_volumetric: 15.0,
            color: [232, 137, 59],
            chamber_temp: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum InfillPattern {
    #[default]
    Grid,
    Lines,
    Rectilinear,
    Triangles,
    Cubic,
    Gyroid,
    Honeycomb,
    Concentric,
    CrossHatch,
    Lightning,
    QuarterCubic,
    Stars,
    Hilbert,
    Archimedean,
    Lattice,
    Honeycomb3D,
    OctagramSpiral,
    TpmsD,
    TpmsFk,
    LateralLattice,
    LockedZag,
    AdaptiveCubic,
    SupportCubic,
}

impl InfillPattern {
    pub const ALL: [InfillPattern; 23] = [
        InfillPattern::Grid,
        InfillPattern::Lines,
        InfillPattern::Rectilinear,
        InfillPattern::Triangles,
        InfillPattern::Cubic,
        InfillPattern::Gyroid,
        InfillPattern::Honeycomb,
        InfillPattern::Concentric,
        InfillPattern::CrossHatch,
        InfillPattern::Lightning,
        InfillPattern::QuarterCubic,
        InfillPattern::Stars,
        InfillPattern::Hilbert,
        InfillPattern::Archimedean,
        InfillPattern::Lattice,
        InfillPattern::Honeycomb3D,
        InfillPattern::OctagramSpiral,
        InfillPattern::TpmsD,
        InfillPattern::TpmsFk,
        InfillPattern::LateralLattice,
        InfillPattern::LockedZag,
        InfillPattern::AdaptiveCubic,
        InfillPattern::SupportCubic,
    ];
    pub fn label(self) -> &'static str {
        match self {
            InfillPattern::Grid => "Grid",
            InfillPattern::Lines => "Lines",
            InfillPattern::Rectilinear => "Rectilinear",
            InfillPattern::Triangles => "Triangles",
            InfillPattern::Cubic => "Cubic",
            InfillPattern::Gyroid => "Gyroid",
            InfillPattern::Honeycomb => "Honeycomb",
            InfillPattern::Concentric => "Concentric",
            InfillPattern::CrossHatch => "Cross hatch",
            InfillPattern::Lightning => "Lightning",
            InfillPattern::QuarterCubic => "Quarter cubic",
            InfillPattern::Stars => "Stars",
            InfillPattern::Hilbert => "Hilbert curve",
            InfillPattern::Archimedean => "Archimedean chords",
            InfillPattern::Lattice => "2D lattice",
            InfillPattern::Honeycomb3D => "3D honeycomb",
            InfillPattern::OctagramSpiral => "Octagram spiral",
            InfillPattern::TpmsD => "TPMS-D",
            InfillPattern::TpmsFk => "TPMS-FK",
            InfillPattern::LateralLattice => "Lateral lattice",
            InfillPattern::LockedZag => "Locked zag",
            InfillPattern::AdaptiveCubic => "Adaptive cubic",
            InfillPattern::SupportCubic => "Support cubic",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SurfacePattern {
    #[default]
    Monotonic,
    Rectilinear,
    Concentric,
}

impl SurfacePattern {
    pub const ALL: [SurfacePattern; 3] = [
        SurfacePattern::Monotonic,
        SurfacePattern::Rectilinear,
        SurfacePattern::Concentric,
    ];
    pub fn label(self) -> &'static str {
        match self {
            SurfacePattern::Monotonic => "Monotonic",
            SurfacePattern::Rectilinear => "Zig-zag",
            SurfacePattern::Concentric => "Concentric",
        }
    }
}

/// The pattern of the fuzzy skin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FuzzyNoise {
    /// Random bumps at every point.
    #[default]
    Classic,
    /// Soft hills and dips.
    Smooth,
    /// Sharp crests between soft hollows.
    Ridged,
    /// Cells like a honeycomb or cracked mud.
    Cells,
    /// Even waves.
    Ripples,
}

impl FuzzyNoise {
    pub const ALL: [FuzzyNoise; 5] = [FuzzyNoise::Classic, FuzzyNoise::Smooth, FuzzyNoise::Ridged, FuzzyNoise::Cells, FuzzyNoise::Ripples];
    pub fn label(self) -> &'static str {
        match self {
            FuzzyNoise::Classic => "Classic",
            FuzzyNoise::Smooth => "Smooth",
            FuzzyNoise::Ridged => "Ridged",
            FuzzyNoise::Cells => "Cells",
            FuzzyNoise::Ripples => "Ripples",
        }
    }
}

/// How fuzzy skin makes its bumps: by moving the nozzle, by changing the flow, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FuzzyHow {
    #[default]
    Position,
    Flow,
    Both,
}

impl FuzzyHow {
    pub const ALL: [FuzzyHow; 3] = [FuzzyHow::Position, FuzzyHow::Flow, FuzzyHow::Both];
    pub fn label(self) -> &'static str {
        match self {
            FuzzyHow::Position => "Move the nozzle",
            FuzzyHow::Flow => "Change the flow",
            FuzzyHow::Both => "Both",
        }
    }
}

/// Which outer walls get the rough fuzzy-skin texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FuzzyMode {
    #[default]
    All,
    Outline,
    Holes,
}

impl FuzzyMode {
    pub const ALL: [FuzzyMode; 3] = [FuzzyMode::All, FuzzyMode::Outline, FuzzyMode::Holes];
    pub fn label(self) -> &'static str {
        match self {
            FuzzyMode::All => "Outline and holes",
            FuzzyMode::Outline => "Outline only",
            FuzzyMode::Holes => "Holes only",
        }
    }
}

/// Which surfaces get ironed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum IroningType {
    /// Every top surface, on each layer that has one.
    #[default]
    TopSurfaces,
    /// Only surfaces with nothing printed above them anywhere.
    Topmost,
    /// Top surfaces and the solid layers beneath them.
    AllSolid,
}

impl IroningType {
    pub const ALL: [IroningType; 3] = [IroningType::TopSurfaces, IroningType::Topmost, IroningType::AllSolid];
    pub fn label(self) -> &'static str {
        match self {
            IroningType::TopSurfaces => "All top surfaces",
            IroningType::Topmost => "Topmost surface only",
            IroningType::AllSolid => "All solid layers",
        }
    }
}

/// Where the brim goes around the first layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BrimType {
    #[default]
    Outer,
    Inner,
    Both,
    /// Round pads only at sharp outer corners, as wide as the brim width.
    Ears,
}

impl BrimType {
    pub const ALL: [BrimType; 4] = [BrimType::Outer, BrimType::Inner, BrimType::Both, BrimType::Ears];
    pub fn label(self) -> &'static str {
        match self {
            BrimType::Outer => "Outside",
            BrimType::Inner => "Inside holes",
            BrimType::Both => "Outside and inside",
            BrimType::Ears => "Mouse ears",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SeamMode {
    #[default]
    Aligned,
    Nearest,
    Back,
    Random,
}

impl SeamMode {
    pub const ALL: [SeamMode; 4] = [
        SeamMode::Aligned,
        SeamMode::Nearest,
        SeamMode::Back,
        SeamMode::Random,
    ];
    pub fn label(self) -> &'static str {
        match self {
            SeamMode::Aligned => "Aligned",
            SeamMode::Nearest => "Nearest",
            SeamMode::Back => "Back",
            SeamMode::Random => "Random",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SupportKind {
    #[default]
    None,
    Normal,
    Tree,
    /// Round branches that bend round the model and grow thicker toward the plate.
    Organic,
    /// Built by a support plugin, the one `support_plugin` names. Not in `ALL`: the list in the
    /// window shows each installed support plugin by its own name instead.
    Plugin,
}

impl SupportKind {
    pub const ALL: [SupportKind; 4] = [SupportKind::None, SupportKind::Normal, SupportKind::Tree, SupportKind::Organic];
    pub fn label(self) -> &'static str {
        match self {
            SupportKind::None => "No supports",
            SupportKind::Normal => "Grid supports",
            SupportKind::Tree => "Tree supports",
            SupportKind::Organic => "Organic tree supports",
            SupportKind::Plugin => "Supports from a plugin",
        }
    }
}

/// The pattern of the dense support layers right under the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum InterfacePattern {
    /// Lines that cross the layer below.
    #[default]
    Lines,
    /// Lines both ways on every layer.
    Grid,
    /// Loops following the outline.
    Concentric,
    /// Lines that turn a right angle every layer and shift half a gap every other.
    Interlaced,
}

impl InterfacePattern {
    pub const ALL: [InterfacePattern; 4] = [InterfacePattern::Lines, InterfacePattern::Grid, InterfacePattern::Concentric, InterfacePattern::Interlaced];
    pub fn label(self) -> &'static str {
        match self {
            InterfacePattern::Lines => "Lines",
            InterfacePattern::Grid => "Grid",
            InterfacePattern::Concentric => "Concentric",
            InterfacePattern::Interlaced => "Interlaced",
        }
    }
}

/// The pattern inside the support body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SupportBase {
    /// Lines the same way on every layer, so they stack into thin walls: each line rests on
    /// the one below along its whole length.
    #[default]
    Lines,
    /// Lines that turn a right angle every layer; each layer spans the gaps of the one below.
    Crossed,
    Honeycomb,
    /// Only what the interface above needs, thinning out toward the plate.
    Lightning,
}

impl SupportBase {
    pub const ALL: [SupportBase; 4] = [SupportBase::Lines, SupportBase::Crossed, SupportBase::Honeycomb, SupportBase::Lightning];
    pub fn label(self) -> &'static str {
        match self {
            SupportBase::Lines => "Lines",
            SupportBase::Crossed => "Crossed lines",
            SupportBase::Honeycomb => "Honeycomb",
            SupportBase::Lightning => "Lightning",
        }
    }
}

/// How the body of normal (grid) supports is shaped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SupportStyle {
    /// Follows the outline of what it holds up.
    #[default]
    Snug,
    /// Fills a rectangle around each patch, which is sturdier and simpler to remove.
    Grid,
}

impl SupportStyle {
    pub const ALL: [SupportStyle; 2] = [SupportStyle::Snug, SupportStyle::Grid];
    pub fn label(self) -> &'static str {
        match self {
            SupportStyle::Snug => "Snug",
            SupportStyle::Grid => "Grid",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Sequence {
    #[default]
    ByLayer,
    ByObject,
}

/// One plugin as a print uses it: whether it is on, and the values the person gave it. Values
/// the plugin's manifest doesn't name are kept, so a newer plugin's values survive an older one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginUse {
    pub enabled: bool,
    pub params: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct FdmProcess {
    pub name: String,
    // Quality
    pub layer_height: f32,
    pub first_layer_height: f32,
    pub adaptive_layers: bool,
    pub adaptive_quality: f32,
    pub line_width: f32,
    pub outer_line_width: f32,
    pub first_layer_line_width: f32,
    pub xy_compensation: f32,
    pub elephant_foot: f32,
    /// Move holes on their own, in mm: positive makes them bigger.
    pub xy_hole_compensation: f32,
    /// Close gaps in the model's skin up to this wide, in mm.
    pub slice_closing_radius: f32,
    /// Redraw small round holes as polygons that print to size.
    pub polyholes: bool,
    pub polyhole_max: f32,
    pub seam: SeamMode,
    pub seam_gap: f32,
    /// Fade the outer wall in and out over a stretch at the seam so it leaves no bump.
    pub scarf_seam: bool,
    /// Length of the fade, in mm.
    pub scarf_length: f32,
    /// How much plastic the wall starts with, in percent of full.
    pub scarf_start: f32,
    /// Move the seam of inner walls a little on every layer.
    pub stagger_inner_seams: bool,
    pub fuzzy_skin: bool,
    pub fuzzy_thickness: f32,
    pub fuzzy_mode: FuzzyMode,
    pub fuzzy_noise: FuzzyNoise,
    /// Size of the pattern's features, in mm.
    pub fuzzy_scale: f32,
    /// Finer copies of the pattern laid on top.
    pub fuzzy_octaves: u32,
    /// How strong each finer copy is against the one before.
    pub fuzzy_persistence: f32,
    pub fuzzy_how: FuzzyHow,
    pub ironing: bool,
    pub ironing_type: IroningType,
    pub ironing_flow: f32,
    pub ironing_spacing: f32,
    pub ironing_speed: f32,
    /// Z contouring: top surfaces and the walls under them follow the model's
    /// slope in Z within a layer, which smooths the steps on domes and slopes.
    pub zaa_enabled: bool,
    /// The thinnest a contoured line may get, in mm; layers are also cut this
    /// far above their bottom.
    pub zaa_min_z: f32,
    /// Walls on surfaces steeper than this many degrees are lowered to meet the
    /// slope; 0 turns that off.
    pub zaa_wall_angle: f32,
    /// Keep the fill direction the same on every layer while contouring.
    pub zaa_keep_direction: bool,
    // Strength
    pub walls: u32,
    pub top_layers: u32,
    pub bottom_layers: u32,
    pub outer_wall_first: bool,
    /// Print the first inner wall, then the outer wall, then the rest.
    pub inner_outer_inner: bool,
    /// Print wall loops the other way round.
    pub reverse_walls: bool,
    /// Print a single wall on islands that are completely open to the sky.
    pub one_wall_on_top: bool,
    pub extra_wall_on_overhang: bool,
    /// Fill steep overhangs from below with a slope, so they print without support.
    pub make_printable: bool,
    /// The steepest overhang left after that, in degrees from upright.
    pub printable_angle: f32,
    /// Holes larger than this (mm²) are left open instead of filled from below.
    pub printable_hole: f32,
    /// On every other layer, print wall loops that hang the other way round.
    pub reverse_overhangs: bool,
    /// How much of a line must hang, in percent, before its loop is reversed.
    pub reverse_threshold: f32,
    /// Slow walls that print over the layer below's overhang, where its edge may have curled up.
    pub slow_curled: bool,
    /// The overhang fan comes on where at least this much of a line hangs, in percent.
    pub overhang_fan_from: f32,
    pub thin_walls: bool,
    pub gap_fill: bool,
    /// How walls are made: loops of one width, or lines that follow the part's real width.
    pub wall_generator: WallGenerator,
    /// With variable walls: the narrowest line printed, in percent of the nozzle.
    pub min_wall_width: f32,
    /// With variable walls: widths even out over this length, in percent of the nozzle.
    pub wall_transition_length: f32,
    /// With variable walls: a corner blunter than this gets no line of its own, in degrees.
    pub wall_transition_angle: f32,
    /// Less plastic on short infill lines, which otherwise bulge in small areas.
    pub small_area_flow: bool,
    /// Keep the shell thickness on sloped surfaces, measured across the surface.
    pub shell_check: ShellCheck,
    /// A whole solid layer every this many layers, for strength; 0 for none.
    pub solid_every: u32,
    /// Sparse infill printed once every this many layers, as tall as all of them.
    pub infill_every: u32,
    /// Each infill line laid as this many lines side by side, at the same density.
    pub infill_lines: u32,
    /// Size of the line in mm (its length, or across the area a zigzag covers) and flow factor, one pair per line.
    pub small_area_curve: String,
    /// How fast the flow may change, in mm³/s per second; 0 for no limit.
    pub max_flow_change: f32,
    pub infill_density: f32,
    pub infill_pattern: InfillPattern,
    pub infill_angle: f32,
    pub infill_overlap: f32,
    /// Longest link between neighbouring infill lines, in mm; zero keeps the default of three line gaps.
    pub infill_anchor: f32,
    pub top_pattern: SurfacePattern,
    pub bottom_pattern: SurfacePattern,
    pub spiral_vase: bool,
    /// How tightly the top and bottom surfaces are filled, in percent of solid.
    pub top_density: f32,
    pub bottom_density: f32,
    /// Print bridges as round strands as wide as the nozzle, which sag less over long gaps.
    pub thick_bridges: bool,
    /// Solid layers that lie on sparse infill are laid like bridges, with their own settings.
    pub internal_bridges: bool,
    /// Direction of internal bridges in degrees; 0 picks the shortest span.
    pub internal_bridge_angle: f32,
    /// How close internal bridge lines lie, in percent.
    pub internal_bridge_density: f32,
    pub internal_bridge_flow: f32,
    /// The layer on top of a bridge is laid as a bridge too, across the first.
    pub extra_bridge_layer: bool,
    /// Screw holes over a wider hole: bridge in two steps so every line has both ends held.
    pub counterbore_bridging: bool,
    // Speed (mm/s)
    pub speed_first_layer: f32,
    pub speed_outer: f32,
    pub speed_inner: f32,
    pub speed_infill: f32,
    pub speed_solid: f32,
    pub speed_top: f32,
    pub speed_gap: f32,
    pub speed_support: f32,
    pub speed_bridge: f32,
    pub speed_overhang: f32,
    /// Slow walls down by how much of the line hangs in the air: speeds for up
    /// to a quarter, half, three quarters and all of it. Zero leaves a tier alone.
    pub overhang_tiers: bool,
    pub speed_overhang_1: f32,
    pub speed_overhang_2: f32,
    pub speed_overhang_3: f32,
    pub speed_overhang_4: f32,
    pub speed_travel: f32,
    pub accel_outer: f32,
    pub accel_default: f32,
    pub accel_travel: f32,
    /// Acceleration for these kinds of line; zero follows the default one.
    pub accel_inner: f32,
    pub accel_infill: f32,
    pub accel_solid: f32,
    pub accel_top: f32,
    pub accel_bridge: f32,
    pub accel_first_layer: f32,
    /// Extrusion multiplier for each kind of line, on top of the filament's flow.
    pub flow_outer: f32,
    pub flow_inner: f32,
    pub flow_overhang: f32,
    pub flow_gap: f32,
    pub flow_sparse: f32,
    pub flow_solid: f32,
    pub flow_top: f32,
    pub flow_bottom: f32,
    pub flow_support: f32,
    pub flow_interface: f32,
    pub flow_first_layer: f32,
    // Support
    pub support: SupportKind,
    /// The id of the plugin that builds the supports when `support` is `Plugin`. Left out of
    /// saved files while empty.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub support_plugin: String,
    pub support_style: SupportStyle,
    pub support_angle: f32,
    pub support_plate_only: bool,
    pub support_z_gap: u32,
    pub support_xy_gap: f32,
    pub support_spacing: f32,
    pub support_interface_layers: u32,
    pub support_interface_spacing: f32,
    pub support_interface_pattern: InterfacePattern,
    pub support_base: SupportBase,
    /// Iron the top of the support, for a smoother underside on the model.
    pub support_ironing: bool,
    /// Support body printed in layers this thick (a whole number of model layers); 0 for the model's.
    pub support_layer_height: f32,
    pub tree_branch_angle: f32,
    pub tree_tip_radius: f32,
    /// Organic trees: steepest lean of a branch, in degrees from upright.
    pub organic_angle: f32,
    /// Organic trees: diameter a single branch grows to, in mm.
    pub organic_diameter: f32,
    /// Organic trees: diameter where a branch touches the model, in mm.
    pub organic_tip: f32,
    // Adhesion
    pub skirt_loops: u32,
    pub skirt_distance: f32,
    /// How many layers tall the skirt is.
    pub skirt_height: u32,
    /// The skirt goes all the way up, as a wall that keeps drafts off the print.
    pub draft_shield: bool,
    /// A skirt round each model, instead of one round the whole print.
    pub skirt_per_object: bool,
    pub brim_width: f32,
    /// Give a brim only to the models that need one (tall and narrow, or with a small foot).
    pub brim_auto: bool,
    pub brim_type: BrimType,
    /// Mouse ears go on outer corners sharper than this many degrees.
    pub brim_ear_angle: f32,
    pub raft_layers: u32,
    pub raft_margin: f32,
    // Multi-material
    pub prime_tower: bool,
    pub tower_x: f32,
    pub tower_y: f32,
    pub tower_width: f32,
    pub purge_volume: f32,
    /// Purge volume for each change from one filament (row) to another (column),
    /// as a square of mm³ values; empty uses `purge_volume` for every change.
    pub flush: Vec<f32>,
    pub sequence: Sequence,
    /// Extra loops round the prime tower's first layer, out to this many mm, so it stands firm.
    pub tower_brim: f32,
    /// Fins on the prime tower's corners that brace it against the nozzle knocking it over.
    pub tower_ribs: bool,
    /// After a filament change, print the new filament's sparse infill first, so it takes up
    /// part of the purge; the prime tower only gets what is left.
    pub purge_into_infill: bool,
    /// The same with support, which is thrown away after printing anyway.
    pub purge_into_support: bool,
    /// Where two filaments meet, let beams of each reach into the other, so the parts hold.
    pub interlock: bool,
    /// How far the beams reach into each side, in mm.
    pub interlock_depth: f32,
    /// How wide each beam is, in mm; it is about as tall as it is wide.
    pub interlock_width: f32,
    // Retraction behaviour
    pub retract_min_travel: f32,
    pub avoid_crossing_walls: bool,
    pub bridge_flow: f32,
    /// The plugins this print uses and their values, by plugin id. Left out of saved files
    /// while empty, so they stay as they were without plugins.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins: BTreeMap<String, PluginUse>,
}

impl FdmProcess {
    /// What a change from one filament to another purges, in mm³.
    pub fn flush_between(&self, from: usize, to: usize, filaments: usize) -> f32 {
        if filaments > 1 && self.flush.len() == filaments * filaments && from < filaments && to < filaments {
            self.flush[from * filaments + to]
        } else {
            self.purge_volume
        }
    }

    /// The most any change purges, which sizes the prime tower.
    pub fn flush_max(&self, filaments: usize) -> f32 {
        if filaments > 1 && self.flush.len() == filaments * filaments {
            self.flush.iter().cloned().fold(self.purge_volume.min(1.0), f32::max)
        } else {
            self.purge_volume
        }
    }
}

impl Default for FdmProcess {
    fn default() -> Self {
        Self {
            name: "0.20 mm Balanced".into(),
            layer_height: 0.2,
            first_layer_height: 0.2,
            adaptive_layers: false,
            adaptive_quality: 0.5,
            line_width: 0.45,
            outer_line_width: 0.42,
            first_layer_line_width: 0.5,
            xy_compensation: 0.0,
            elephant_foot: 0.1,
            xy_hole_compensation: 0.0,
            slice_closing_radius: 0.0,
            polyholes: false,
            polyhole_max: 10.0,
            seam: SeamMode::Aligned,
            seam_gap: 0.05,
            scarf_seam: false,
            scarf_length: 10.0,
            scarf_start: 20.0,
            stagger_inner_seams: false,
            fuzzy_skin: false,
            fuzzy_thickness: 0.2,
            fuzzy_mode: FuzzyMode::All,
            fuzzy_noise: FuzzyNoise::Classic,
            fuzzy_scale: 1.0,
            fuzzy_octaves: 4,
            fuzzy_persistence: 0.5,
            fuzzy_how: FuzzyHow::Position,
            ironing: false,
            ironing_type: IroningType::TopSurfaces,
            ironing_flow: 12.0,
            ironing_spacing: 0.15,
            ironing_speed: 25.0,
            zaa_enabled: false,
            zaa_min_z: 0.05,
            zaa_wall_angle: 35.0,
            zaa_keep_direction: false,
            walls: 2,
            top_layers: 4,
            bottom_layers: 3,
            outer_wall_first: false,
            inner_outer_inner: false,
            reverse_walls: false,
            one_wall_on_top: false,
            extra_wall_on_overhang: false,
            make_printable: false,
            printable_angle: 55.0,
            printable_hole: 0.0,
            reverse_overhangs: false,
            reverse_threshold: 50.0,
            slow_curled: false,
            overhang_fan_from: 100.0,
            thin_walls: true,
            gap_fill: true,
            wall_generator: WallGenerator::Classic,
            min_wall_width: 50.0,
            wall_transition_length: 100.0,
            wall_transition_angle: 10.0,
            small_area_flow: false,
            shell_check: ShellCheck::None,
            solid_every: 0,
            infill_every: 1,
            infill_lines: 1,
            small_area_curve: DEFAULT_SMALL_AREA_CURVE.into(),
            max_flow_change: 0.0,
            infill_density: 15.0,
            infill_pattern: InfillPattern::Gyroid,
            infill_angle: 45.0,
            infill_overlap: 15.0,
            infill_anchor: 0.0,
            top_pattern: SurfacePattern::Monotonic,
            bottom_pattern: SurfacePattern::Monotonic,
            spiral_vase: false,
            top_density: 100.0,
            bottom_density: 100.0,
            thick_bridges: false,
            internal_bridges: false,
            internal_bridge_angle: 0.0,
            internal_bridge_density: 100.0,
            internal_bridge_flow: 1.0,
            extra_bridge_layer: false,
            counterbore_bridging: false,
            speed_first_layer: 35.0,
            speed_outer: 120.0,
            speed_inner: 180.0,
            speed_infill: 200.0,
            speed_solid: 150.0,
            speed_top: 100.0,
            speed_gap: 60.0,
            speed_support: 120.0,
            speed_bridge: 40.0,
            speed_overhang: 35.0,
            overhang_tiers: false,
            speed_overhang_1: 0.0,
            speed_overhang_2: 0.0,
            speed_overhang_3: 0.0,
            speed_overhang_4: 0.0,
            speed_travel: 300.0,
            accel_outer: 2000.0,
            accel_default: 3000.0,
            accel_travel: 5000.0,
            accel_inner: 0.0,
            accel_infill: 0.0,
            accel_solid: 0.0,
            accel_top: 0.0,
            accel_bridge: 0.0,
            accel_first_layer: 0.0,
            flow_outer: 1.0,
            flow_inner: 1.0,
            flow_overhang: 1.0,
            flow_gap: 1.0,
            flow_sparse: 1.0,
            flow_solid: 1.0,
            flow_top: 1.0,
            flow_bottom: 1.0,
            flow_support: 1.0,
            flow_interface: 1.0,
            flow_first_layer: 1.0,
            support: SupportKind::None,
            support_plugin: String::new(),
            support_style: SupportStyle::Snug,
            support_angle: 35.0,
            support_plate_only: false,
            support_z_gap: 1,
            support_xy_gap: 0.5,
            support_spacing: 2.5,
            support_interface_layers: 2,
            support_interface_spacing: 0.5,
            support_interface_pattern: InterfacePattern::Lines,
            support_base: SupportBase::Lines,
            support_ironing: false,
            support_layer_height: 0.0,
            tree_branch_angle: 40.0,
            tree_tip_radius: 0.8,
            organic_angle: 40.0,
            organic_diameter: 3.0,
            organic_tip: 0.8,
            skirt_loops: 1,
            skirt_distance: 4.0,
            skirt_height: 1,
            draft_shield: false,
            skirt_per_object: false,
            brim_width: 0.0,
            brim_auto: false,
            brim_type: BrimType::Outer,
            brim_ear_angle: 125.0,
            raft_layers: 0,
            raft_margin: 2.0,
            prime_tower: true,
            tower_x: 170.0,
            tower_y: 170.0,
            tower_width: 30.0,
            purge_volume: 45.0,
            tower_brim: 0.0,
            tower_ribs: false,
            purge_into_infill: false,
            purge_into_support: false,
            interlock: false,
            interlock_depth: 2.0,
            interlock_width: 0.8,
            flush: Vec::new(),
            sequence: Sequence::ByLayer,
            retract_min_travel: 1.5,
            avoid_crossing_walls: true,
            bridge_flow: 0.9,
            plugins: BTreeMap::new(),
        }
    }
}

// ------------------------------------------------------------------- resin

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ResinPrinter {
    pub name: String,
    /// Who makes it (shown for grouping). Empty for generic machines.
    pub maker: String,
    /// File extension the printer reads best (`goo`, `ctb`, `sl1`, ...), empty if unknown.
    pub format: String,
    pub res_x: u32,
    pub res_y: u32,
    pub size_x: f32,
    pub size_y: f32,
    pub height: f32,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub max_lift_speed: f32,
    /// How many shades of grey the screen can show, from 2 (black and white) to 256.
    pub grey_levels: u32,
    /// Which kind of `.ctb` file the printer reads.
    pub ctb: CtbKind,
    /// The vat tilts to peel each layer off the film, so the plate only rises one layer
    /// between exposures. Files that carry the movement say so.
    pub tilting_vat: bool,
    /// Which kind of `.goo` file the printer reads.
    pub goo: GooKind,
    /// Network address of the printer, for sending prints straight to it.
    pub host: String,
    pub host_key: String,
    pub host_kind: HostKind,
}

/// The kinds of Elegoo `.goo` file: 3.0 for most printers, 5.1 for the Jupiter 2.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GooKind {
    #[default]
    V3,
    V5,
}

impl GooKind {
    pub const ALL: [GooKind; 2] = [GooKind::V3, GooKind::V5];
    pub fn label(self) -> &'static str {
        match self {
            GooKind::V3 => "Version 3",
            GooKind::V5 => "Version 5",
        }
    }
}

/// The kinds of Chitubox `.ctb` file. Newer printers only read the encrypted kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CtbKind {
    #[default]
    V3,
    V4,
    V5,
    V4Encrypted,
    V5Encrypted,
}

impl CtbKind {
    pub const ALL: [CtbKind; 5] = [CtbKind::V3, CtbKind::V4, CtbKind::V5, CtbKind::V4Encrypted, CtbKind::V5Encrypted];
    pub fn label(self) -> &'static str {
        match self {
            CtbKind::V3 => "Version 3",
            CtbKind::V4 => "Version 4",
            CtbKind::V5 => "Version 5",
            CtbKind::V4Encrypted => "Version 4, encrypted",
            CtbKind::V5Encrypted => "Version 5, encrypted",
        }
    }
    pub fn version(self) -> u32 {
        match self {
            CtbKind::V3 => 3,
            CtbKind::V4 | CtbKind::V4Encrypted => 4,
            CtbKind::V5 | CtbKind::V5Encrypted => 5,
        }
    }
    pub fn encrypted(self) -> bool {
        matches!(self, CtbKind::V4Encrypted | CtbKind::V5Encrypted)
    }
}

impl ResinPrinter {
    /// The movement a file should carry for a layer. With a tilting vat the plate rises
    /// one layer in one go, and the tilt does the peeling.
    pub fn file_move(&self, mut mv: LayerMove, layer_height: f32) -> LayerMove {
        if self.tilting_vat {
            mv.lift = layer_height;
            mv.lift2 = 0.0;
            mv.lift_speed2 = 0.0;
            mv.retract = 0.0;
            mv.retract2 = 0.0;
            mv.retract_speed2 = 0.0;
        }
        mv
    }
}

impl Default for ResinPrinter {
    fn default() -> Self {
        Self {
            name: "Custom resin printer".into(),
            maker: String::new(),
            format: String::new(),
            res_x: 3840,
            res_y: 2400,
            size_x: 192.0,
            size_y: 120.0,
            height: 200.0,
            mirror_x: false,
            mirror_y: false,
            max_lift_speed: 300.0,
            grey_levels: 256,
            ctb: CtbKind::V3,
            tilting_vat: false,
            goo: GooKind::V3,
            host: String::new(),
            host_key: String::new(),
            host_kind: HostKind::ElegooResin,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ResinMaterial {
    pub name: String,
    pub density: f32,
    pub cost_per_litre: f32,
    pub exposure: f32,
    pub bottom_exposure: f32,
    pub color: [u8; 3],
    /// The printers these times were tested on. Empty: the resin is offered for every printer.
    pub printers: Vec<String>,
    /// The layer height the times were tested at, in mm. 0: not stated.
    pub layer_height: f32,
    /// A remark from whoever tested the times, such as a light setting on the printer.
    pub note: String,
}

impl ResinMaterial {
    /// Whether the list offers this resin for the printer: made for it, or for any printer.
    pub fn fits(&self, printer: &str) -> bool {
        self.printers.is_empty() || self.printers.iter().any(|p| p == printer)
    }

    /// The name as the list shows it beside the given printer: without the printer's name
    /// that a library preset carries to keep its name its own.
    pub fn short_name(&self, printer: &str) -> &str {
        self.name.strip_suffix(printer).and_then(|n| n.strip_suffix(LIBRARY_SEP)).unwrap_or(&self.name)
    }

    /// The same resin tested on another printer, if the list has one.
    pub fn for_printer<'a>(&self, all: &'a [ResinMaterial], printer: &str) -> Option<&'a ResinMaterial> {
        let base = self.printers.first().map_or(self.name.as_str(), |p| self.short_name(p));
        all.iter().find(|m| m.printers.iter().any(|p| p == printer) && m.short_name(printer) == base)
    }
}

/// Between a library resin's name and the printer it was tested on.
const LIBRARY_SEP: &str = " · ";

/// Siraya Tech's tested settings for the built-in printers, made by `scripts/siraya-resins.py`.
const SIRAYA_TECH: &str = include_str!("../assets/resins/siraya-tech.tsv");

/// Resins from the tested-settings library, one per resin and printer, named
/// "resin · printer" so each name is its own.
pub fn resin_library() -> Vec<ResinMaterial> {
    let mut out = Vec::new();
    for line in SIRAYA_TECH.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 7 {
            continue;
        }
        let n = |i: usize| f[i].parse::<f32>().unwrap_or(0.0);
        let mut color = [140, 148, 160];
        for (c, v) in color.iter_mut().zip(f[6].split(',')) {
            *c = v.parse().unwrap_or(*c);
        }
        out.push(ResinMaterial {
            name: format!("{}{LIBRARY_SEP}{}", f[1], f[0]),
            layer_height: n(2),
            exposure: n(3),
            bottom_exposure: n(4),
            cost_per_litre: n(5),
            color,
            note: f.get(7).map(|s| s.to_string()).unwrap_or_default(),
            printers: vec![f[0].to_string()],
            ..Default::default()
        });
    }
    out
}

impl Default for ResinMaterial {
    fn default() -> Self {
        Self {
            name: "Standard grey".into(),
            density: 1.1,
            cost_per_litre: 28.0,
            exposure: 2.5,
            bottom_exposure: 25.0,
            color: [140, 148, 160],
            printers: Vec::new(),
            layer_height: 0.0,
            note: String::new(),
        }
    }
}

/// How resin layer edges are smoothed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AntiAlias {
    Off,
    /// A little grey on the edges, details stay crisp.
    Sharp,
    Balanced,
    /// As much grey as the screen allows.
    Smooth,
    /// Samples per pixel set by hand.
    #[default]
    Manual,
}

impl ResinProcess {
    /// Edge smoothing samples per pixel on this printer, whichever way they are set.
    pub fn aa_samples(&self, printer: &ResinPrinter) -> u32 {
        self.aa_mode.samples(self.anti_alias, printer.size_x / printer.res_x.max(1) as f32, self.layer_height)
    }
}

impl AntiAlias {
    pub const ALL: [AntiAlias; 5] = [AntiAlias::Off, AntiAlias::Sharp, AntiAlias::Balanced, AntiAlias::Smooth, AntiAlias::Manual];
    pub fn label(self) -> &'static str {
        match self {
            AntiAlias::Off => "Off",
            AntiAlias::Sharp => "Sharp",
            AntiAlias::Balanced => "Balanced",
            AntiAlias::Smooth => "Smooth",
            AntiAlias::Manual => "Manual",
        }
    }

    /// Samples per pixel for a pixel `pixel` mm wide and layers `layer` mm tall. Pixels much
    /// smaller than a layer already make fine steps and need less; pixels wider than a layer
    /// show their steps more than the layers do and get more.
    pub fn samples(self, manual: u32, pixel: f32, layer: f32) -> u32 {
        let base = match self {
            AntiAlias::Off => return 1,
            AntiAlias::Manual => return manual.clamp(1, 8),
            AntiAlias::Sharp => 2.0,
            AntiAlias::Balanced => 4.0,
            AntiAlias::Smooth => 8.0,
        };
        let steps = pixel / layer.max(0.001);
        let k: f32 = if steps < 0.5 { 0.5 } else if steps > 1.0 { 2.0 } else { 1.0 };
        // One of 1, 2, 4 or 8.
        let n = (base * k).clamp(1.0, 8.0);
        1 << (n.log2().round() as u32)
    }
}

/// Which part of the computer draws resin layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LayerEngine {
    /// Time a few layers on both and use whichever is faster for this print.
    #[default]
    Fastest,
    GraphicsCard,
    Processor,
}

/// Flow factor by the length of an infill line: short lines get less plastic.
pub const DEFAULT_SMALL_AREA_CURVE: &str = "0, 0.5; 1, 0.7; 2, 0.82; 4, 0.92; 8, 0.98; 10, 1";

/// Whether sloped surfaces keep the shell thickness measured across them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ShellCheck {
    /// Top and bottom layers counted straight up and down, walls straight across.
    #[default]
    None,
    /// Add solid infill where the shell is thin, if it is at least a line wide.
    Critical,
    /// Add solid infill wherever the shell is thin.
    All,
}

impl ShellCheck {
    pub const ALL: [ShellCheck; 3] = [ShellCheck::None, ShellCheck::Critical, ShellCheck::All];
    pub fn label(self) -> &'static str {
        match self {
            ShellCheck::None => "None",
            ShellCheck::Critical => "Critical only",
            ShellCheck::All => "All",
        }
    }
}

/// How filament walls are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WallGenerator {
    /// Loops of one width, inset one after the other.
    #[default]
    Classic,
    /// Loops where there is room, and lines as wide as the part where it is narrow.
    Variable,
}

impl WallGenerator {
    pub const ALL: [WallGenerator; 2] = [WallGenerator::Classic, WallGenerator::Variable];
    pub fn label(self) -> &'static str {
        match self {
            WallGenerator::Classic => "Classic",
            WallGenerator::Variable => "Variable width",
        }
    }
}

/// What the bottom of a resin raft looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RaftType {
    /// One slab, with vent holes if they are on.
    #[default]
    Solid,
    /// Bars with gaps between them, a solid rim and solid discs under the feet.
    Lines,
    /// A slab with a low wall on its rim, broken by gaps for the resin to drain.
    Wall,
    /// The bars of `Lines` with the wall of `Wall`.
    LinesWall,
    /// Only the wall, standing on the plate around the feet, with nothing under them.
    WallOnly,
}

impl RaftType {
    pub const ALL: [RaftType; 5] = [RaftType::Solid, RaftType::Lines, RaftType::Wall, RaftType::LinesWall, RaftType::WallOnly];
    pub fn label(self) -> &'static str {
        match self {
            RaftType::Solid => "Solid",
            RaftType::Lines => "Lines",
            RaftType::Wall => "Wall with gaps",
            RaftType::LinesWall => "Lines with a wall",
            RaftType::WallOnly => "Only a wall",
        }
    }
    /// Whether its bottom is bars rather than one slab.
    pub fn has_lines(self) -> bool {
        matches!(self, RaftType::Lines | RaftType::LinesWall)
    }
    pub fn has_wall(self) -> bool {
        matches!(self, RaftType::Wall | RaftType::LinesWall | RaftType::WallOnly)
    }
}

/// The end of a resin support that touches the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TipShape {
    /// Flat, sunk into the surface by the contact depth.
    #[default]
    Cone,
    /// A small ball: the spot it leaves is the same size however the support leans.
    Ball,
}

impl TipShape {
    pub const ALL: [TipShape; 2] = [TipShape::Cone, TipShape::Ball];
    pub fn label(self) -> &'static str {
        match self {
            TipShape::Cone => "Cone",
            TipShape::Ball => "Ball",
        }
    }
}

/// How the braces between two pillars run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BracePattern {
    /// Up from one pillar to the other and back again.
    #[default]
    Zigzag,
    /// All leaning the same way.
    Single,
    /// Two at each height, crossing like an X.
    Cross,
}

impl BracePattern {
    pub const ALL: [BracePattern; 3] = [BracePattern::Zigzag, BracePattern::Single, BracePattern::Cross];
    pub fn label(self) -> &'static str {
        match self {
            BracePattern::Zigzag => "Zigzag",
            BracePattern::Single => "One way",
            BracePattern::Cross => "Crossed",
        }
    }
}

/// How tall resin support pillars are tied together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Default)]
pub enum Bracing {
    Off,
    /// Each tall pillar tied to its nearest neighbour.
    #[default]
    Light,
    /// Each tall pillar tied in two directions, or given a kickstand.
    Full,
}

impl Bracing {
    pub const ALL: [Bracing; 3] = [Bracing::Off, Bracing::Light, Bracing::Full];
    pub fn label(self) -> &'static str {
        match self {
            Bracing::Off => "Off",
            Bracing::Light => "One neighbour",
            Bracing::Full => "Two directions",
        }
    }
}

// Older versions saved bracing as on or off.
impl<'de> Deserialize<'de> for Bracing {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Flag(bool),
            Name(String),
        }
        Ok(match Saved::deserialize(d)? {
            Saved::Flag(false) => Bracing::Off,
            Saved::Flag(true) => Bracing::Light,
            Saved::Name(n) => Bracing::ALL.into_iter().find(|b| format!("{b:?}") == n).unwrap_or_default(),
        })
    }
}

impl LayerEngine {
    pub const ALL: [LayerEngine; 3] = [LayerEngine::Fastest, LayerEngine::GraphicsCard, LayerEngine::Processor];
    pub fn label(self) -> &'static str {
        match self {
            LayerEngine::Fastest => "Whichever is fastest",
            LayerEngine::GraphicsCard => "Graphics card",
            LayerEngine::Processor => "Processor",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ResinProcess {
    pub name: String,
    pub layer_engine: LayerEngine,
    pub layer_height: f32,
    pub bottom_layers: u32,
    pub transition_layers: u32,
    /// Rest before each exposure so the resin settles (also called wait before cure).
    pub light_off: f32,
    /// The same rest for bottom layers. None follows `light_off`, as older versions did.
    pub bottom_light_off: Option<f32>,
    /// Rest after each exposure, before the lift.
    pub wait_after_cure: f32,
    pub bottom_wait_after_cure: f32,
    /// Rest at the top of the lift, before the plate goes back down.
    pub wait_after_lift: f32,
    pub bottom_wait_after_lift: f32,
    /// The first, slow part of the lift (all of it when there's no fast part).
    pub bottom_lift_height: f32,
    pub bottom_lift_speed: f32,
    /// A fast second part of the lift, on top of `bottom_lift_height`. 0 lifts in one go.
    pub bottom_lift_height2: f32,
    pub bottom_lift_speed2: f32,
    pub lift_height: f32,
    pub lift_speed: f32,
    pub lift_height2: f32,
    pub lift_speed2: f32,
    /// Speed of the way back down (the whole way, or the part above the slow stretch).
    pub retract_speed: f32,
    /// The last stretch of the way down, close to the film, at `retract_speed2`. 0 is off.
    pub retract_height2: f32,
    pub retract_speed2: f32,
    /// How edges are smoothed: worked out from the layer height and pixel size, or by hand
    /// with `anti_alias`.
    pub aa_mode: AntiAlias,
    /// With `aa_mode` Manual: samples per pixel, 1 for none.
    pub anti_alias: u32,
    /// How partly lit edge pixels are dimmed or brightened: rows of "grey in %, grey out %".
    /// Empty leaves them as drawn.
    pub grey_curve: String,
    /// Spread the greys over neighbouring pixels so a screen with few grey levels still shows
    /// the edge's shade on average.
    pub dither: bool,
    /// Heights sampled inside each layer. 1 is off; more softens the steps on
    /// sloped surfaces by blending partly filled layers into grey.
    pub z_samples: u32,
    /// Response of the resin to partial exposure: below 1 brightens the greys.
    pub z_gamma: f32,
    /// Smallest grey (in percent) a partly filled pixel is given, so it still cures.
    pub z_floor: u32,
    pub elephant_foot: f32,
    // Automatic supports
    pub lift_from_plate: f32,
    pub tip_diameter: f32,
    /// How far a tip sinks into the surface.
    pub contact_depth: f32,
    pub tip_length: f32,
    pub pillar_diameter: f32,
    pub base_diameter: f32,
    pub support_angle: f32,
    pub support_spacing: f32,
    /// Share of the undersides, in percent, that must be within reach of a tip
    /// before automatic placement stops filling gaps.
    pub support_coverage: f32,
    /// Percent more tips under large flat undersides, which pull on the film.
    pub support_flat_extra: f32,
    /// Percent more room between tips on a slope that nearly holds itself.
    pub support_slope_extra: f32,
    /// Undersides smaller than this, in mm², get no supports. A part that starts in mid-air
    /// is always held. 0 holds them all.
    pub support_min_area: f32,
    /// Tips in the small ring around the lowest point of a part that starts in
    /// mid-air; 0 holds it with one tip only.
    pub island_ring_count: u32,
    pub island_ring_radius: f32,
    /// Sturdier supports along the low edge of a part standing on an edge or a corner.
    pub stabilizers: bool,
    /// How far up the part, in percent of its height, those teeth reach.
    pub stabilizer_height: f32,
    /// Thicker supports for tall, large or heavy models; the sizes set stay the smallest.
    pub support_auto_size: bool,
    /// The most `support_auto_size` makes them thicker, as a factor.
    pub support_max_growth: f32,
    pub tip_shape: TipShape,
    /// Widest a tip may be under a thin part, in percent of the part's width.
    pub tip_fit: f32,
    /// Furthest a head may lean away from straight down, in degrees.
    pub tip_lean: f32,
    pub branch_merge: f32,
    /// Most branches one pillar takes.
    pub branch_count: u32,
    /// Furthest a branch may lean away from straight down, in degrees.
    pub branch_lean: f32,
    /// Thickness of branches and necks, in percent of the pillar.
    pub branch_thickness: f32,
    /// A flat disc under each foot.
    pub base_disc: f32,
    /// Height over which a foot narrows from the base diameter to the pillar.
    pub base_cone: f32,
    /// Give pillars their feet on a raft too, not only on the bare plate.
    pub base_on_raft: bool,
    /// Allow supports to stand on the model when nothing else can hold a part.
    pub supports_on_model: bool,
    /// How far such a support may lean to find a spot to stand on, in degrees. 0 is straight down only.
    pub model_lean: f32,
    #[serde(alias = "brace")]
    pub bracing: Bracing,
    pub brace_pattern: BracePattern,
    /// 0 follows the pillars' thickness.
    pub brace_diameter: f32,
    /// Height of the lowest brace above the foot.
    pub brace_start: f32,
    /// Free height between one brace and the next. 0 puts one right after another.
    pub brace_gap: f32,
    /// Furthest apart two pillars may stand to be braced together.
    pub brace_reach: f32,
    /// Pillars at least this tall are braced.
    pub brace_from: f32,
    pub raft: bool,
    pub raft_type: RaftType,
    /// Height of the wall on a raft of type wall, above the raft.
    pub raft_wall_height: f32,
    pub raft_wall_thickness: f32,
    /// Width of the gaps in that wall. 0 makes them as wide as a vent hole.
    pub raft_wall_gap: f32,
    /// How far apart those gaps are, along the raft's edge.
    pub raft_wall_gap_every: f32,
    /// Width of a bar in a raft of lines, and its height. 0 is as high as the raft.
    pub raft_line_width: f32,
    pub raft_line_height: f32,
    /// Lift each model to a height that suits its size when supports are added.
    pub auto_lift: bool,
    pub raft_height: f32,
    pub raft_margin: f32,
    /// Slope on the raft's outer edge: how much wider the foot is than the top.
    pub raft_chamfer: f32,
    /// Punch round vent holes through the raft: it uses less resin, resin can
    /// flow through and suction drops while peeling.
    pub raft_vents: bool,
    pub raft_vent_width: f32,
    pub raft_vent_pitch: f32,
    // Hollowing
    pub hollow_wall: f32,
    pub hollow_voxel: f32,
    pub hollow_infill: bool,
    /// What fills the hollow when `hollow_infill` is on.
    pub hollow_fill: HollowFill,
    pub hollow_infill_spacing: f32,
    /// A face of the hollow left open, so a figure with a flat base drains through it.
    pub hollow_open: HollowOpen,
    pub drain_diameter: f32,
    /// A drain hole's size the other way, for oval holes.
    pub drain_length: f32,
    /// The shape of new drain holes. Saved processes from before there was a choice have
    /// none: their holes are oval when they have a length, as they were then.
    pub drain_shape: Option<DrainShape>,
    /// How wide a funnel hole opens at the surface.
    pub drain_opening: f32,
    /// How far new drain holes reach into the model; 0 lets the size of the model decide.
    pub drain_depth: f32,
    /// The plugins this print uses and their values, by plugin id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins: BTreeMap<String, PluginUse>,
}

impl ResinProcess {
    /// The shape new drain holes get.
    pub fn drain_shape(&self) -> DrainShape {
        self.drain_shape.unwrap_or(if self.drain_length > 0.0 { DrainShape::Oval } else { DrainShape::Round })
    }
}

/// The shape of a drain hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DrainShape {
    #[default]
    Round,
    /// Longer up the slope of the surface than it is wide.
    Oval,
    /// Round, and wider where it opens, like a countersunk screw hole.
    Funnel,
}

impl DrainShape {
    pub const ALL: [DrainShape; 3] = [DrainShape::Round, DrainShape::Oval, DrainShape::Funnel];
    pub fn label(self) -> &'static str {
        match self {
            DrainShape::Round => "Round",
            DrainShape::Oval => "Oval",
            DrainShape::Funnel => "Funnel",
        }
    }
}

/// What braces the inside of a hollow model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HollowFill {
    /// Bars in all three directions.
    #[default]
    Lattice,
    /// Upright pillars from the floor of the hollow to its ceiling.
    Pillars,
}

impl HollowFill {
    pub const ALL: [HollowFill; 2] = [HollowFill::Lattice, HollowFill::Pillars];
    pub fn label(self) -> &'static str {
        match self {
            HollowFill::Lattice => "Lattice",
            HollowFill::Pillars => "Pillars",
        }
    }
}

/// Which face of a hollow model is left open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HollowOpen {
    #[default]
    Closed,
    /// The face on the build plate side, as it lies when hollowed.
    Bottom,
    Top,
}

impl HollowOpen {
    pub const ALL: [HollowOpen; 3] = [HollowOpen::Closed, HollowOpen::Bottom, HollowOpen::Top];
    pub fn label(self) -> &'static str {
        match self {
            HollowOpen::Closed => "Closed",
            HollowOpen::Bottom => "Open at the bottom",
            HollowOpen::Top => "Open at the top",
        }
    }
}

/// Ready-made support strengths. They set how many supports are placed and how
/// thick they are, and leave everything else in the process alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportPreset {
    Light,
    Medium,
    Heavy,
}

impl SupportPreset {
    pub const ALL: [SupportPreset; 3] = [SupportPreset::Light, SupportPreset::Medium, SupportPreset::Heavy];

    pub fn label(self) -> &'static str {
        match self {
            SupportPreset::Light => "Light",
            SupportPreset::Medium => "Medium",
            SupportPreset::Heavy => "Heavy",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            SupportPreset::Light => "Fewer, thinner supports. Small marks, for sturdy models.",
            SupportPreset::Medium => "A balance for most models.",
            SupportPreset::Heavy => "Many thick supports for big, heavy or delicate overhangs.",
        }
    }

    /// (support angle, spacing, tip, contact depth, pillar, base, join distance, coverage, flat extra, ring tips, ring radius)
    fn values(self) -> (f32, f32, f32, f32, f32, f32, f32, f32, f32, u32, f32) {
        match self {
            SupportPreset::Light => (40.0, 6.0, 0.30, 0.10, 1.0, 4.0, 10.0, 90.0, 25.0, 3, 1.0),
            SupportPreset::Medium => (50.0, 4.0, 0.35, 0.12, 1.2, 5.0, 8.0, 97.0, 50.0, 4, 1.2),
            SupportPreset::Heavy => (50.0, 3.5, 0.50, 0.15, 1.6, 6.5, 6.0, 100.0, 100.0, 6, 1.5),
        }
    }

    pub fn apply(self, p: &mut ResinProcess) {
        let (angle, spacing, tip, depth, pillar, base, join, coverage, flat, ring_count, ring_radius) = self.values();
        p.island_ring_count = ring_count;
        p.island_ring_radius = ring_radius;
        p.support_angle = angle;
        p.support_spacing = spacing;
        p.support_coverage = coverage;
        p.support_flat_extra = flat;
        p.tip_diameter = tip;
        p.contact_depth = depth;
        p.pillar_diameter = pillar;
        p.base_diameter = base;
        p.branch_merge = join;
    }

    /// The preset the process currently matches, if any.
    pub fn matching(p: &ResinProcess) -> Option<SupportPreset> {
        Self::ALL.into_iter().find(|k| {
            let mut q = p.clone();
            k.apply(&mut q);
            (q.support_angle, q.support_spacing, q.tip_diameter, q.contact_depth, q.pillar_diameter, q.base_diameter, q.branch_merge, q.support_coverage, q.support_flat_extra, q.island_ring_count, q.island_ring_radius)
                == (p.support_angle, p.support_spacing, p.tip_diameter, p.contact_depth, p.pillar_diameter, p.base_diameter, p.branch_merge, p.support_coverage, p.support_flat_extra, p.island_ring_count, p.island_ring_radius)
        })
    }
}

/// The settings a strength of the person's own keeps: everything about placing supports and
/// their shape, but not the raft or the lift, which the ready-made strengths leave alone too.
const STRENGTH_FIELDS: [&str; 36] = [
    "tip_diameter", "contact_depth", "tip_length", "pillar_diameter", "base_diameter", "support_angle", "support_spacing", "support_coverage",
    "support_flat_extra", "support_slope_extra", "support_min_area", "island_ring_count", "island_ring_radius", "stabilizers", "stabilizer_height",
    "support_auto_size", "support_max_growth", "tip_shape", "tip_fit", "tip_lean", "branch_merge", "branch_count", "branch_lean", "branch_thickness",
    "base_disc", "base_cone", "base_on_raft", "supports_on_model", "model_lean", "bracing", "brace_pattern", "brace_diameter", "brace_start", "brace_gap",
    "brace_reach", "brace_from",
];

/// Support settings the person saved under a name, offered beside Light, Medium and Heavy.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SupportStrength {
    #[serde(default)]
    pub name: String,
    /// Values by setting name. Ones this version doesn't know stay in here, so a strength
    /// from a newer version loses nothing by passing through this one.
    #[serde(default)]
    pub settings: serde_json::Map<String, serde_json::Value>,
}

/// What a strength looks like as a file of its own.
#[derive(Serialize, Deserialize)]
struct StrengthFile {
    kind: String,
    version: u32,
    strength: SupportStrength,
}

const STRENGTH_KIND: &str = "hybridslicer-support-strength";

impl SupportStrength {
    pub fn of(name: impl Into<String>, p: &ResinProcess) -> Self {
        let mut settings = serde_json::Map::new();
        // Through text, which writes 0.35 as 0.35; a plain conversion gives 0.3499999940395355.
        if let Some(serde_json::Value::Object(all)) = serde_json::to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            settings.extend(all.into_iter().filter(|(k, _)| STRENGTH_FIELDS.contains(&k.as_str())));
        }
        SupportStrength { name: name.into(), settings }
    }

    /// The process with this strength's settings in it. A value that doesn't fit its setting
    /// leaves the process as it was.
    fn applied(&self, p: &ResinProcess) -> Option<ResinProcess> {
        let serde_json::Value::Object(mut all) = serde_json::to_value(p).ok()? else { return None };
        all.extend(self.settings.iter().filter(|(k, _)| STRENGTH_FIELDS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())));
        serde_json::from_value(serde_json::Value::Object(all)).ok()
    }

    pub fn apply(&self, p: &mut ResinProcess) {
        if let Some(q) = self.applied(p) {
            *p = q;
        }
    }

    /// Whether the process has exactly this strength's settings.
    pub fn matches(&self, p: &ResinProcess) -> bool {
        let now = Self::of("", p).settings;
        self.applied(p).is_some_and(|q| Self::of("", &q).settings == now)
    }

    pub fn to_file(&self) -> Result<String, String> {
        let file = StrengthFile { kind: STRENGTH_KIND.into(), version: 1, strength: self.clone() };
        serde_json::to_string_pretty(&file).map_err(|e| e.to_string())
    }

    pub fn from_file(text: &str) -> Result<Self, String> {
        let file: StrengthFile = serde_json::from_str(text).map_err(|_| "This is not a support strength file.".to_string())?;
        if file.kind != STRENGTH_KIND {
            return Err("This is not a support strength file.".into());
        }
        if file.version != 1 {
            return Err("This strength was saved by a newer version of HybridSlicer.".into());
        }
        if file.strength.name.trim().is_empty() || file.strength.applied(&ResinProcess::default()).is_none() {
            return Err("This strength file is damaged.".into());
        }
        Ok(file.strength)
    }
}

impl Default for ResinProcess {
    fn default() -> Self {
        Self {
            name: "0.05 mm Standard".into(),
            layer_engine: LayerEngine::Fastest,
            layer_height: 0.05,
            bottom_layers: 5,
            transition_layers: 4,
            light_off: 1.0,
            bottom_light_off: None,
            wait_after_cure: 0.0,
            bottom_wait_after_cure: 0.0,
            wait_after_lift: 0.0,
            bottom_wait_after_lift: 0.0,
            bottom_lift_height: 8.0,
            bottom_lift_speed: 60.0,
            bottom_lift_height2: 0.0,
            bottom_lift_speed2: 180.0,
            lift_height: 6.0,
            lift_speed: 80.0,
            lift_height2: 0.0,
            lift_speed2: 240.0,
            retract_speed: 180.0,
            retract_height2: 0.0,
            retract_speed2: 60.0,
            aa_mode: AntiAlias::Manual,
            anti_alias: 4,
            grey_curve: String::new(),
            dither: false,
            z_samples: 1,
            z_gamma: 1.0,
            z_floor: 0,
            elephant_foot: 0.05,
            lift_from_plate: 5.0,
            tip_diameter: 0.35,
            contact_depth: 0.12,
            tip_length: 2.0,
            pillar_diameter: 1.2,
            base_diameter: 5.0,
            support_angle: 50.0,
            support_spacing: 4.0,
            support_coverage: 97.0,
            support_flat_extra: 50.0,
            support_slope_extra: 90.0,
            support_min_area: 0.0,
            island_ring_count: 4,
            island_ring_radius: 1.2,
            stabilizers: true,
            stabilizer_height: 10.0,
            support_auto_size: true,
            support_max_growth: 1.6,
            tip_shape: TipShape::Cone,
            tip_fit: 80.0,
            tip_lean: 45.0,
            branch_merge: 8.0,
            branch_count: 5,
            branch_lean: 45.0,
            branch_thickness: 60.0,
            base_disc: 0.0,
            base_cone: 0.8,
            base_on_raft: false,
            supports_on_model: true,
            model_lean: 0.0,
            bracing: Bracing::Light,
            brace_pattern: BracePattern::Zigzag,
            brace_diameter: 0.0,
            brace_start: 4.0,
            brace_gap: 0.0,
            brace_reach: 18.0,
            brace_from: 10.0,
            raft: true,
            raft_type: RaftType::Solid,
            raft_wall_height: 2.0,
            raft_wall_thickness: 1.2,
            raft_wall_gap: 0.0,
            raft_wall_gap_every: 10.0,
            raft_line_width: 1.5,
            raft_line_height: 0.0,
            auto_lift: false,
            raft_height: 1.0,
            raft_margin: 2.5,
            raft_chamfer: 0.0,
            raft_vents: true,
            raft_vent_width: 4.0,
            raft_vent_pitch: 5.5,
            hollow_wall: 2.0,
            hollow_voxel: 0.6,
            hollow_infill: false,
            hollow_fill: HollowFill::Lattice,
            hollow_infill_spacing: 8.0,
            hollow_open: HollowOpen::Closed,
            drain_diameter: 3.0,
            drain_length: 0.0,
            drain_shape: None,
            drain_opening: 6.0,
            drain_depth: 0.0,
            plugins: BTreeMap::new(),
        }
    }
}

/// How the plate moves after one layer: up in one or two parts, then back down
/// in one or two parts. Heights in mm, speeds in mm/min, rests in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerMove {
    pub rest_before_cure: f32,
    pub rest_after_cure: f32,
    pub lift: f32,
    pub lift_speed: f32,
    pub lift2: f32,
    pub lift_speed2: f32,
    pub rest_after_lift: f32,
    /// The first part of the way down, from the top.
    pub retract: f32,
    pub retract_speed: f32,
    /// The last part, close to the film.
    pub retract2: f32,
    pub retract_speed2: f32,
}

impl LayerMove {
    pub fn lift_total(&self) -> f32 {
        self.lift + self.lift2
    }
    pub fn two_stage(&self) -> bool {
        self.lift2 > 0.0 || self.retract2 > 0.0
    }
    /// Seconds spent resting and moving, without the exposure.
    pub fn seconds(&self) -> f32 {
        let go = |h: f32, v: f32| if h > 0.0 { h / v.max(1.0) * 60.0 } else { 0.0 };
        self.rest_before_cure + self.rest_after_cure + self.rest_after_lift + go(self.lift, self.lift_speed) + go(self.lift2, self.lift_speed2) + go(self.retract, self.retract_speed) + go(self.retract2, self.retract_speed2)
    }
}

impl ResinProcess {
    /// The rests and moves around a bottom layer or a normal one.
    pub fn layer_move(&self, bottom: bool) -> LayerMove {
        let (lift, lift_speed, lift2, lift_speed2) = if bottom {
            (self.bottom_lift_height, self.bottom_lift_speed, self.bottom_lift_height2.max(0.0), self.bottom_lift_speed2)
        } else {
            (self.lift_height, self.lift_speed, self.lift_height2.max(0.0), self.lift_speed2)
        };
        let total = lift + lift2;
        let retract2 = self.retract_height2.clamp(0.0, total);
        LayerMove {
            rest_before_cure: if bottom { self.bottom_light_off.unwrap_or(self.light_off) } else { self.light_off },
            rest_after_cure: if bottom { self.bottom_wait_after_cure } else { self.wait_after_cure },
            lift,
            lift_speed,
            lift2,
            lift_speed2,
            rest_after_lift: if bottom { self.bottom_wait_after_lift } else { self.wait_after_lift },
            retract: total - retract2,
            retract_speed: self.retract_speed,
            retract2,
            retract_speed2: self.retract_speed2,
        }
    }
}

// ----------------------------------------------------------------- catalogue

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Catalogue {
    pub fdm_printers: Vec<FdmPrinter>,
    pub filaments: Vec<Filament>,
    pub fdm_processes: Vec<FdmProcess>,
    pub resin_printers: Vec<ResinPrinter>,
    pub resins: Vec<ResinMaterial>,
    pub resin_processes: Vec<ResinProcess>,
    /// Support strengths the person saved.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub support_strengths: Vec<SupportStrength>,
    /// Presets the person chose not to see in the lists, as "kind|name".
    pub hidden: Vec<String>,
}

/// Who makes a machine: the first word of its name, when nothing says otherwise.
pub fn maker_of(name: &str) -> String {
    name.split_whitespace().next().unwrap_or("Other").to_string()
}

impl Catalogue {
    pub fn is_hidden(&self, kind: &str, name: &str) -> bool {
        self.hidden.iter().any(|h| h.split_once('|') == Some((kind, name)))
    }

    pub fn set_hidden(&mut self, kind: &str, name: &str, hide: bool) {
        let key = format!("{kind}|{name}");
        self.hidden.retain(|h| *h != key);
        if hide {
            self.hidden.push(key);
        }
    }

    /// A name for a strength that no other has yet, built-in ones included: "Minis", "Minis (2)", ...
    /// `but` is the strength being renamed, which may keep its own.
    pub fn free_strength_name(&self, wanted: &str, but: Option<usize>) -> String {
        let taken = |n: &str| {
            SupportPreset::ALL.iter().any(|k| k.label().eq_ignore_ascii_case(n)) || self.support_strengths.iter().enumerate().any(|(i, s)| Some(i) != but && s.name.eq_ignore_ascii_case(n))
        };
        let wanted = wanted.trim();
        if !taken(wanted) {
            return wanted.to_string();
        }
        (2..).map(|k| format!("{wanted} ({k})")).find(|n| !taken(n)).unwrap_or_else(|| wanted.to_string())
    }

    /// For each name, whether it belongs in a list: not hidden, or the one in use.
    pub fn offered(&self, kind: &str, names: &[String], current: &str) -> Vec<bool> {
        names.iter().map(|n| n == current || !self.is_hidden(kind, n)).collect()
    }

    pub fn builtin() -> Self {
        let fp = |name: &str, x: f32, y: f32, z: f32, fw: Firmware, speed: f32, accel: f32, ret: f32| FdmPrinter {
            name: name.into(),
            bed_x: x,
            bed_y: y,
            height: z,
            firmware: fw,
            max_speed: speed,
            max_accel: accel,
            retract_length: ret,
            ..Default::default()
        };
        let mut delta = fp("Round delta 200", 200.0, 200.0, 300.0, Firmware::Klipper, 300.0, 4000.0, 3.0);
        delta.origin_center = true;
        delta.round_bed = true;
        let mut dual = fp("Dual extruder 300", 300.0, 300.0, 340.0, Firmware::Marlin, 200.0, 2500.0, 1.0);
        dual.extruders = 2;
        let mut big_small = fp("Dual nozzle 0.4 + 0.8, 300", 300.0, 300.0, 340.0, Firmware::Klipper, 300.0, 6000.0, 0.8);
        big_small.extruders = 2;
        big_small.tool_nozzles = vec![0.4, 0.8];
        let mut mm4 = fp("Four-colour changer 256", 256.0, 256.0, 256.0, Firmware::Marlin, 500.0, 8000.0, 0.8);
        mm4.extruders = 4;
        let mut klip = fp("CoreXY Klipper 350", 350.0, 350.0, 340.0, Firmware::Klipper, 500.0, 10000.0, 0.5);
        klip.start_gcode = "PRINT_START BED={bed_temp} NOZZLE={nozzle_temp}".into();
        klip.end_gcode = "PRINT_END".into();
        // Snapmaker U1: four tool heads on a CoreXY, running Klipper.
        let u1 = |name: &str, nozzles: [f32; 4]| {
            let mut p = fp(name, 270.0, 270.0, 270.0, Firmware::Klipper, 500.0, 20000.0, 1.5);
            p.nozzle = nozzles[0];
            p.extruders = 4;
            if nozzles.iter().any(|n| (*n - nozzles[0]).abs() > 1e-4) {
                p.tool_nozzles = nozzles.to_vec();
            }
            p.retract_speed = 30.0;
            p.z_hop = 0.4;
            p.wipe_on_retract = 2.0;
            p.label_objects = true;
            p.start_gcode = U1_START.into();
            p.end_gcode = U1_END.into();
            p.tool_change_gcode = U1_TOOL_CHANGE.into();
            p
        };
        let fdm_printers = vec![
            fp("Bed-slinger 220", 220.0, 220.0, 250.0, Firmware::Marlin, 200.0, 2000.0, 0.8),
            fp("High-speed CoreXY 256", 256.0, 256.0, 256.0, Firmware::Marlin, 500.0, 10000.0, 0.8),
            klip,
            fp("Large format 400", 400.0, 400.0, 450.0, Firmware::Marlin, 200.0, 1500.0, 1.0),
            fp("Bowden classic 235", 235.0, 235.0, 250.0, Firmware::Marlin, 150.0, 1000.0, 5.0),
            delta,
            dual,
            big_small,
            mm4,
            u1("Snapmaker U1 (0.4 nozzle)", [0.4; 4]),
            u1("Snapmaker U1 (0.2 nozzle)", [0.2; 4]),
            u1("Snapmaker U1 (0.6 nozzle)", [0.6; 4]),
            u1("Snapmaker U1 (0.8 nozzle)", [0.8; 4]),
            u1("Snapmaker U1 (0.4 + 0.6 nozzle)", [0.4, 0.4, 0.6, 0.6]),
        ]
        .into_iter()
        .chain(brand_fdm_printers())
        .collect::<Vec<_>>();

        let fl = |name: &str, kind: &str, n1: f32, n: f32, b1: f32, b: f32, fmin: f32, fmax: f32, d: f32, c: [u8; 3], vol: f32| Filament {
            name: name.into(),
            kind: kind.into(),
            nozzle_first: n1,
            nozzle: n,
            bed_first: b1,
            bed: b,
            fan_min: fmin,
            fan_max: fmax,
            density: d,
            color: c,
            max_volumetric: vol,
            ..Default::default()
        };
        let filaments = vec![
            fl("PLA Orange", "PLA", 215.0, 210.0, 60.0, 55.0, 60.0, 100.0, 1.24, [232, 137, 59], 18.0),
            fl("PLA Silk Teal", "PLA", 225.0, 220.0, 60.0, 55.0, 60.0, 100.0, 1.24, [44, 160, 158], 12.0),
            fl("PETG Clear Blue", "PETG", 240.0, 240.0, 80.0, 75.0, 15.0, 50.0, 1.27, [84, 144, 214], 12.0),
            fl("ABS Graphite", "ABS", 255.0, 250.0, 100.0, 100.0, 0.0, 30.0, 1.04, [76, 80, 88], 14.0),
            fl("ASA Sand", "ASA", 260.0, 255.0, 100.0, 100.0, 0.0, 25.0, 1.07, [205, 188, 150], 14.0),
            fl("TPU Flexible Red", "TPU", 230.0, 225.0, 40.0, 35.0, 50.0, 80.0, 1.21, [204, 62, 64], 4.0),
            fl("Nylon Natural", "PA", 275.0, 270.0, 90.0, 85.0, 0.0, 30.0, 1.14, [228, 220, 200], 12.0),
            fl("PC Black", "PC", 275.0, 270.0, 110.0, 110.0, 0.0, 20.0, 1.2, [42, 44, 48], 12.0),
            // Filled and special types. Carbon-filled ones wear brass nozzles: use a hardened one.
            fl("PLA-CF Black", "PLA-CF", 225.0, 220.0, 60.0, 55.0, 60.0, 100.0, 1.29, [48, 50, 54], 15.0),
            fl("PETG-CF Black", "PETG-CF", 250.0, 245.0, 80.0, 75.0, 10.0, 40.0, 1.3, [52, 54, 58], 10.0),
            fl("PA-CF Black", "PA-CF", 290.0, 285.0, 90.0, 90.0, 0.0, 30.0, 1.2, [40, 42, 46], 10.0),
            fl("PC-ABS Grey", "PC-ABS", 270.0, 265.0, 105.0, 100.0, 0.0, 20.0, 1.15, [150, 152, 156], 12.0),
            fl("HIPS White", "HIPS", 240.0, 235.0, 100.0, 100.0, 0.0, 30.0, 1.04, [236, 236, 232], 12.0),
            fl("PVA Natural", "PVA", 215.0, 210.0, 60.0, 55.0, 50.0, 100.0, 1.23, [232, 228, 210], 8.0),
            fl("PP Natural", "PP", 240.0, 235.0, 85.0, 80.0, 20.0, 50.0, 0.9, [230, 230, 224], 10.0),
        ];

        let pr = |name: &str, lh: f32, mult: f32, walls: u32, top: u32, bottom: u32| {
            let base = FdmProcess::default();
            FdmProcess {
                name: name.into(),
                layer_height: lh,
                first_layer_height: (lh + 0.08).clamp(0.2, 0.32),
                walls,
                top_layers: top,
                bottom_layers: bottom,
                speed_outer: base.speed_outer * mult,
                speed_inner: base.speed_inner * mult,
                speed_infill: base.speed_infill * mult,
                speed_solid: base.speed_solid * mult,
                speed_top: base.speed_top * mult,
                ..base
            }
        };
        let fdm_processes = vec![
            pr("0.08 mm Extra fine", 0.08, 0.5, 3, 9, 7),
            pr("0.12 mm Fine", 0.12, 0.65, 3, 7, 5),
            pr("0.16 mm Optimal", 0.16, 0.8, 2, 5, 4),
            pr("0.20 mm Balanced", 0.20, 1.0, 2, 4, 3),
            pr("0.28 mm Draft", 0.28, 1.2, 2, 3, 3),
            FdmProcess {
                name: "0.20 mm Strong (40% infill)".into(),
                walls: 4,
                top_layers: 6,
                bottom_layers: 5,
                infill_density: 40.0,
                infill_pattern: InfillPattern::Cubic,
                ..FdmProcess::default()
            },
            FdmProcess {
                name: "0.20 mm Vase".into(),
                walls: 1,
                top_layers: 0,
                bottom_layers: 4,
                infill_density: 0.0,
                spiral_vase: true,
                ..FdmProcess::default()
            },
        ];

        let rp = |name: &str, rx: u32, ry: u32, sx: f32, sy: f32, h: f32| ResinPrinter {
            name: name.into(),
            res_x: rx,
            res_y: ry,
            size_x: sx,
            size_y: sy,
            height: h,
            ..Default::default()
        };
        let resin_printers = vec![
            rp("Mono 4K, 6.6 inch", 3840, 2400, 143.4, 89.6, 165.0),
            rp("Mono 6K, 7 inch", 5760, 3600, 165.0, 103.0, 180.0),
            rp("Mono 8K, 7.1 inch", 7680, 4320, 165.0, 72.0, 180.0),
            rp("Mono 12K, 9 inch", 11520, 5120, 218.0, 123.0, 250.0),
            rp("Mono 16K, 10 inch", 15120, 6230, 228.0, 128.0, 230.0),
            rp("Large 8K, 15.6 inch", 7680, 4320, 345.0, 194.0, 400.0),
        ]
        .into_iter()
        .chain(brand_resin_printers())
        .collect::<Vec<_>>();
        let rm = |name: &str, exp: f32, bottom: f32, d: f32, c: [u8; 3]| ResinMaterial {
            name: name.into(),
            exposure: exp,
            bottom_exposure: bottom,
            density: d,
            color: c,
            ..Default::default()
        };
        let resins = vec![
            rm("Standard grey", 2.5, 25.0, 1.1, [140, 148, 160]),
            rm("Tough clear", 3.5, 30.0, 1.12, [178, 200, 214]),
            rm("Water-washable white", 2.8, 28.0, 1.08, [226, 226, 222]),
            rm("ABS-like black", 3.0, 30.0, 1.1, [50, 52, 58]),
            rm("High-detail beige", 2.2, 22.0, 1.1, [214, 190, 160]),
            rm("Flexible 40A", 6.0, 45.0, 1.05, [226, 110, 90]),
        ]
        .into_iter()
        .chain(resin_library())
        .collect::<Vec<_>>();
        let resin_processes = vec![
            ResinProcess {
                name: "0.025 mm Ultra detail".into(),
                layer_height: 0.025,
                lift_speed: 60.0,
                ..ResinProcess::default()
            },
            ResinProcess {
                name: "0.035 mm Miniature".into(),
                layer_height: 0.035,
                ..ResinProcess::default()
            },
            ResinProcess::default(),
            ResinProcess {
                name: "0.10 mm Fast draft".into(),
                layer_height: 0.1,
                anti_alias: 2,
                lift_speed: 100.0,
                ..ResinProcess::default()
            },
        ];
        Self {
            fdm_printers,
            filaments,
            fdm_processes,
            resin_printers,
            resins,
            resin_processes,
            support_strengths: Vec::new(),
            hidden: Vec::new(),
        }
    }

    pub fn load() -> Self {
        let mut cat = Self::builtin();
        if let Ok(text) = std::fs::read_to_string(config_dir().join("custom_profiles.json")) {
            if let Ok(user) = serde_json::from_str::<Catalogue>(&text) {
                merge(&mut cat.fdm_printers, user.fdm_printers, |p| p.name.clone());
                merge(&mut cat.filaments, user.filaments, |p| p.name.clone());
                merge(&mut cat.fdm_processes, user.fdm_processes, |p| p.name.clone());
                merge(&mut cat.resin_printers, user.resin_printers, |p| p.name.clone());
                merge(&mut cat.resins, user.resins, |p| p.name.clone());
                merge(&mut cat.resin_processes, user.resin_processes, |p| p.name.clone());
                cat.support_strengths = user.support_strengths;
                cat.hidden = user.hidden;
            }
        }
        cat
    }

    /// Stores only what differs from the built-in list.
    pub fn save_custom(&self) -> Result<(), String> {
        let base = Self::builtin();
        let keep = Catalogue {
            fdm_printers: custom(&self.fdm_printers, &base.fdm_printers, |p| p.name.clone()),
            filaments: custom(&self.filaments, &base.filaments, |p| p.name.clone()),
            fdm_processes: custom(&self.fdm_processes, &base.fdm_processes, |p| p.name.clone()),
            resin_printers: custom(&self.resin_printers, &base.resin_printers, |p| p.name.clone()),
            resins: custom(&self.resins, &base.resins, |p| p.name.clone()),
            resin_processes: custom(&self.resin_processes, &base.resin_processes, |p| p.name.clone()),
            support_strengths: self.support_strengths.clone(),
            hidden: self.hidden.clone(),
        };
        let text = serde_json::to_string_pretty(&keep).map_err(|e| e.to_string())?;
        crate::save::write_private(&config_dir().join("custom_profiles.json"), text.as_bytes())
    }
}

fn merge<T>(into: &mut Vec<T>, more: Vec<T>, name: impl Fn(&T) -> String) {
    for m in more {
        let n = name(&m);
        if let Some(slot) = into.iter_mut().find(|e| name(e) == n) {
            *slot = m;
        } else {
            into.push(m);
        }
    }
}

fn custom<T: Clone + Serialize>(all: &[T], base: &[T], name: impl Fn(&T) -> String) -> Vec<T> {
    all.iter()
        .filter(|a| {
            let n = name(a);
            match base.iter().find(|b| name(b) == n) {
                Some(b) => serde_json::to_string(a).ok() != serde_json::to_string(b).ok(),
                None => true,
            }
        })
        .cloned()
        .collect()
}

pub fn config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("HYBRIDSLICER_CONFIG") {
        return PathBuf::from(d);
    }
    // The unit tests start from an empty folder, so what the person running them has installed
    // or set neither changes a result nor gets written to.
    if cfg!(test) {
        return std::env::temp_dir().join(format!("hybridslicer-tests-{}", std::process::id()));
    }
    #[cfg(target_os = "windows")]
    let base = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    #[cfg(target_os = "macos")]
    let base = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join("Library/Application Support"))
        .unwrap_or_else(|_| PathBuf::from("."));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|_| PathBuf::from("."));
    let dir = base.join("hybridslicer");
    // Up to 0.29 the program was HybridSliceCraft, with its settings in `hybridslicecraft`.
    // The first start under the new name copies them over (the old folder stays, for an older
    // version), so printers, materials and the window come along.
    static TAKEN_OVER: std::sync::Once = std::sync::Once::new();
    TAKEN_OVER.call_once(|| {
        let old = base.join("hybridslicecraft");
        if !dir.exists() && old.is_dir() {
            if let Err(e) = copy_folder(&old, &dir) {
                eprintln!("Couldn't copy the settings of HybridSliceCraft from {}: {e}", old.display());
            }
        }
    });
    dir
}

/// Copies the folder `from` with everything in it to `to`, which must not exist yet. Copies into
/// a folder beside `to` first and renames it, so a copy cut short leaves no half folder behind.
fn copy_folder(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    fn copy(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let (src, dst) = (entry.path(), to.join(entry.file_name()));
            if entry.file_type()?.is_dir() {
                copy(&src, &dst)?;
            } else {
                std::fs::copy(&src, &dst)?;
            }
        }
        Ok(())
    }
    let part = to.with_extension("copying");
    let _ = std::fs::remove_dir_all(&part);
    copy(from, &part).and_then(|_| std::fs::rename(&part, to)).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&part);
    })
}


/// Elegoo, Anycubic and UniFormation machines: screen, build volume, the file each one
/// reads and which way the screen is mirrored. Numbers come from the Open Resin Alliance's
/// printer profiles for DragonFruit (MIT); the screen size is resolution times pixel size. `format` is a file extension: `goo`, `ctb`,
/// or an Anycubic extension such as `pwmx` or, for the newer zip-based type, `pm7m`.
/// The start script for printers that take plain G-code: heat, home, a prime line.
/// `{nozzle_temp-90}` warms the nozzle without oozing while the bed heats.
const PLAIN_START: &str = "G90 ; absolute positions
M82 ; absolute extruder for the prime line
M140 S{bed_temp}
M104 S{nozzle_temp-90}
G28 ; home all axes
M190 S{bed_temp}
M109 S{nozzle_temp}
G92 E0
G1 Z0.3 F600
G1 X5 Y5 F6000
G1 X100 E12 F1200 ; prime line
G92 E0
G1 Z0.6 F600";

/// The same for Prusa printers, which also measure the bed after homing.
const PRUSA_START: &str = "G90 ; absolute positions
M82 ; absolute extruder for the prime line
M140 S{bed_temp}
M104 S{nozzle_temp-90}
G28 ; home all axes
M190 S{bed_temp}
G29 ; measure the bed
M109 S{nozzle_temp}
G92 E0
G1 Z0.3 F600
G1 X5 Y-2 F6000
G1 X100 E12 F1200 ; prime line
G92 E0
G1 Z0.6 F600";

/// Voron printers run a PRINT_START macro of their own (from the build's Klipper config).
const VORON_START: &str = "PRINT_START EXTRUDER={nozzle_temp} BED={bed_temp}";

/// Printers people often own, from the makers' published specifications: bed, height and
/// what the motion system can do. The scripts are short and our own; a maker's own start
/// script (bed meshing, purge routines) can be pasted in under Edit.
pub(crate) fn brand_fdm_printers() -> Vec<FdmPrinter> {
    // (name, bed x, bed y, height, firmware, top speed mm/s, acceleration mm/s², retraction mm)
    const TABLE: &[(&str, f32, f32, f32, Firmware, f32, f32, f32)] = &[
        ("Prusa MK4S", 250.0, 210.0, 220.0, Firmware::Marlin, 300.0, 4000.0, 0.7),
        ("Prusa Core One", 250.0, 220.0, 270.0, Firmware::Marlin, 400.0, 6000.0, 0.7),
        ("Prusa MINI+", 180.0, 180.0, 180.0, Firmware::Marlin, 180.0, 1250.0, 3.2),
        ("Bambu Lab A1", 256.0, 256.0, 256.0, Firmware::Marlin, 500.0, 10000.0, 0.8),
        ("Bambu Lab A1 mini", 180.0, 180.0, 180.0, Firmware::Marlin, 500.0, 10000.0, 0.8),
        ("Bambu Lab P1S", 256.0, 256.0, 256.0, Firmware::Marlin, 500.0, 20000.0, 0.8),
        ("Bambu Lab X1 Carbon", 256.0, 256.0, 256.0, Firmware::Marlin, 500.0, 20000.0, 0.8),
        ("Creality K1", 220.0, 220.0, 250.0, Firmware::Klipper, 600.0, 20000.0, 0.8),
        ("Creality K2 Plus", 350.0, 350.0, 350.0, Firmware::Klipper, 600.0, 30000.0, 0.8),
        ("Creality Ender-3 V3", 220.0, 220.0, 250.0, Firmware::Klipper, 600.0, 20000.0, 0.8),
        ("Elegoo Neptune 4", 225.0, 225.0, 265.0, Firmware::Klipper, 500.0, 12000.0, 0.8),
        ("Anycubic Kobra 3", 250.0, 250.0, 260.0, Firmware::Klipper, 600.0, 20000.0, 0.8),
        ("Qidi Q1 Pro", 245.0, 245.0, 240.0, Firmware::Klipper, 600.0, 20000.0, 0.8),
        ("Qidi Plus4", 305.0, 305.0, 280.0, Firmware::Klipper, 600.0, 20000.0, 0.8),
        ("Sovol SV08", 350.0, 350.0, 345.0, Firmware::Klipper, 700.0, 20000.0, 0.8),
        ("Voron 2.4 350", 350.0, 350.0, 340.0, Firmware::Klipper, 500.0, 10000.0, 0.5),
        ("Voron Trident 300", 300.0, 300.0, 250.0, Firmware::Klipper, 500.0, 10000.0, 0.5),
    ];
    TABLE
        .iter()
        .map(|&(name, x, y, z, firmware, speed, accel, retract)| {
            let mut p = FdmPrinter { name: name.into(), bed_x: x, bed_y: y, height: z, firmware, max_speed: speed, max_accel: accel, retract_length: retract, ..Default::default() };
            p.start_gcode = PLAIN_START.into();
            if name.starts_with("Prusa") {
                p.start_gcode = PRUSA_START.into();
            }
            if name.starts_with("Voron") {
                p.start_gcode = VORON_START.into();
                p.end_gcode = "PRINT_END".into();
            }
            if firmware == Firmware::Klipper {
                p.label_objects = true;
            }
            p
        })
        .collect()
}

fn brand_resin_printers() -> Vec<ResinPrinter> {
    // (maker, name, res_x, res_y, size_x, size_y, height, format, mirror_x, mirror_y)
    const TABLE: &[(&str, &str, u32, u32, f32, f32, f32, &str, bool, bool)] = &[
        ("Anycubic", "Anycubic Photon M3 Max", 6480, 3600, 298.08, 165.60, 300.0, "pm3m", false, true),
        ("Anycubic", "Anycubic Photon M3 Premium", 5760, 3240, 218.88, 123.12, 250.0, "pm3r", false, true),
        ("Anycubic", "Anycubic Photon M3", 4096, 2560, 163.84, 102.40, 180.0, "pm3", false, true),
        ("Anycubic", "Anycubic Photon Mono M7 Max", 6480, 3600, 297.50, 164.00, 300.0, "pm7m", true, false),
        ("Anycubic", "Anycubic Photon Mono M7 Pro", 13312, 5120, 223.64, 126.48, 230.0, "pwsz", true, false),
        ("Anycubic", "Anycubic Photon Mono M7", 13312, 5120, 223.64, 126.48, 230.0, "pm7", false, false),
        ("Anycubic", "Anycubic Photon Mono M5s Pro", 13312, 5120, 223.64, 126.98, 200.0, "m5sp", false, true),
        ("Anycubic", "Anycubic Photon Mono M5s", 11520, 5120, 218.88, 122.88, 200.0, "pm5s", false, true),
        ("Anycubic", "Anycubic Photon Mono M5", 11520, 5120, 218.88, 122.88, 200.0, "pm5", false, true),
        ("Anycubic", "Anycubic Photon Mono 4 Ultra", 9024, 5120, 153.41, 87.04, 165.0, "pm4u", true, false),
        ("Anycubic", "Anycubic Photon Mono 4", 9024, 5120, 153.41, 87.04, 165.0, "pm4n", true, false),
        ("Anycubic", "Anycubic Photon Mono 2", 4096, 2560, 143.36, 89.60, 165.0, "pm3n", true, false),
        ("Anycubic", "Anycubic Photon Mono 4K", 3840, 2400, 134.40, 84.00, 165.0, "pwma", true, false),
        ("Anycubic", "Anycubic Photon Mono", 2560, 1620, 130.56, 82.62, 165.0, "pwmo", true, false),
        ("Anycubic", "Anycubic Photon Mono SE", 2560, 1620, 130.56, 82.62, 160.0, "pwms", true, false),
        ("Anycubic", "Anycubic Photon Mono SQ", 2560, 2400, 128.00, 120.00, 200.0, "pmsq", false, false),
        ("Anycubic", "Anycubic Photon Mono X 6Ks", 5760, 3600, 195.84, 122.40, 200.0, "px6s", false, true),
        ("Anycubic", "Anycubic Photon Mono X 6K / M3 Plus", 5760, 3600, 198.15, 123.84, 245.0, "pwmb", false, false),
        ("Anycubic", "Anycubic Photon Mono X2", 4096, 2560, 196.61, 122.88, 200.0, "pmx2", false, true),
        ("Anycubic", "Anycubic Photon Mono X", 3840, 2400, 192.00, 120.00, 245.0, "pwmx", true, false),
        ("Anycubic", "Anycubic Photon P1 Max", 11520, 8640, 285.70, 214.27, 300.0, "pp1m", true, false),
        ("Anycubic", "Anycubic Photon P1", 13312, 5120, 223.64, 126.98, 230.0, "pp1", true, false),
        ("Anycubic", "Anycubic Photon D2", 2560, 1440, 130.56, 73.44, 165.0, "dl2p", true, false),
        ("Anycubic", "Anycubic Photon Ultra", 1280, 720, 102.40, 57.60, 165.0, "dlp", false, false),
        ("Anycubic", "Anycubic Photon X", 2560, 1600, 192.00, 120.00, 245.0, "pwx", false, false),
        ("Anycubic", "Anycubic Photon S", 2560, 1440, 120.96, 68.04, 165.0, "pws", false, false),
        ("Anycubic", "Anycubic Photon Zero", 854, 480, 98.64, 55.44, 150.0, "pw0", false, false),
        ("Elegoo", "Elegoo Jupiter 2", 15120, 6230, 302.40, 161.98, 300.0, "goo", true, false),
        ("Elegoo", "Elegoo Jupiter SE", 5448, 3064, 277.85, 156.26, 300.0, "ctb", false, true),
        ("Elegoo", "Elegoo Jupiter", 5448, 3064, 277.85, 156.26, 300.0, "ctb", false, false),
        ("Elegoo", "Elegoo Mars 5 Ultra", 8520, 4320, 153.36, 77.76, 165.0, "ctb", false, true),
        ("Elegoo", "Elegoo Mars 5", 4098, 2560, 143.43, 89.60, 165.0, "goo", false, true),
        ("Elegoo", "Elegoo Mars 4 Ultra", 8520, 4320, 153.36, 77.76, 165.0, "ctb", false, true),
        ("Elegoo", "Elegoo Mars 4 Max", 5760, 3600, 195.84, 122.40, 150.0, "goo", true, false),
        ("Elegoo", "Elegoo Mars 4 DLP", 2560, 1440, 132.80, 74.70, 150.0, "goo", true, false),
        ("Elegoo", "Elegoo Mars 4", 8520, 4320, 153.36, 77.76, 175.0, "goo", false, true),
        ("Elegoo", "Elegoo Mars 3 Pro", 4098, 2560, 143.43, 89.60, 175.0, "ctb", false, true),
        ("Elegoo", "Elegoo Mars 3", 4098, 2560, 143.43, 89.60, 175.0, "ctb", false, true),
        ("Elegoo", "Elegoo Mars 2 Pro", 2560, 1620, 130.56, 82.62, 160.0, "ctb", false, false),
        ("Elegoo", "Elegoo Mars 2", 1620, 2560, 82.62, 130.56, 150.0, "ctb", true, false),
        ("Elegoo", "Elegoo Saturn 4 Ultra 16K", 15120, 6230, 211.68, 118.37, 220.0, "ctb", false, true),
        ("Elegoo", "Elegoo Saturn 4 Ultra", 11520, 5120, 218.88, 122.88, 220.0, "ctb", false, true),
        ("Elegoo", "Elegoo Saturn 4", 11520, 5120, 218.88, 122.88, 220.0, "goo", false, true),
        ("Elegoo", "Elegoo Saturn 3 Ultra", 11520, 5120, 218.88, 122.88, 260.0, "ctb", true, false),
        ("Elegoo", "Elegoo Saturn 3", 11520, 5120, 218.88, 122.88, 249.7, "ctb", false, true),
        ("Elegoo", "Elegoo Saturn 2 14K", 13320, 5120, 223.78, 126.98, 250.0, "ctb", true, false),
        ("Elegoo", "Elegoo Saturn 2", 7680, 4320, 218.88, 123.12, 250.0, "ctb", false, true),
        ("UniFormation", "UniFormation GKtwo", 7680, 4320, 228.10, 128.30, 245.0, "ctb", true, false),
        ("UniFormation", "UniFormation GK3", 15120, 6230, 211.68, 118.37, 240.0, "ctb", true, false),
        ("UniFormation", "UniFormation GK3 Pro", 15120, 6230, 211.68, 118.37, 240.0, "ctb", true, false),
        ("UniFormation", "UniFormation GK3 Ultra", 15120, 6230, 302.40, 161.98, 300.0, "ctb", true, false),
        ("Phrozen", "Phrozen Sonic Mighty Revo", 13320, 5120, 223.78, 126.98, 235.0, "ctb", false, false),
        ("Phrozen", "Phrozen Sonic Mighty 12K", 11520, 5120, 218.88, 122.88, 235.0, "ctb", false, false),
        ("Phrozen", "Phrozen Sonic Mighty 8K", 7680, 4320, 218.88, 123.12, 235.0, "ctb", false, false),
        ("Phrozen", "Phrozen Sonic Mini 8K S", 7536, 3240, 165.79, 71.28, 170.0, "ctb", false, false),
        ("Phrozen", "Phrozen Sonic Mini 8K", 7500, 3240, 165.00, 71.28, 180.0, "ctb", false, false),
        ("Prusa", "Prusa SL1S Speed", 2560, 1620, 127.00, 80.00, 150.0, "sl1", false, false),
        ("Prusa", "Prusa SL1", 2560, 1620, 127.00, 80.00, 150.0, "sl1", false, false),
        ("Concepts3D", "Concepts3D Athena II", 11520, 5120, 218.88, 122.88, 235.0, "nanodlp", false, false),
    ];
    TABLE
        .iter()
        .map(|&(maker, name, rx, ry, sx, sy, h, fmt, mx, my)| ResinPrinter {
            name: name.into(),
            maker: maker.into(),
            format: fmt.into(),
            res_x: rx,
            res_y: ry,
            size_x: sx,
            size_y: sy,
            height: h,
            mirror_x: mx,
            mirror_y: my,
            ctb: newer_ctb(name),
            tilting_vat: TILTING.contains(&name),
            goo: if name == "Elegoo Jupiter 2" { GooKind::V5 } else { GooKind::V3 },
            ..Default::default()
        })
        .collect()
}

/// Printers that tilt the vat to peel a layer instead of lifting the plate far.
const TILTING: [&str; 3] = ["Elegoo Saturn 4 Ultra 16K", "Elegoo Saturn 4 Ultra", "Elegoo Mars 5 Ultra"];

/// The `.ctb` kind a printer's own slicer writes; older machines read version 3.
fn newer_ctb(name: &str) -> CtbKind {
    match name {
        "Elegoo Saturn 4 Ultra 16K" | "Elegoo Saturn 4 Ultra" | "Elegoo Saturn 3 Ultra" | "Elegoo Saturn 3" | "Elegoo Saturn 2 14K" | "Elegoo Saturn 2" | "Elegoo Mars 5 Ultra" | "Elegoo Mars 4 Ultra" | "Elegoo Mars 3 Pro" | "Elegoo Mars 3" => CtbKind::V5Encrypted,
        "Elegoo Jupiter SE" | "Elegoo Jupiter" => CtbKind::V5,
        _ => CtbKind::V3,
    }
}

#[cfg(test)]
mod brand_tests {
    use super::*;

    #[test]
    fn bracing_saved_as_on_or_off_still_loads() {
        let load = |json: &str| serde_json::from_str::<ResinProcess>(json).unwrap().bracing;
        assert_eq!(load(r#"{"brace": false}"#), Bracing::Off);
        assert_eq!(load(r#"{"brace": true}"#), Bracing::Light);
        assert_eq!(load(r#"{"bracing": "Full"}"#), Bracing::Full);
        assert_eq!(load("{}"), Bracing::Light);
        let saved = serde_json::to_string(&ResinProcess { bracing: Bracing::Full, ..Default::default() }).unwrap();
        assert_eq!(serde_json::from_str::<ResinProcess>(&saved).unwrap().bracing, Bracing::Full);
    }

    #[test]
    fn brand_printers_are_sane_and_unique() {
        let list = brand_resin_printers();
        assert!(list.iter().any(|p| p.maker == "Elegoo") && list.iter().any(|p| p.maker == "Anycubic"));
        let mut names: Vec<_> = list.iter().map(|p| p.name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), list.len(), "duplicate printer names");
        for p in &list {
            assert!(crate::resin::export::ResinFormat::from_extension(&p.format).is_some(), "{}", p.name);
            let (px, py) = (p.size_x / p.res_x as f32, p.size_y / p.res_y as f32);
            assert!((0.005..0.15).contains(&px) && (0.005..0.15).contains(&py), "{} pixel {px}x{py}", p.name);
        }
    }

    #[test]
    fn the_newer_resin_printers_match_their_specifications() {
        // (name, pixels across, pixels deep, pixel size across and deep in microns, height), as the makers publish them.
        let spec = [
            ("Phrozen Sonic Mighty Revo", 13320, 5120, 16.8, 24.8, 235.0),
            ("Phrozen Sonic Mighty 12K", 11520, 5120, 19.0, 24.0, 235.0),
            ("Phrozen Sonic Mighty 8K", 7680, 4320, 28.5, 28.5, 235.0),
            ("Phrozen Sonic Mini 8K S", 7536, 3240, 22.0, 22.0, 170.0),
            ("Phrozen Sonic Mini 8K", 7500, 3240, 22.0, 22.0, 180.0),
            ("Prusa SL1S Speed", 2560, 1620, 49.6, 49.4, 150.0),
            ("Concepts3D Athena II", 11520, 5120, 19.0, 24.0, 235.0),
            ("Elegoo Saturn 4 Ultra 16K", 15120, 6230, 14.0, 19.0, 220.0),
            ("Elegoo Mars 5 Ultra", 8520, 4320, 18.0, 18.0, 165.0),
            ("UniFormation GK3", 15120, 6230, 14.0, 19.0, 240.0),
            ("UniFormation GKtwo", 7680, 4320, 29.7, 29.7, 245.0),
        ];
        let list = brand_resin_printers();
        for (name, rx, ry, px, py, h) in spec {
            let p = list.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("{name} missing"));
            assert_eq!((p.res_x, p.res_y), (rx, ry), "{name}");
            assert!((p.size_x / rx as f32 * 1000.0 - px).abs() < 0.3 && (p.size_y / ry as f32 * 1000.0 - py).abs() < 0.3, "{name} pixel");
            assert_eq!(p.height, h, "{name}");
        }
    }

    #[test]
    fn every_resin_preset_slices_a_small_part() {
        use crate::resin::{slice, ResinJob};
        let cat = Catalogue::builtin();
        let part = crate::mesh::make_box(glam::Vec3::new(6.0, 5.0, 0.5));
        for printer in &cat.resin_printers {
            let centre = glam::Vec3::new(printer.size_x / 2.0, printer.size_y / 2.0, 0.0);
            let job = ResinJob {
                solid: std::sync::Arc::new(part.transformed(&glam::Mat4::from_translation(centre))),
                negative: Default::default(),
                printer: printer.clone(),
                material: cat.resins[0].clone(),
                process: ResinProcess { layer_height: 0.1, bottom_layers: 1, ..Default::default() },
                name: "part".into(),
            };
            let res = slice(&job, None, &crate::slicing::Progress::default()).unwrap();
            assert_eq!(res.layers.len(), 5, "{}", printer.name);
            let area = res.stats[2].area_mm2;
            assert!((area - 30.0).abs() < 1.5, "{}: {area} mm²", printer.name);
        }
    }

    #[test]
    fn the_brand_filament_printers_match_their_specifications() {
        // (name, bed x, bed y, height, firmware), as the makers publish them.
        let spec = [
            ("Prusa MK4S", 250.0, 210.0, 220.0, Firmware::Marlin),
            ("Prusa Core One", 250.0, 220.0, 270.0, Firmware::Marlin),
            ("Prusa MINI+", 180.0, 180.0, 180.0, Firmware::Marlin),
            ("Bambu Lab A1", 256.0, 256.0, 256.0, Firmware::Marlin),
            ("Bambu Lab A1 mini", 180.0, 180.0, 180.0, Firmware::Marlin),
            ("Bambu Lab P1S", 256.0, 256.0, 256.0, Firmware::Marlin),
            ("Bambu Lab X1 Carbon", 256.0, 256.0, 256.0, Firmware::Marlin),
            ("Creality K1", 220.0, 220.0, 250.0, Firmware::Klipper),
            ("Creality K2 Plus", 350.0, 350.0, 350.0, Firmware::Klipper),
            ("Creality Ender-3 V3", 220.0, 220.0, 250.0, Firmware::Klipper),
            ("Elegoo Neptune 4", 225.0, 225.0, 265.0, Firmware::Klipper),
            ("Anycubic Kobra 3", 250.0, 250.0, 260.0, Firmware::Klipper),
            ("Qidi Q1 Pro", 245.0, 245.0, 240.0, Firmware::Klipper),
            ("Qidi Plus4", 305.0, 305.0, 280.0, Firmware::Klipper),
            ("Sovol SV08", 350.0, 350.0, 345.0, Firmware::Klipper),
            ("Voron 2.4 350", 350.0, 350.0, 340.0, Firmware::Klipper),
            ("Voron Trident 300", 300.0, 300.0, 250.0, Firmware::Klipper),
        ];
        let list = brand_fdm_printers();
        assert_eq!(list.len(), spec.len());
        let cat = Catalogue::builtin();
        for (name, x, y, z, fw) in spec {
            let p = list.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("{name} missing"));
            assert_eq!((p.bed_x, p.bed_y, p.height, p.firmware), (x, y, z, fw), "{name}");
            assert!(!p.start_gcode.is_empty() && p.nozzle == 0.4, "{name}");
            assert_eq!(cat.fdm_printers.iter().filter(|q| q.name == name).count(), 1, "{name} once in the list");
        }
        for kind in ["PLA-CF", "PETG-CF", "PA-CF", "PC-ABS", "HIPS", "PVA", "PP"] {
            let f = cat.filaments.iter().find(|f| f.kind == kind).unwrap_or_else(|| panic!("no {kind}"));
            assert!((180.0..=300.0).contains(&f.nozzle) && f.density > 0.8 && f.density < 1.5 && f.max_volumetric > 0.0, "{}", f.name);
        }
    }

    #[test]
    fn resin_library_fits_the_built_in_printers() {
        let lib = resin_library();
        let printers = brand_resin_printers();
        assert_eq!(lib.len(), 1572);
        let mut names: Vec<&str> = lib.iter().map(|m| m.name.as_str()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), lib.len(), "duplicate resin names");
        for m in &lib {
            assert_eq!(m.printers.len(), 1, "{}", m.name);
            assert!(printers.iter().any(|p| p.name == m.printers[0]), "{} names an unknown printer", m.name);
            assert!((1.0..=30.0).contains(&m.exposure), "{} exposure {}", m.name, m.exposure);
            assert!((10.0..=150.0).contains(&m.bottom_exposure) && m.bottom_exposure > m.exposure, "{} bottom exposure {}", m.name, m.bottom_exposure);
            assert!((m.layer_height - 0.05).abs() < 1e-6, "{}", m.name);
            assert!(m.cost_per_litre > 0.0 && m.name.starts_with("Siraya Tech "), "{}", m.name);
        }
        // Each printer in the library gets about three dozen resins.
        let on = |p: &str| lib.iter().filter(|m| m.fits(p)).count();
        assert_eq!(on("Elegoo Saturn 4 Ultra"), 36);
        assert_eq!(on("UniFormation GK3"), 36);
        assert_eq!(on("Anycubic Photon Mono X 6K / M3 Plus"), 36);
        assert_eq!(lib.iter().map(|m| &m.printers[0]).collect::<std::collections::BTreeSet<_>>().len(), 44);
        assert_eq!(on("Anycubic Photon Zero"), 0);
    }

    #[test]
    fn a_library_resin_follows_the_printer() {
        let cat = Catalogue::builtin();
        let m = cat.resins.iter().find(|m| m.name == "Siraya Tech Fast (Navy Grey) · Elegoo Saturn 4").unwrap();
        assert_eq!(m.short_name("Elegoo Saturn 4"), "Siraya Tech Fast (Navy Grey)");
        let other = m.for_printer(&cat.resins, "Anycubic Photon Mono M7").unwrap();
        assert_eq!(other.name, "Siraya Tech Fast (Navy Grey) · Anycubic Photon Mono M7");
        assert!(m.for_printer(&cat.resins, "Anycubic Photon Zero").is_none());
        // The general resins stay on offer for every printer.
        let grey = &cat.resins[0];
        assert!(grey.printers.is_empty() && grey.fits("Anycubic Photon Zero"));
        assert_eq!(grey.short_name("Anycubic Photon Zero"), "Standard grey");
    }
}

#[cfg(test)]
mod rename_tests {
    #[test]
    fn a_copied_folder_holds_everything_and_leaves_no_part_behind() {
        let root = std::env::temp_dir().join(format!("hybridslicer-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = root.join("hybridslicecraft");
        std::fs::create_dir_all(old.join("printers")).unwrap();
        std::fs::write(old.join("config.toml"), "schema_version = 1\n").unwrap();
        std::fs::write(old.join("printers/mine.json"), "{}").unwrap();
        let new = root.join("hybridslicer");
        super::copy_folder(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("config.toml")).unwrap(), "schema_version = 1\n");
        assert_eq!(std::fs::read_to_string(new.join("printers/mine.json")).unwrap(), "{}");
        assert!(old.join("config.toml").exists(), "the old folder stays");
        assert!(!root.join("hybridslicer.copying").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_support_strength_survives_its_file_and_keeps_to_its_own_settings() {
        use super::*;
        let mine = ResinProcess { tip_diameter: 0.45, brace_pattern: BracePattern::Cross, base_disc: 0.7, raft: false, layer_height: 0.03, ..Default::default() };
        let mut s = SupportStrength::of("Minis", &mine);
        assert_eq!(s.settings.len(), STRENGTH_FIELDS.len(), "every name in the list is a setting");
        s.settings.insert("from_the_future".into(), 7.into());
        let back = SupportStrength::from_file(&s.to_file().unwrap()).unwrap();
        assert_eq!(back, s, "nothing is lost, not even a setting this version doesn't know");
        let mut p = ResinProcess::default();
        back.apply(&mut p);
        assert!(back.matches(&p) && back.matches(&mine));
        assert_eq!((p.tip_diameter, p.brace_pattern, p.base_disc), (0.45, BracePattern::Cross, 0.7));
        assert!(p.raft && p.layer_height == 0.05, "the raft and the layers are left alone");
        // Other files are refused.
        let text = s.to_file().unwrap();
        assert!(SupportStrength::from_file("{}").is_err());
        assert!(SupportStrength::from_file(&text.replace("\"version\": 1", "\"version\": 2")).is_err());
        assert!(SupportStrength::from_file(&text.replace("\"Cross\"", "\"Knitted\"")).is_err());
    }

    #[test]
    fn processes_saved_before_the_new_support_settings_load_with_todays_values() {
        use super::*;
        let old: ResinProcess = serde_json::from_str(r#"{"name": "Old", "raft_type": "Wall", "brace": true, "tip_diameter": 0.4}"#).unwrap();
        assert_eq!((old.raft_type, old.bracing, old.tip_diameter), (RaftType::Wall, Bracing::Light, 0.4));
        assert_eq!((old.branch_count, old.branch_lean, old.base_cone, old.brace_reach, old.raft_wall_thickness), (5, 45.0, 0.8, 18.0, 1.2));
    }
}
