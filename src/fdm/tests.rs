//! End-to-end checks of the filament slicer. The key test reads the finished
//! G-code the way a printer would and compares the plastic used with the model.

use super::*;
use crate::mesh::{make_box, make_cylinder, make_frustum, Mesh};
use crate::profiles::*;
use glam::{Mat4, Vec3};

fn job(mesh: Mesh, process: FdmProcess) -> FdmJob {
    let cat = Catalogue::builtin();
    FdmJob {
        objects: vec![JobObject {
            name: "test".into(),
            mesh,
            extruder: 0,
            infill_extruder: None,
            flow: 1.0,
            infill: None,
            walls: None,
            ..Default::default()
        }],
        printer: cat.fdm_printers[0].clone(),
        filaments: vec![cat.filaments[0].clone()],
        mixes: Vec::new(),
        process,
        z_changes: Vec::new(),
        layer_actions: Vec::new(),
        thumbnails: Vec::new(),
    }
}

fn centered(m: Mesh) -> Mesh {
    m.transformed(&Mat4::from_translation(Vec3::new(90.0, 90.0, 0.0)))
}

/// Reads G-code like a printer does: tracks position and total extrusion.
fn replay(gcode: &str) -> (f64, Vec3, Vec3, f64) {
    let mut pos = [0f64; 4];
    let mut relative_e = false;
    let mut e_total = 0.0;
    let mut mn = Vec3::splat(f32::MAX);
    let mut mx = Vec3::splat(f32::MIN);
    let mut z_max = 0.0;
    for line in gcode.lines() {
        let line = line.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut words = line.split_whitespace();
        let cmd = words.next().unwrap();
        match cmd {
            "M83" => relative_e = true,
            "M82" => relative_e = false,
            "G92" => {
                for w in words {
                    if let Some(v) = w.strip_prefix('E') {
                        pos[3] = v.parse().unwrap_or(0.0);
                    }
                }
            }
            "G0" | "G1" | "G2" | "G3" => {
                let mut e = None;
                for w in words {
                    let (k, v) = w.split_at(1);
                    let v: f64 = v.parse().unwrap_or(0.0);
                    match k {
                        "X" => pos[0] = v,
                        "Y" => pos[1] = v,
                        "Z" => pos[2] = v,
                        "E" => e = Some(v),
                        _ => {}
                    }
                }
                if let Some(v) = e {
                    let d = if relative_e { v } else { v - pos[3] };
                    pos[3] = if relative_e { pos[3] + v } else { v };
                    if pos[2] > 0.0 {
                        e_total += d;
                        if d > 0.0 {
                            let p = Vec3::new(pos[0] as f32, pos[1] as f32, pos[2] as f32);
                            mn = mn.min(p);
                            mx = mx.max(p);
                        }
                    }
                }
                if pos[2] > z_max {
                    z_max = pos[2];
                }
            }
            _ => {}
        }
    }
    (e_total, mn, mx, z_max)
}

#[test]
fn solid_cube_uses_the_right_amount_of_plastic() {
    let mut p = FdmProcess::default();
    p.infill_density = 100.0;
    p.infill_pattern = InfillPattern::Rectilinear;
    p.skirt_loops = 0;
    p.elephant_foot = 0.0;
    let mut j = job(centered(make_box(Vec3::splat(20.0))), p);
    // Remove the prime line from the count.
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    let (e_mm, mn, mx, z_top) = replay(&r.gcode);
    let f = &j.filaments[0];
    let area = std::f64::consts::PI * (f.diameter as f64).powi(2) / 4.0;
    let volume = e_mm * area / f.flow as f64;
    // 20 mm cube = 8000 mm³. A slicer should land within a few percent.
    assert!((volume - 8000.0).abs() / 8000.0 < 0.08, "plastic used {volume:.0} mm³");
    assert!(mn.x >= 90.0 && mn.y >= 90.0, "{mn:?}");
    assert!(mx.x <= 110.0 && mx.y <= 110.0, "{mx:?}");
    assert!((z_top - 20.0).abs() < 1.0, "z top {z_top}");
    assert_eq!(r.layers.len(), 100);
    assert!(r.total_time > 0.0);
    let sum: f32 = r.time_by_feature.iter().sum();
    assert!(sum <= r.total_time + 1.0);
}

#[test]
fn thumbnails_go_where_the_printer_screens_look_for_them() {
    let mut j = job(centered(make_box(Vec3::splat(10.0))), FdmProcess::default());
    let plain = slice(&j, &Progress::default()).unwrap().gcode;
    let specs = thumbnails::parse_specs("32x24/BTT_TFT, 48x48/PNG, 64x64/QOI");
    j.thumbnails = specs.iter().map(|s| thumbnails::Thumbnail { width: s.width, height: s.height, format: s.format, rgb: vec![90; (s.width * s.height * 3) as usize] }).collect();
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    // BTT's picture is the first thing in the file, the others sit in the header before any move.
    assert!(g.starts_with(";00200018\r\n"), "{}", &g[..40]);
    let first_move = g.find("\nG1 ").unwrap();
    for tag in ["; thumbnail begin 48x48 ", "; thumbnail_QOI begin 64x64 "] {
        assert!(g.find(tag).is_some_and(|at| at < first_move), "{tag}");
    }
    // Cut the pictures out again and the file is the same as without them.
    let mut rest = g[g.find("; bigtree thumbnail end\r\n\r\n").unwrap() + 27..].to_string();
    for tag in ["thumbnail", "thumbnail_QOI"] {
        let a = rest.find(&format!(";\n; {tag} begin ")).unwrap();
        let end = format!("; {tag} end\n;\n");
        let b = rest.find(&end).unwrap() + end.len();
        rest.replace_range(a..b, "");
    }
    assert_eq!(rest, plain);
}

#[test]
fn hollow_print_has_every_feature() {
    let j = job(centered(make_cylinder(15.0, 20.0, 64)), FdmProcess::default());
    let r = slice(&j, &Progress::default()).unwrap();
    for f in [
        Feature::OuterWall,
        Feature::InnerWall,
        Feature::SparseInfill,
        Feature::TopSurface,
        Feature::BottomSurface,
        Feature::Skirt,
    ] {
        assert!(r.segs.iter().any(|s| s.feature == f as u32), "missing {f:?}");
    }
    // Sparse fill must weigh far less than solid.
    let (e_mm, _, _, _) = replay(&r.gcode);
    let area = std::f64::consts::PI * 1.75f64.powi(2) / 4.0;
    let full = std::f64::consts::PI * 225.0 * 20.0;
    assert!(e_mm * area < full * 0.75, "{:.0} vs {full:.0}", e_mm * area);
}

#[test]
fn all_infill_patterns_produce_a_print() {
    for pattern in InfillPattern::ALL {
        let mut p = FdmProcess::default();
        p.infill_pattern = pattern;
        let j = job(centered(make_box(Vec3::new(20.0, 20.0, 6.0))), p);
        let r = slice(&j, &Progress::default()).unwrap();
        assert!(
            r.segs.iter().any(|s| s.feature == Feature::SparseInfill as u32),
            "{pattern:?} has no infill"
        );
    }
}

fn table() -> Mesh {
    let mut t = make_box(Vec3::new(40.0, 40.0, 3.0));
    for v in &mut t.v {
        v.z += 12.0;
    }
    let leg = make_box(Vec3::new(10.0, 10.0, 12.0)).transformed(&Mat4::from_translation(Vec3::new(15.0, 15.0, 0.0)));
    t.append(&leg);
    t
}

#[test]
fn supports_appear_under_overhangs() {
    for kind in [SupportKind::Normal, SupportKind::Tree, SupportKind::Organic] {
        let mut p = FdmProcess::default();
        p.support = kind;
        let j = job(centered(table()), p);
        let r = slice(&j, &Progress::default()).unwrap();
        assert!(
            r.segs.iter().any(|s| s.feature == Feature::Support as u32),
            "{kind:?} made no support"
        );
    }
    let j = job(centered(table()), FdmProcess::default());
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(!r.segs.iter().any(|s| s.feature == Feature::Support as u32));
    assert!(r.segs.iter().any(|s| s.feature == Feature::Bridge as u32));
}

#[test]
fn options_all_run() {
    let variants: Vec<fn(&mut FdmProcess)> = vec![
        |p| p.brim_width = 5.0,
        |p| p.raft_layers = 3,
        |p| p.ironing = true,
        |p| p.fuzzy_skin = true,
        |p| p.spiral_vase = true,
        |p| p.adaptive_layers = true,
        |p| p.outer_wall_first = true,
        |p| p.seam = SeamMode::Random,
        |p| p.seam = SeamMode::Back,
        |p| p.seam = SeamMode::Nearest,
        |p| p.top_pattern = SurfacePattern::Concentric,
    ];
    for (i, v) in variants.iter().enumerate() {
        let mut p = FdmProcess::default();
        v(&mut p);
        let j = job(centered(make_cylinder(10.0, 8.0, 48)), p);
        let r = slice(&j, &Progress::default()).unwrap_or_else(|e| panic!("variant {i}: {e}"));
        assert!(r.gcode.len() > 200, "variant {i}");
    }
}

#[test]
fn vase_rises_continuously() {
    let mut p = FdmProcess::default();
    p.spiral_vase = true;
    p.bottom_layers = 2;
    p.walls = 1;
    p.infill_density = 0.0;
    p.top_layers = 0;
    let j = job(centered(make_cylinder(15.0, 10.0, 64)), p);
    let r = slice(&j, &Progress::default()).unwrap();
    let spiral: Vec<f32> = r
        .segs
        .iter()
        .filter(|s| s.layer >= 5 && s.feature == Feature::OuterWall as u32)
        .map(|s| s.b[2])
        .collect();
    assert!(spiral.len() > 100);
    let rising = spiral.windows(2).filter(|w| w[1] >= w[0]).count();
    assert!(rising as f32 / spiral.len() as f32 > 0.98);
}

#[test]
fn two_filaments_change_tools() {
    let cat = Catalogue::builtin();
    let mut j = job(
        make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(40.0, 40.0, 0.0))),
        FdmProcess::default(),
    );
    j.printer = cat.fdm_printers.iter().find(|p| p.extruders == 2).unwrap().clone();
    j.filaments = vec![cat.filaments[0].clone(), cat.filaments[1].clone()];
    j.objects.push(JobObject {
        name: "second".into(),
        mesh: make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(70.0, 40.0, 0.0))),
        extruder: 1,
        infill_extruder: None,
        flow: 1.0,
        infill: None,
        walls: None,
        ..Default::default()
    });
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.tool_changes > 10, "{}", r.tool_changes);
    assert!(r.gcode.contains("\nT1\n"));
    assert!(r.gcode.contains("\nT0\n"));
    assert!(r.segs.iter().any(|s| s.feature == Feature::PrimeTower as u32));
    assert!(r.filament_g[0] > 0.0 && r.filament_g[1] > 0.0);
}

#[test]
fn arc_fitting_keeps_the_plastic_amount() {
    let mut j = job(centered(make_cylinder(20.0, 3.0, 256)), FdmProcess::default());
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    let lines = slice(&j, &Progress::default()).unwrap();
    j.printer.arc_fitting = true;
    let arcs = slice(&j, &Progress::default()).unwrap();
    assert!(arcs.gcode.contains("\nG3 ") || arcs.gcode.contains("\nG2 "));
    assert!(arcs.gcode.len() < lines.gcode.len());
    let (a, _, _, _) = replay(&lines.gcode);
    let (b, _, _, _) = replay(&arcs.gcode);
    assert!((a - b).abs() / a < 0.002, "{a} vs {b}");
}

#[test]
fn bad_settings_are_refused_not_crashed() {
    let mut p = FdmProcess::default();
    p.layer_height = 0.0;
    assert!(slice(&job(centered(make_box(Vec3::splat(5.0))), p), &Progress::default()).is_err());
    let mut p = FdmProcess::default();
    p.line_width = 0.1;
    assert!(slice(&job(centered(make_box(Vec3::splat(5.0))), p), &Progress::default()).is_err());
    assert!(slice(&job(Mesh::default(), FdmProcess::default()), &Progress::default()).is_err());
}

#[test]
fn cancel_stops_work() {
    let pr = Progress::default();
    pr.cancel();
    let j = job(centered(make_box(Vec3::splat(20.0))), FdmProcess::default());
    assert!(slice(&j, &pr).is_err());
}

#[test]
fn calibration_tests_really_change_settings_as_they_rise() {
    use crate::shapes;
    let f = Filament::default();
    let run = |c: shapes::Calibration| {
        let mut x = 30.0;
        let objects: Vec<JobObject> = c
            .parts
            .iter()
            .map(|p| {
                let (a, b) = p.mesh.bounds();
                let m = p.mesh.transformed(&Mat4::from_translation(Vec3::new(x - a.x, 40.0 - a.y, -a.z)));
                x += b.x - a.x + 5.0;
                JobObject {
                    name: p.name.clone(),
                    mesh: m,
                    extruder: 0,
                    infill_extruder: None,
                    flow: p.flow,
                    infill: p.infill,
                    walls: p.walls,
                    ..Default::default()
                }
            })
            .collect();
        let mut j = job(Mesh::default(), FdmProcess::default());
        j.printer.bed_x = 400.0;
        j.printer.bed_y = 400.0;
        j.objects = objects;
        j.z_changes = c.z_changes;
        slice(&j, &Progress::default()).unwrap()
    };
    let t = run(shapes::temperature_tower(&f));
    assert!(t.gcode.matches("; calibration step").count() >= 7);
    let r = run(shapes::retraction_test(0.8));
    assert!(r.gcode.matches("; calibration: retraction").count() >= 8);
    let p = run(shapes::pressure_advance_tower(0.1));
    assert!(p.gcode.matches("M900 K").count() >= 30);
    let fl = run(shapes::flow_test());
    let flows: Vec<f32> = fl.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32 && s.layer > 2).map(|s| s.flow / s.speed).collect();
    let (lo, hi) = flows.iter().fold((f32::MAX, 0f32), |(a, b), v| (a.min(*v), b.max(*v)));
    assert!(hi / lo > 1.15, "flow should differ between slabs: {lo} {hi}");
    run(shapes::first_layer_test());
    let v = run(shapes::max_volumetric_tower(5.0));
    assert!(v.gcode.matches("; calibration: ").count() >= 10);
    let s = run(shapes::speed_ripple_tower(60.0));
    assert!(s.gcode.contains("; calibration: 240 mm/s"));
}

#[test]
fn awkward_models_slice_or_explain() {
    // Flat as paper: refused politely.
    let flat = Mesh {
        v: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
        t: vec![[0, 1, 2]],
    };
    assert!(slice(&job(flat, FdmProcess::default()), &Progress::default()).is_err());
    // Thinner than a wall: the sliver still prints as thin lines.
    let sliver = centered(make_box(Vec3::new(0.5, 30.0, 5.0)));
    let r = slice(&job(sliver, FdmProcess::default()), &Progress::default()).unwrap();
    assert!(r.segs.iter().any(|s| s.feature != Feature::Travel as u32 && s.feature != Feature::Skirt as u32));
    // A surface with a piece missing still produces a print and a warning.
    let mut open = centered(make_box(Vec3::splat(10.0)));
    open.t.remove(5);
    let r = slice(&job(open, FdmProcess::default()), &Progress::default()).unwrap();
    assert!(!r.warnings.is_empty());
    assert!(r.segs.iter().any(|s| s.feature == Feature::OuterWall as u32));
    // Far off the bed: a warning, not a crash.
    let away = make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(900.0, 0.0, 0.0)));
    let r = slice(&job(away, FdmProcess::default()), &Progress::default()).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("outside")));
    // Interior walls and many small bits together.
    let mut many = make_box(Vec3::splat(4.0));
    for i in 1..30 {
        many.append(&make_box(Vec3::splat(4.0)).transformed(&Mat4::from_translation(Vec3::new(i as f32 * 5.0, 0.0, 0.0))));
    }
    let many = many.transformed(&Mat4::from_translation(Vec3::new(20.0, 50.0, 0.0)));
    let r = slice(&job(many, FdmProcess::default()), &Progress::default()).unwrap();
    assert!(r.layers.len() >= 19);
}

fn two_nozzle_job() -> FdmJob {
    let cat = Catalogue::builtin();
    let mut p = FdmProcess::default();
    p.infill_density = 100.0;
    p.infill_pattern = InfillPattern::Rectilinear;
    p.skirt_loops = 0;
    p.elephant_foot = 0.0;
    p.prime_tower = false;
    let mut j = job(Mesh::default(), p);
    j.printer = cat.fdm_printers.iter().find(|p| p.mixed_nozzles()).unwrap().clone();
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    j.filaments = vec![cat.filaments[0].clone(), cat.filaments[1].clone()];
    j
}

#[test]
fn each_model_prints_with_its_own_nozzle_size() {
    let mut j = two_nozzle_job();
    for (tool, x) in [(0usize, 60.0f32), (1, 120.0)] {
        j.objects.push(JobObject {
            name: format!("cube {tool}"),
            mesh: make_box(Vec3::splat(20.0)).transformed(&Mat4::from_translation(Vec3::new(x, 80.0, 0.0))),
            extruder: tool,
            infill_extruder: None,
            flow: 1.0,
            infill: None,
            walls: None,
            ..Default::default()
        });
    }
    let r = slice(&j, &Progress::default()).unwrap();
    let width = |tool: u32| {
        let w: Vec<f32> = r.segs.iter().filter(|s| s.tool == tool && s.feature == Feature::OuterWall as u32 && s.layer > 3).map(|s| s.width).collect();
        w.iter().sum::<f32>() / w.len().max(1) as f32
    };
    let (small, big) = (width(0), width(1));
    assert!((big / small - 2.0).abs() < 0.05, "outer walls {small} vs {big}");
    // Both cubes still get exactly their volume of plastic.
    let (e_mm, _, _, _) = replay(&r.gcode);
    let area = std::f64::consts::PI * 1.75f64.powi(2) / 4.0;
    let volume = e_mm * area / j.filaments[0].flow as f64;
    assert!((volume - 16000.0).abs() / 16000.0 < 0.08, "plastic used {volume:.0} mm³");
    // The big nozzle needs far fewer lines for the same cube.
    let lines = |tool: u32| r.segs.iter().filter(|s| s.tool == tool && s.feature != Feature::Travel as u32).count();
    assert!(lines(1) * 3 < lines(0) * 2, "{} vs {}", lines(0), lines(1));
}

#[test]
fn infill_can_use_the_big_nozzle_while_walls_keep_the_fine_one() {
    let mut j = two_nozzle_job();
    j.process.infill_density = 20.0;
    j.objects.push(JobObject {
        name: "cube".into(),
        mesh: centered(make_box(Vec3::new(30.0, 30.0, 10.0))),
        extruder: 0,
        infill_extruder: Some(1),
        flow: 1.0,
        infill: None,
        walls: None,
        ..Default::default()
    });
    let r = slice(&j, &Progress::default()).unwrap();
    let sparse: Vec<_> = r.segs.iter().filter(|s| s.feature == Feature::SparseInfill as u32).collect();
    assert!(!sparse.is_empty());
    assert!(sparse.iter().all(|s| s.tool == 1), "sparse infill must come from tool 2");
    assert!(sparse.iter().all(|s| (s.width - 0.9).abs() < 0.01), "big-nozzle infill lines are twice as wide");
    let walls: Vec<_> = r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32).collect();
    assert!(walls.iter().all(|s| s.tool == 0));
    assert!(r.tool_changes >= 10, "{}", r.tool_changes);
    assert!(r.gcode.contains("\nT1\n") && r.gcode.contains("\nT0\n"));
    assert!(r.filament_g[1] > 0.0);
}

#[test]
fn thick_layers_on_a_small_nozzle_are_flagged() {
    let mut j = two_nozzle_job();
    j.printer.tool_nozzles = vec![0.25, 0.8];
    j.process.layer_height = 0.28;
    j.objects.push(JobObject {
        name: "cube".into(),
        mesh: centered(make_box(Vec3::splat(10.0))),
        extruder: 0,
        infill_extruder: None,
        flow: 1.0,
        infill: None,
        walls: None,
        ..Default::default()
    });
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("0.25 mm nozzle")), "{:?}", r.warnings);
}

#[test]
fn brim_type_picks_where_the_brim_goes() {
    use crate::profiles::BrimType;
    let count = |t: BrimType| {
        let mut p = FdmProcess::default();
        p.brim_width = 3.0;
        p.brim_type = t;
        let j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), p);
        let r = slice(&j, &Progress::default()).unwrap();
        r.segs.iter().filter(|s| s.feature == Feature::Brim as u32).count()
    };
    assert!(count(BrimType::Outer) > 0);
    assert_eq!(count(BrimType::Inner), 0, "a solid box has no holes to fill");
    assert!(count(BrimType::Both) >= count(BrimType::Outer));
}

#[test]
fn each_model_can_have_its_own_brim() {
    // Two 20 mm cubes: A spans x 60..80, B spans x 80 + gap .. 100 + gap.
    let run = |plate: f32, a: Option<f32>, b: Option<f32>, gap: f32| {
        let mut p = FdmProcess::default();
        p.brim_width = plate;
        let cube = |x: f32| make_box(Vec3::new(20.0, 20.0, 4.0)).transformed(&Mat4::from_translation(Vec3::new(x, 90.0, 0.0)));
        let mut j = job(cube(60.0), p);
        j.objects[0].brim = a;
        j.objects.push(JobObject { name: "b".into(), mesh: cube(80.0 + gap), flow: 1.0, brim: b, ..Default::default() });
        let r = slice(&j, &Progress::default()).unwrap();
        let brim: Vec<PreviewSeg> = r.segs.iter().filter(|s| s.feature == Feature::Brim as u32).copied().collect();
        // Brim plastic laid nearer to A's middle (x 70) than to B's, and the other way round.
        let length = |near_a: bool| -> f32 {
            let mid_b = 90.0 + gap;
            brim.iter()
                .filter(|s| {
                    let x = (s.a[0] + s.b[0]) / 2.0;
                    ((x - 70.0).abs() < (x - mid_b).abs()) == near_a
                })
                .map(|s| ((s.b[0] - s.a[0]).powi(2) + (s.b[1] - s.a[1]).powi(2)).sqrt())
                .sum()
        };
        (length(true), length(false), brim)
    };
    // No brim in the print settings, 5 mm on A only.
    let (a, b, _) = run(0.0, Some(5.0), None, 40.0);
    assert!(a > 100.0 && b == 0.0, "A {a} mm, B {b} mm");
    // A 5 mm brim for the plate, none on B.
    let (a, b, _) = run(5.0, None, Some(0.0), 40.0);
    assert!(a > 100.0 && b == 0.0, "A {a} mm, B {b} mm");
    // The same width on both, given or not, is the plate's brim exactly.
    let (_, _, plate) = run(5.0, None, None, 40.0);
    let (_, _, own) = run(0.0, Some(5.0), Some(5.0), 40.0);
    assert_eq!(plate.len(), own.len());
    assert!(plate.iter().zip(&own).all(|(x, y)| x.a == y.a && x.b == y.b));
    // Only 2 mm apart: A's brim stops short of B, its lines' edges clear of B's first layer.
    let (a, _, brim) = run(0.0, Some(5.0), None, 2.0);
    assert!(a > 50.0);
    let to_b = |at: [f32; 3]| {
        let dx = (82.0 - at[0]).max(at[0] - 102.0).max(0.0);
        let dy = (90.0 - at[1]).max(at[1] - 110.0).max(0.0);
        (dx * dx + dy * dy).sqrt()
    };
    for s in &brim {
        for at in [s.a, s.b] {
            assert!(to_b(at) > s.width / 2.0, "brim at {at:?} runs into B");
        }
    }
}

#[test]
fn fuzzy_skin_modes_run() {
    use crate::profiles::FuzzyMode;
    for m in FuzzyMode::ALL {
        let mut p = FdmProcess::default();
        p.fuzzy_skin = true;
        p.fuzzy_mode = m;
        let j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), p);
        slice(&j, &Progress::default()).unwrap();
    }
}

#[test]
fn wall_order_options_keep_the_plastic_amount() {
    let amount = |f: fn(&mut FdmProcess)| {
        let mut p = FdmProcess::default();
        p.walls = 3;
        f(&mut p);
        let j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), p);
        slice(&j, &Progress::default()).unwrap().filament_mm[0]
    };
    let base = amount(|_| {});
    for f in [
        (|p: &mut FdmProcess| p.inner_outer_inner = true) as fn(&mut FdmProcess),
        |p| p.reverse_walls = true,
    ] {
        let v = amount(f);
        assert!((v - base).abs() / base < 0.02, "{v} vs {base}");
    }
}

#[test]
fn objects_are_labelled_and_the_shaper_is_set() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), FdmProcess::default());
    j.printer.firmware = crate::profiles::Firmware::Klipper;
    j.printer.label_objects = true;
    j.printer.shaper_freq_x = 55.0;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("EXCLUDE_OBJECT_DEFINE NAME="));
    assert!(g.contains("EXCLUDE_OBJECT_START NAME="));
    assert!(g.contains("SET_INPUT_SHAPER SHAPER_FREQ_X=55.0"));
    j.printer.firmware = crate::profiles::Firmware::Marlin;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M486 S0") && g.contains("M593 X F55.0"));
}

#[test]
fn ironing_types_cover_different_amounts() {
    use crate::profiles::IroningType;
    let iron = |t: IroningType| {
        let mut p = FdmProcess::default();
        p.ironing = true;
        p.ironing_type = t;
        let j = job(centered(make_box(Vec3::new(20.0, 20.0, 6.0))), p);
        let r = slice(&j, &Progress::default()).unwrap();
        r.segs.iter().filter(|s| s.feature == Feature::Ironing as u32).count()
    };
    let top = iron(IroningType::TopSurfaces);
    assert!(top > 0);
    assert_eq!(iron(IroningType::Topmost), top, "a plain box has only one top");
    assert!(iron(IroningType::AllSolid) >= top);
}

#[test]
fn anchor_and_staggered_seams_run_and_keep_the_plastic() {
    let run = |f: fn(&mut FdmProcess)| {
        let mut p = FdmProcess::default();
        p.infill_pattern = InfillPattern::Rectilinear;
        p.walls = 3;
        f(&mut p);
        let j = job(centered(make_box(Vec3::new(30.0, 30.0, 6.0))), p);
        slice(&j, &Progress::default()).unwrap()
    };
    let base = run(|_| {});
    let a = run(|p| p.infill_anchor = 20.0);
    let s = run(|p| p.stagger_inner_seams = true);
    for r in [&a, &s] {
        assert!((r.filament_mm[0] - base.filament_mm[0]).abs() / base.filament_mm[0] < 0.03);
    }
    assert_ne!(s.gcode, base.gcode, "seams should move");
}

#[test]
fn one_wall_on_top_only_changes_the_top_layer() {
    let walls = |on: bool| {
        let mut p = FdmProcess::default();
        p.walls = 3;
        p.one_wall_on_top = on;
        let j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), p);
        let r = slice(&j, &Progress::default()).unwrap();
        let top = r.layers.len() as u32 - 1;
        let count = |layer: u32| r.segs.iter().filter(|s| s.layer == layer && s.feature == Feature::InnerWall as u32).count();
        (count(top), count(1))
    };
    let (top_off, mid_off) = walls(false);
    let (top_on, mid_on) = walls(true);
    assert_eq!(top_on, 0, "the top layer should have no inner walls");
    assert!(top_off > 0);
    assert_eq!(mid_on, mid_off);
}

#[test]
fn painted_model_prints_each_colour_with_its_own_tool() {
    use std::sync::Arc;
    let mut mesh = centered(make_box(Vec3::new(20.0, 20.0, 8.0)));
    // Paint everything facing the front with filament 2.
    let paint: Vec<u8> = (0..mesh.t.len()).map(|i| if mesh.tri_normal(i).y < -0.9 { 2 } else { 0 }).collect();
    let mut j = job(mesh.clone(), FdmProcess::default());
    j.printer.extruders = 2;
    j.filaments = vec![Filament::default(), Filament::default()];
    let plain = slice(&j, &Progress::default()).unwrap();
    j.objects[0].paint = Some(Arc::new(paint));
    let painted = slice(&j, &Progress::default()).unwrap();
    assert!(painted.tool_changes > 0, "the second filament should be used");
    assert!(painted.segs.iter().any(|s| s.tool == 1), "some lines should print with tool 2");
    // The amount of plastic stays about the same; colours only share it out.
    let part = |r: &FdmResult| -> f32 {
        Feature::ALL
            .iter()
            .filter(|f| !matches!(f, Feature::PrimeTower | Feature::Travel))
            .map(|f| r.filament_by_feature[*f as usize])
            .sum()
    };
    let (a, b) = (part(&plain), part(&painted));
    assert!(b > a * 0.9 && b < a * 1.4, "{a} vs {b}");
    mesh.compact();
}

#[test]
fn snapmaker_u1_slices_with_four_tools() {
    let cat = Catalogue::builtin();
    let names: Vec<_> = cat.fdm_printers.iter().filter(|p| p.name.starts_with("Snapmaker U1")).collect();
    assert_eq!(names.len(), 5);
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), FdmProcess::default());
    j.printer = names[0].clone();
    assert_eq!(j.printer.extruders, 4);
    assert_eq!(j.printer.firmware, crate::profiles::Firmware::Klipper);
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("PRINT_START") && g.contains("BED_MESH_CALIBRATE"));
    assert!(g.contains("PRINT_END"));
    assert!(!g.contains('{'), "every placeholder should be filled in");
}

/// Plastic used by supports when the model is printed turned this way.
fn support_plastic(o: &crate::scene::PlateObject) -> f32 {
    let mut o = o.clone();
    o.pos = Vec3::new(110.0, 110.0, 0.0);
    o.drop_to_plate(0.0);
    let mut p = FdmProcess::default();
    p.support = SupportKind::Normal;
    let j = job(o.world_mesh(), p);
    let r = slice(&j, &Progress::default()).unwrap();
    r.filament_by_feature[Feature::Support as usize] + r.filament_by_feature[Feature::SupportInterface as usize]
}

#[test]
fn auto_orient_does_not_make_the_bear_need_more_support() {
    use crate::scene::{auto_orient, OrientGoal, PlateObject};
    let mut o = PlateObject::new("bear", crate::shapes::starter_bear(0.5));
    let before = support_plastic(&o);
    let e0 = crate::scene::support_estimate(&o);
    o.rot = auto_orient(&o, OrientGoal::FewestSupports);
    let e1 = crate::scene::support_estimate(&o);
    let after = support_plastic(&o);
    eprintln!("support filament: before {before:.1} after {after:.1}");
    eprintln!("estimate before {e0:?}\nestimate after  {e1:?}");
    assert!(after <= before * 1.1 + 1.0, "auto-orient made supports worse: {before} -> {after}");
}

#[test]
fn auto_orient_rescues_a_bear_that_starts_upside_down_or_tilted() {
    use crate::scene::{auto_orient, OrientGoal, PlateObject};
    let upright = PlateObject::new("bear", crate::shapes::starter_bear(0.5));
    let good = support_plastic(&upright);
    for (name, rot) in [
        ("upside down", glam::Quat::from_rotation_x(std::f32::consts::PI)),
        ("on its side", glam::Quat::from_rotation_y(1.4)),
        ("tilted", glam::Quat::from_euler(glam::EulerRot::XYZ, 0.9, -0.6, 2.0)),
    ] {
        let mut o = upright.clone();
        o.rot = rot;
        let start = support_plastic(&o);
        o.rot = auto_orient(&o, OrientGoal::FewestSupports);
        let after = support_plastic(&o);
        eprintln!("{name}: start {start:.1}, after {after:.1}, upright {good:.1}");
        assert!(after <= good * 1.3 + 1.0, "{name}: {start} -> {after}, upright needs {good}");
    }
}

/// Tools used by one kind of extrusion in a sliced job.
fn tools_of(r: &FdmResult, f: Feature) -> Vec<u32> {
    let mut t: Vec<u32> = r.segs.iter().filter(|s| s.feature == f as u32).map(|s| s.tool).collect();
    t.sort_unstable();
    t.dedup();
    t
}

/// A support plugin that answers with the same pieces for any model: a support block beside
/// it with an interface slab on top, and a block printed like the model against its side.
fn block_support_plugin() -> crate::plugins::Step {
    use crate::plugins::{hooks, testing, Plugin};
    let at = |m: Mesh, x: f32, y: f32, z: f32| m.transformed(&Mat4::from_translation(Vec3::new(x, y, z)));
    let mut all = at(make_box(Vec3::new(8.0, 8.0, 8.0)), 120.0, 86.0, 0.0);
    let mut roles = vec![1u8; all.t.len()];
    for (m, role) in [(at(make_box(Vec3::new(8.0, 8.0, 1.0)), 120.0, 86.0, 8.0), 2u8), (at(make_box(Vec3::new(6.0, 4.0, 6.0)), 60.0, 88.0, 0.0), 0u8)] {
        roles.extend(std::iter::repeat_n(role, m.t.len()));
        all.append(&m);
    }
    let answer = hooks::export::container_with(hooks::support::ANSWER_MAGIC, &serde_json::json!({"warnings": ["Looks fine."]}), &[&hooks::mesh::encode(&all), &roles]);
    let wasm = testing::module(&testing::manifest("org.test.blocks", "support", r#", "printer": "fdm""#), &testing::answering(&answer));
    let plugin = Plugin::from_bytes(&wasm, std::path::PathBuf::new()).unwrap();
    crate::plugins::Step { plugin: std::sync::Arc::new(plugin), params: serde_json::Map::new() }
}

/// A support plugin's pieces print where it put them: support with the support filament,
/// the interface on top, and a part piece as more of the model. Without the plugin, the
/// support type "plugin" prints exactly like no supports.
#[test]
fn a_support_plugin_adds_its_pieces_to_the_print() {
    let mut j = two_nozzle_job();
    j.objects.push(JobObject { name: "cube".into(), mesh: centered(make_box(Vec3::new(20.0, 20.0, 10.0))), extruder: 0, support_extruder: Some(1), flow: 1.0, ..Default::default() });
    j.process.support = SupportKind::None;
    let none = slice(&j, &Progress::default()).unwrap();
    j.process.support = SupportKind::Plugin;
    let left_out = slice(&j, &Progress::default()).unwrap();
    assert_eq!(none.gcode, left_out.gcode);

    let r = slice_with(&j, &[block_support_plugin()], &Progress::default()).unwrap();
    assert!(r.warnings.iter().any(|w| w == "cube: Looks fine."), "{:?}", r.warnings);
    let of = |f: Feature| r.segs.iter().filter(move |s| s.feature == f as u32);
    // The support block stands at x 120..128 up to 8 mm, the interface slab on top of it.
    assert!(of(Feature::Support).count() > 20);
    assert!(of(Feature::Support).all(|s| (119.0..129.0).contains(&s.a[0]) && s.a[2] <= 8.1), "support out of its block");
    assert!(of(Feature::SupportInterface).count() > 5);
    assert!(of(Feature::SupportInterface).all(|s| (119.0..129.0).contains(&s.a[0]) && s.a[2] > 7.9 && s.a[2] <= 9.1));
    assert_eq!(tools_of(&r, Feature::Support), vec![1]);
    // The part piece at x 60..66 joins the cube (x 80..100) only by printing, as a wall of
    // its own; without it no wall reaches left of 80.
    let left = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32 && s.a[0] < 70.0).count();
    assert_eq!(left(&none), 0);
    assert!(left(&r) > 10);
    assert!(r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32 && s.a[0] < 70.0).all(|s| s.a[2] <= 6.1 && s.tool == 0));
}

/// The Pillar supports example, a support plugin in Python, holds up the top of a table: the
/// pillars print as support with an interface on top, and none stands where nothing hangs.
#[test]
fn the_python_pillar_example_holds_up_a_table() {
    if crate::plugins::process::python_version().is_err() {
        eprintln!("no Python here; skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("hs-pillars-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let example = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/examples/pillars");
    for f in ["manifest.json", "main.py"] {
        std::fs::copy(example.join(f), dir.join(f)).unwrap();
    }
    std::fs::write(dir.join("hybridslicer_plugin.py"), include_str!("../../plugins/sdk-python/hybridslicer_plugin.py")).unwrap();
    let plugin = std::sync::Arc::new(crate::plugins::Plugin::from_folder(&dir).unwrap());
    let params = plugin.manifest.resolve(&serde_json::Map::new()).unwrap();
    let step = crate::plugins::Step { plugin, params };
    let mut p = FdmProcess::default();
    p.support = SupportKind::Plugin;
    p.support_plugin = step.plugin.id().to_string();
    let j = job(centered(table()), p);
    let r = slice_with(&j, std::slice::from_ref(&step), &Progress::default()).unwrap();
    // What the plate shows before slicing: its report, and the faces it holds up marked.
    let a = plugin_support_answers(&j, &step, &Progress::default()).unwrap()[0].clone().unwrap();
    crate::plugins::process::stop(&step.plugin.hash);
    assert!(a.report.len() == 1 && a.report[0].contains("pillars hold up"), "{:?}", a.report);
    let tm = &j.objects[0].mesh;
    assert!(!a.marks[0].0.is_empty() && a.marks[0].0.iter().all(|&f| tm.t[f as usize].iter().all(|&v| (11.9..12.1).contains(&tm.v[v as usize].z))), "marks off the table's underside");
    let _ = std::fs::remove_dir_all(&dir);
    let of = |f: Feature| r.segs.iter().filter(move |s| s.feature == f as u32);
    // The top spans x and y 90..130 at 12..15 mm; the leg stands at 105..115.
    assert!(of(Feature::Support).count() > 50, "{:?}", r.warnings);
    assert!(of(Feature::Support).all(|s| s.a[2] < 12.0 && (89.0..131.0).contains(&s.a[0]) && (89.0..131.0).contains(&s.a[1])));
    assert!(of(Feature::Support).all(|s| !((105.5..114.5).contains(&s.a[0]) && (105.5..114.5).contains(&s.a[1]))), "a pillar inside the leg");
    assert!(of(Feature::SupportInterface).any(|s| s.a[2] > 11.0 && s.a[2] < 12.0));
}

#[test]
fn walls_skins_and_infill_each_take_their_own_filament() {
    let mut j = two_nozzle_job();
    j.process.infill_density = 20.0;
    j.process.walls = 3;
    j.objects.push(JobObject {
        name: "cube".into(),
        mesh: centered(make_box(Vec3::new(30.0, 30.0, 10.0))),
        extruder: 0,
        inner_wall_extruder: Some(1),
        solid_infill_extruder: Some(1),
        flow: 1.0,
        ..Default::default()
    });
    let r = slice(&j, &Progress::default()).unwrap();
    assert_eq!(tools_of(&r, Feature::OuterWall), vec![0]);
    assert_eq!(tools_of(&r, Feature::InnerWall), vec![1]);
    assert_eq!(tools_of(&r, Feature::TopSurface), vec![1]);
    assert_eq!(tools_of(&r, Feature::BottomSurface), vec![1]);
    assert_eq!(tools_of(&r, Feature::SparseInfill), vec![0]);
    assert!(r.filament_g[0] > 0.0 && r.filament_g[1] > 0.0);
}

#[test]
fn support_and_its_interface_can_use_other_filaments() {
    let mut j = two_nozzle_job();
    j.process.support = SupportKind::Normal;
    j.process.support_interface_layers = 2;
    j.objects.push(JobObject {
        name: "table".into(),
        mesh: centered(table()),
        extruder: 0,
        support_extruder: Some(1),
        flow: 1.0,
        ..Default::default()
    });
    // The interface follows the support unless it is set on its own.
    let r = slice(&j, &Progress::default()).unwrap();
    assert_eq!(tools_of(&r, Feature::Support), vec![1]);
    assert_eq!(tools_of(&r, Feature::SupportInterface), vec![1]);
    assert_eq!(tools_of(&r, Feature::OuterWall), vec![0]);
    j.objects.last_mut().unwrap().support_interface_extruder = Some(0);
    let r = slice(&j, &Progress::default()).unwrap();
    assert_eq!(tools_of(&r, Feature::Support), vec![1]);
    assert_eq!(tools_of(&r, Feature::SupportInterface), vec![0]);
}

#[test]
fn unset_features_print_exactly_as_before() {
    let mut j = two_nozzle_job();
    j.objects.push(JobObject {
        name: "cube".into(),
        mesh: centered(make_box(Vec3::splat(12.0))),
        extruder: 1,
        flow: 1.0,
        ..Default::default()
    });
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.segs.iter().filter(|s| s.feature != Feature::Travel as u32).all(|s| s.tool == 1));
    assert!(!r.gcode.contains("\nT0\n"));
}

/// Widths of one kind of extrusion in a sliced job.
fn widths_of(r: &FdmResult, f: Feature) -> Vec<f32> {
    r.segs.iter().filter(|s| s.feature == f as u32).map(|s| s.width).collect()
}

#[test]
fn every_kind_of_line_follows_the_nozzle_that_prints_it() {
    // Tool 1's nozzle is twice as wide as tool 0's.
    let mut j = two_nozzle_job();
    j.process.infill_density = 20.0;
    j.process.walls = 3;
    j.process.support = SupportKind::Normal;
    j.process.support_interface_layers = 2;
    j.objects.push(JobObject {
        name: "table".into(),
        mesh: centered(table()),
        extruder: 0,
        inner_wall_extruder: Some(1),
        solid_infill_extruder: Some(1),
        support_extruder: Some(1),
        support_interface_extruder: Some(0),
        flow: 1.0,
        ..Default::default()
    });
    let r = slice(&j, &Progress::default()).unwrap();
    let mean = |v: Vec<f32>| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let outer = mean(widths_of(&r, Feature::OuterWall));
    let inner = mean(widths_of(&r, Feature::InnerWall));
    let top = mean(widths_of(&r, Feature::TopSurface));
    let sparse = mean(widths_of(&r, Feature::SparseInfill));
    let support = mean(widths_of(&r, Feature::Support));
    let iface = mean(widths_of(&r, Feature::SupportInterface));
    // Fine nozzle: outer wall, sparse infill and interface; big nozzle: the rest.
    assert!((inner / outer - 2.0).abs() < 0.2, "outer {outer}, inner {inner}");
    assert!((top / sparse - 2.0).abs() < 0.2, "sparse {sparse}, top {top}");
    assert!((support / iface - 2.0).abs() < 0.2, "interface {iface}, support {support}");
    assert!(outer < 0.6 && sparse < 0.6 && iface < 0.6);
}

#[test]
fn top_and_bottom_skins_can_split_off_from_the_solid_infill() {
    let mut j = two_nozzle_job();
    j.process.infill_density = 20.0;
    j.objects.push(JobObject {
        name: "cube".into(),
        mesh: centered(make_box(Vec3::new(30.0, 30.0, 10.0))),
        extruder: 0,
        solid_infill_extruder: Some(1),
        top_surface_extruder: Some(0),
        flow: 1.0,
        ..Default::default()
    });
    let r = slice(&j, &Progress::default()).unwrap();
    // The top follows its own choice, the bottom the solid infill's.
    assert_eq!(tools_of(&r, Feature::TopSurface), vec![0]);
    assert_eq!(tools_of(&r, Feature::BottomSurface), vec![1]);
    assert_eq!(tools_of(&r, Feature::SolidInfill), vec![1]);
}

#[test]
fn pauses_filament_changes_and_gcode_go_in_front_of_their_layer() {
    use crate::fdm::{LayerAction, LayerActionKind};
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 10.0))), FdmProcess::default());
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    j.layer_actions = vec![
        LayerAction { z: 5.0, kind: LayerActionKind::Pause },
        LayerAction { z: 7.0, kind: LayerActionKind::FilamentChange },
        LayerAction { z: 3.0, kind: LayerActionKind::Gcode("M117 hello\nM300 S440 P200".into()) },
    ];
    let r = slice(&j, &Progress::default()).unwrap();
    let lines: Vec<&str> = r.gcode.lines().collect();
    let at = |needle: &str| {
        let hits: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.starts_with(needle)).map(|(i, _)| i).collect();
        assert_eq!(hits.len(), 1, "{needle}: {hits:?}");
        hits[0]
    };
    let (custom, pause, change) = (at("M117 hello"), at("M601"), at("M600"));
    assert!(custom < pause && pause < change, "{custom} {pause} {change}");
    assert_eq!(lines[custom + 1], "M300 S440 P200");
    // Each sits right after its own comment, in front of that layer's printing.
    assert!(lines[pause - 1].starts_with("; pause before layer"), "{}", lines[pause - 1]);
    assert!(lines[change - 1].starts_with("; filament change before layer"));
    // The printer can supply its own commands instead.
    j.printer.pause_gcode = "M0 Change nozzle".into();
    j.printer.firmware = Firmware::Klipper;
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.gcode.contains("\nM0 Change nozzle\n"));
    j.printer.pause_gcode = String::new();
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.gcode.contains("\nPAUSE\n"));
}

#[test]
fn machine_limits_go_into_the_start_only_when_asked_for() {
    let mut j = job(centered(make_box(Vec3::splat(10.0))), FdmProcess::default());
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    j.printer.max_speed = 250.0;
    j.printer.max_accel = 5000.0;
    j.printer.corner_speed = 8.0;
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(!r.gcode.contains("M203") && !r.gcode.contains("M201") && !r.gcode.contains("SET_VELOCITY_LIMIT"));

    j.printer.emit_limits = true;
    j.printer.max_speed_z = 20.0;
    j.printer.max_accel_e = 6000.0;
    j.printer.firmware = Firmware::Marlin;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M203 X250 Y250 Z20 ;"), "{}", &g[..400]);
    assert!(g.contains("M201 X5000 Y5000 E6000 ;"));
    assert!(g.contains("M204 P5000 T5000") && g.contains("M205 X8.0 Y8.0"));
    // The limits come after the printer's own start script.
    assert!(g.find("G28").unwrap() < g.find("M203").unwrap());

    j.printer.firmware = Firmware::Klipper;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("SET_VELOCITY_LIMIT VELOCITY=250 ACCEL=5000 SQUARE_CORNER_VELOCITY=8.0"));
    assert!(!g.contains("M203"));

    j.printer.firmware = Firmware::RepRap;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M203 X15000 Y15000 Z1200 ;"), "RepRapFirmware speeds are in mm/min");
    assert!(g.contains("M566 X480 Y480"));
}

#[test]
fn accelerations_follow_the_kind_of_line_and_the_first_layer() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 6.0))), FdmProcess::default());
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    j.printer.max_accel = 20000.0;
    j.printer.firmware = Firmware::Marlin;
    let plain = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(!plain.contains("M204 S1234") && !plain.contains("M204 S777"));
    j.process.accel_inner = 1234.0;
    j.process.accel_first_layer = 777.0;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M204 S1234"), "inner walls");
    // The first layer uses its own acceleration, and only the first.
    let first_layer_end = g.find(";LAYER_CHANGE").and_then(|a| g[a + 1..].find(";LAYER_CHANGE").map(|b| a + 1 + b)).unwrap();
    assert!(g[..first_layer_end].contains("M204 S777"));
    assert!(!g[first_layer_end..].contains("M204 S777"));
    assert!(!g[..first_layer_end].contains("M204 S1234"));
}

#[test]
fn a_zero_acceleration_uses_the_default_one() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 6.0))), FdmProcess::default());
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    j.printer.max_accel = 20000.0;
    j.printer.firmware = Firmware::Marlin;
    j.process.accel_default = 3210.0;
    j.process.accel_outer = 0.0;
    j.process.accel_travel = 0.0;
    j.process.accel_first_layer = 0.0;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M204 S3210"));
    assert!(!g.contains("M204 S100\n"), "zero must not become the slowest acceleration");
}

#[test]
fn each_kind_of_line_has_its_own_flow_ratio() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 6.0))), FdmProcess::default());
    let base = slice(&j, &Progress::default()).unwrap();
    j.process.flow_outer = 1.2;
    j.process.flow_sparse = 0.8;
    let r = slice(&j, &Progress::default()).unwrap();
    let by = |res: &FdmResult, f: Feature| res.filament_by_feature[f as usize];
    assert!((by(&r, Feature::OuterWall) / by(&base, Feature::OuterWall) - 1.2).abs() < 0.01);
    assert!((by(&r, Feature::SparseInfill) / by(&base, Feature::SparseInfill) - 0.8).abs() < 0.01);
    // Kinds that weren't touched print the same amount.
    assert!((by(&r, Feature::InnerWall) / by(&base, Feature::InnerWall) - 1.0).abs() < 1e-4);
    // The first layer has its own ratio on top.
    j.process.flow_first_layer = 1.3;
    let r2 = slice(&j, &Progress::default()).unwrap();
    assert!(by(&r2, Feature::OuterWall) > by(&r, Feature::OuterWall));
}

#[test]
fn support_interface_and_ironing_can_have_their_own_fan_speed() {
    let mut j = job(centered(table()), FdmProcess::default());
    j.process.support = SupportKind::Normal;
    j.process.support_interface_layers = 2;
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    let plain = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(!plain.contains("M106 S102"));
    j.filaments[0].fan_interface = 40.0;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M106 S102"), "40% is S102");
    // It goes back to the layer's speed when the interface is done.
    let at = g.find(";TYPE:Support interface").unwrap();
    let after = &g[at..];
    let back = after.find("M106 S102").unwrap();
    assert!(after[back..].contains("M106 S"), "fan restored");
}

fn two_blocks() -> FdmJob {
    let mut a = make_box(Vec3::new(10.0, 10.0, 6.0));
    let b = make_box(Vec3::new(10.0, 10.0, 6.0)).transformed(&Mat4::from_translation(Vec3::new(30.0, 0.0, 0.0)));
    a.append(&b);
    let mut j = job(centered(a), FdmProcess::default());
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    j.printer.z_hop = 0.4;
    j
}

/// Moves that go sideways and up or down in one line.
fn slanted_moves(g: &str) -> usize {
    g.lines().filter(|l| l.starts_with("G1 X") && l.contains(" Z") && l.contains(" Y")).count()
}

#[test]
fn z_hop_can_lift_along_a_slope_or_in_a_spiral() {
    let mut j = two_blocks();
    let normal = slice(&j, &Progress::default()).unwrap().gcode;
    assert_eq!(slanted_moves(&normal), 0, "a normal lift only goes straight up and down");
    j.printer.z_hop_type = ZHopType::Slope;
    let slope = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(slanted_moves(&slope) > 20, "{}", slanted_moves(&slope));
    j.printer.z_hop_type = ZHopType::Spiral;
    let spiral = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(slanted_moves(&spiral) > 100, "{}", slanted_moves(&spiral));
    // The printing itself is the same however the nozzle lifts.
    let printed = |g: &str| g.lines().filter(|l| l.contains(" E") && l.starts_with("G1 X")).count();
    assert_eq!(printed(&normal), printed(&slope));
    assert_eq!(printed(&normal), printed(&spiral));
}

#[test]
fn z_hop_can_be_limited_to_a_range_of_heights() {
    let mut j = two_blocks();
    let lifts = |g: &str| g.lines().filter(|l| l.starts_with("G1 Z")).count();
    let all = lifts(&slice(&j, &Progress::default()).unwrap().gcode);
    j.printer.z_hop_above = 100.0;
    let none = lifts(&slice(&j, &Progress::default()).unwrap().gcode);
    assert!(none < all / 2, "{none} against {all}");
    j.printer.z_hop_above = 0.0;
    j.printer.z_hop_below = 3.0;
    let low = lifts(&slice(&j, &Progress::default()).unwrap().gcode);
    assert!(low < all && low > none, "{none} < {low} < {all}");
}

#[test]
fn retracting_at_layer_change_can_be_forced() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 6.0))), FdmProcess::default());
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    let retracts = |j: &FdmJob| slice(j, &Progress::default()).unwrap().gcode.lines().filter(|l| l.starts_with("G1 E-")).count();
    let before = retracts(&j);
    j.printer.retract_layer_change = true;
    let after = retracts(&j);
    assert!(after >= before + 15, "{before} then {after}");
}

#[test]
fn walls_slow_down_in_steps_by_how_much_they_hang() {
    let mut j = job(centered(crate::mesh::make_sphere(Vec3::new(0.0, 0.0, 12.0), 12.0, 64, 48)), FdmProcess::default());
    // Short layers would otherwise be slowed down to cool, which rescales every speed.
    j.filaments[0].min_layer_time = 0.0;
    let plain = slice(&j, &Progress::default()).unwrap();
    let wall_speeds = |r: &FdmResult| -> Vec<u32> {
        let mut v: Vec<u32> = r
            .segs
            .iter()
            .filter(|s| s.feature == Feature::OuterWall as u32 || s.feature == Feature::InnerWall as u32 || s.feature == Feature::OverhangWall as u32)
            .map(|s| s.speed.round() as u32)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    for s in [22, 17, 12] {
        assert!(!wall_speeds(&plain).contains(&s), "{s} appears without tiers");
    }
    j.process.overhang_tiers = true;
    j.process.speed_overhang_2 = 22.0;
    j.process.speed_overhang_3 = 17.0;
    j.process.speed_overhang_4 = 12.0;
    let tiered = slice(&j, &Progress::default()).unwrap();
    let speeds = wall_speeds(&tiered);
    for s in [22, 17, 12] {
        assert!(speeds.contains(&s), "{s} missing from {speeds:?}");
    }
    // Only the speed changes, not how much plastic goes down.
    let (a, b) = (plain.filament_g.iter().sum::<f32>(), tiered.filament_g.iter().sum::<f32>());
    assert!((a - b).abs() / a < 0.005, "{a} against {b}");
    assert!(tiered.total_time > plain.total_time);
}

/// The table's underside (and the top of its leg) marked with `mark`.
fn marked_underside(mesh: &Mesh, mark: u8) -> std::sync::Arc<Vec<u8>> {
    std::sync::Arc::new(
        (0..mesh.t.len())
            .map(|i| {
                let [a, b, c] = mesh.tri(i);
                if (a.z - 12.0).abs() < 1e-3 && (b.z - 12.0).abs() < 1e-3 && (c.z - 12.0).abs() < 1e-3 { mark } else { 0 }
            })
            .collect(),
    )
}

fn support_lines(r: &FdmResult) -> usize {
    r.segs.iter().filter(|s| s.feature == Feature::Support as u32 || s.feature == Feature::SupportInterface as u32).count()
}

#[test]
fn painted_enforcers_make_support_even_when_supports_are_off() {
    let mesh = centered(table());
    let mut j = job(mesh.clone(), FdmProcess::default());
    assert_eq!(support_lines(&slice(&j, &Progress::default()).unwrap()), 0);
    j.objects[0].marks = Some(marked_underside(&mesh, crate::paint::SUPPORT_ENFORCER));
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(support_lines(&r) > 50, "{}", support_lines(&r));
}

#[test]
fn painted_blockers_keep_support_out() {
    for kind in [SupportKind::Normal, SupportKind::Tree, SupportKind::Organic] {
        let mesh = centered(table());
        let mut p = FdmProcess::default();
        p.support = kind;
        let mut j = job(mesh.clone(), p);
        let plain = support_lines(&slice(&j, &Progress::default()).unwrap());
        assert!(plain > 50);
        j.objects[0].marks = Some(marked_underside(&mesh, crate::paint::SUPPORT_BLOCKER));
        let blocked = support_lines(&slice(&j, &Progress::default()).unwrap());
        assert!(blocked * 4 < plain, "{kind:?}: {plain} lines became {blocked}");
    }
}

/// Where each outer wall loop starts: the nozzle position when its ";TYPE" line comes.
fn outer_wall_starts(gcode: &str) -> Vec<(f64, f64)> {
    let (mut x, mut y) = (0.0, 0.0);
    let mut out = Vec::new();
    for l in gcode.lines() {
        if l.starts_with(";TYPE:Outer wall") {
            out.push((x, y));
        } else if l.starts_with("G0 ") || l.starts_with("G1 ") {
            for word in l.split_whitespace() {
                if let Some(v) = word.strip_prefix('X') {
                    x = v.parse().unwrap_or(x);
                } else if let Some(v) = word.strip_prefix('Y') {
                    y = v.parse().unwrap_or(y);
                }
            }
        }
    }
    out
}

/// A 30 mm cube with the triangles on one side marked.
fn cube_with_marked_side(mark: u8, side: fn(Vec3) -> bool) -> (Mesh, std::sync::Arc<Vec<u8>>) {
    let mesh = centered(make_box(Vec3::new(30.0, 30.0, 10.0)));
    let marks = (0..mesh.t.len())
        .map(|i| {
            let [a, b, c] = mesh.tri(i);
            if side(a) && side(b) && side(c) { mark } else { 0 }
        })
        .collect();
    (mesh, std::sync::Arc::new(marks))
}

#[test]
fn painted_seam_enforcer_pulls_the_seam_to_that_side() {
    // The cube spans 90 to 120 mm each way; a back seam sits in its back right corner.
    let mut p = FdmProcess::default();
    p.seam = SeamMode::Back;
    let mut j = job(centered(make_box(Vec3::new(30.0, 30.0, 10.0))), p);
    let plain = outer_wall_starts(&slice(&j, &Progress::default()).unwrap().gcode);
    assert!(plain.len() > 20);
    assert!(plain.iter().filter(|s| s.0 < 100.0).count() < plain.len() / 2, "the seam shouldn't already sit on the left");
    let (mesh, marks) = cube_with_marked_side(crate::paint::SEAM_ENFORCER, |v| v.x < 90.1);
    j.objects[0].mesh = mesh;
    j.objects[0].marks = Some(marks);
    let marked = outer_wall_starts(&slice(&j, &Progress::default()).unwrap().gcode);
    let on_left = marked.iter().filter(|s| s.0 < 92.0).count();
    assert!(on_left * 10 >= marked.len() * 9, "{on_left} of {} seams on the painted side", marked.len());
}

#[test]
fn painted_seam_blocker_keeps_the_seam_off_that_side() {
    let mut p = FdmProcess::default();
    p.seam = SeamMode::Back;
    let mut j = job(centered(make_box(Vec3::new(30.0, 30.0, 10.0))), p);
    let plain = outer_wall_starts(&slice(&j, &Progress::default()).unwrap().gcode);
    assert!(plain.iter().filter(|s| s.1 > 118.0).count() * 10 >= plain.len() * 8, "the back seam should sit at the back");
    let (mesh, marks) = cube_with_marked_side(crate::paint::SEAM_BLOCKER, |v| v.y > 119.9);
    j.objects[0].mesh = mesh;
    j.objects[0].marks = Some(marks);
    let marked = outer_wall_starts(&slice(&j, &Progress::default()).unwrap().gcode);
    assert!(marked.iter().filter(|s| s.1 > 118.0).count() * 10 <= marked.len(), "seams on the blocked side: {:?}", &marked[..5]);
}

#[test]
fn painted_fuzzy_skin_roughens_only_the_painted_side() {
    let (mesh, marks) = cube_with_marked_side(crate::paint::FUZZY, |v| v.x > 119.9);
    let mut j = job(mesh, FdmProcess::default());
    j.objects[0].marks = Some(marks);
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    // Outer wall points near the painted right wall wobble; the left wall stays straight.
    let mut x = 0.0;
    let (mut right, mut left) = (Vec::new(), Vec::new());
    let mut in_outer = false;
    for l in g.lines() {
        if l.starts_with(";TYPE:") {
            in_outer = l.starts_with(";TYPE:Outer wall");
        }
        if l.starts_with("G1 ") && l.contains(" E") {
            for w in l.split_whitespace() {
                if let Some(v) = w.strip_prefix('X') {
                    x = v.parse().unwrap_or(x);
                }
            }
            if in_outer {
                if x > 119.5 {
                    right.push(x);
                } else if x < 90.3 {
                    left.push(x);
                }
            }
        }
    }
    let spread = |v: &[f64]| v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min);
    assert!(!right.is_empty() && !left.is_empty());
    assert!(spread(&left) < 0.1, "unpainted side moved by {}", spread(&left));
    assert!(spread(&right) > 0.1, "painted side only moved by {}", spread(&right));
}

#[test]
fn mouse_ears_sit_at_the_corners_only() {
    use crate::profiles::BrimType;
    // The cube spans 90 to 120 mm; look 3 mm outside the middle of its front edge.
    let brim_near = |t: BrimType, at: (f32, f32)| {
        let mut p = FdmProcess::default();
        p.brim_width = 5.0;
        p.brim_type = t;
        let r = slice(&job(centered(make_box(Vec3::new(30.0, 30.0, 5.0))), p), &Progress::default()).unwrap();
        r.segs.iter().filter(|s| s.feature == Feature::Brim as u32).any(|s| ((s.a[0] + s.b[0]) / 2.0 - at.0).abs() < 1.5 && ((s.a[1] + s.b[1]) / 2.0 - at.1).abs() < 1.5)
    };
    let (middle, corner) = ((105.0, 87.0), (88.0, 88.0));
    assert!(brim_near(BrimType::Outer, middle));
    assert!(!brim_near(BrimType::Ears, middle), "no pad along a straight edge");
    assert!(brim_near(BrimType::Ears, corner), "a pad at the corner");
}

#[test]
fn both_support_styles_make_support() {
    let amount = |style: SupportStyle| {
        let mut p = FdmProcess::default();
        p.support = SupportKind::Normal;
        p.support_style = style;
        let r = slice(&job(centered(table()), p), &Progress::default()).unwrap();
        r.segs.iter().filter(|s| s.feature == Feature::Support as u32).count()
    };
    let (snug, grid) = (amount(SupportStyle::Snug), amount(SupportStyle::Grid));
    assert!(snug > 50 && grid > 50, "{snug} {grid}");
}

#[test]
fn scarf_seam_changes_the_wall_ends_but_not_the_plastic_used() {
    let mut p = FdmProcess::default();
    p.scarf_seam = false;
    let mesh = centered(make_box(Vec3::new(30.0, 30.0, 10.0)));
    let plain = slice(&job(mesh.clone(), p.clone()), &Progress::default()).unwrap();
    p.scarf_seam = true;
    let scarf = slice(&job(mesh, p), &Progress::default()).unwrap();
    let (a, b) = (replay(&plain.gcode).3, replay(&scarf.gcode).3);
    assert!((a - b).abs() / a < 0.03, "plastic used {a} vs {b}");
    assert_ne!(plain.gcode, scarf.gcode);
    // The fade shows as outer wall moves with less flow than the rest.
    let mut widths: Vec<f32> = scarf.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32).map(|s| s.flow).collect();
    widths.sort_by(|x, y| x.total_cmp(y));
    assert!(widths[0] < widths[widths.len() / 2] * 0.6, "{} vs {}", widths[0], widths[widths.len() / 2]);
}

fn feature_count(r: &FdmResult, f: Feature) -> usize {
    r.segs.iter().filter(|s| s.feature == f as u32).count()
}

#[test]
fn looser_top_surface_uses_fewer_lines() {
    let mesh = centered(make_box(Vec3::new(30.0, 30.0, 6.0)));
    let solid = slice(&job(mesh.clone(), FdmProcess::default()), &Progress::default()).unwrap();
    let mut p = FdmProcess::default();
    p.top_density = 50.0;
    let loose = slice(&job(mesh, p), &Progress::default()).unwrap();
    let (a, b) = (feature_count(&solid, Feature::TopSurface), feature_count(&loose, Feature::TopSurface));
    assert!(b * 10 < a * 7, "top lines {a} -> {b}");
}

#[test]
fn thick_bridges_are_as_wide_as_the_nozzle_and_carry_more_plastic() {
    let thin = slice(&job(centered(table()), FdmProcess::default()), &Progress::default()).unwrap();
    let mut p = FdmProcess::default();
    p.thick_bridges = true;
    let thick = slice(&job(centered(table()), p), &Progress::default()).unwrap();
    let width = |r: &FdmResult| r.segs.iter().find(|s| s.feature == Feature::Bridge as u32).map(|s| s.width).unwrap();
    let flow = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::Bridge as u32).map(|s| s.flow).fold(0.0, f32::max);
    assert!((width(&thick) - 0.4).abs() < 0.02, "{}", width(&thick));
    assert!(flow(&thick) > flow(&thin) * 0.9);
    assert!(feature_count(&thick, Feature::Bridge) < feature_count(&thin, Feature::Bridge) * 2);
}

fn tower_plastic(flush: Vec<f32>) -> f32 {
    let mut j = two_nozzle_job();
    j.process.prime_tower = true;
    j.process.flush = flush;
    for (tool, x) in [(0usize, 40.0f32), (1, 90.0)] {
        j.objects.push(JobObject {
            name: format!("cube {tool}"),
            mesh: make_box(Vec3::splat(15.0)).transformed(&Mat4::from_translation(Vec3::new(x, 60.0, 0.0))),
            extruder: tool,
            flow: 1.0,
            ..Default::default()
        });
    }
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.tool_changes > 10);
    r.filament_by_feature[Feature::PrimeTower as usize]
}

#[test]
fn flush_matrix_sets_what_each_change_purges() {
    let uniform = tower_plastic(Vec::new());
    let same = tower_plastic(vec![0.0, 45.0, 45.0, 0.0]);
    assert!((uniform - same).abs() / uniform < 0.01, "a matrix of the default volume changes nothing: {uniform} {same}");
    // Changes to filament 2 purge a lot, changes back to filament 1 hardly anything.
    let lopsided = tower_plastic(vec![0.0, 45.0, 5.0, 0.0]);
    assert!(lopsided < uniform * 0.8, "{lopsided} vs {uniform}");
}

#[test]
fn parts_on_a_no_go_area_are_flagged_and_arranging_avoids_it() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 5.0))), FdmProcess::default());
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(!r.warnings.iter().any(|w| w.contains("off limits")));
    j.printer.exclude_areas = vec![[95.0, 95.0, 10.0, 10.0]];
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("off limits")), "{:?}", r.warnings);

    let mut objects = vec![crate::scene::PlateObject::new("a", make_box(Vec3::new(30.0, 30.0, 5.0)))];
    let areas = [[95.0f32, 95.0, 30.0, 30.0]];
    assert!(crate::scene::arrange_avoiding(&mut objects, glam::Vec2::new(220.0, 220.0), 5.0, &areas));
    let (a, b) = objects[0].world_bounds();
    assert!(!crate::scene::hits_excluded(a, b, &areas), "{a:?} {b:?}");
}

#[test]
fn a_height_range_changes_walls_and_infill_only_between_its_heights() {
    use crate::profiles::LayerRange;
    let mut p = FdmProcess::default();
    p.walls = 2;
    p.infill_density = 10.0;
    let mesh = centered(make_box(Vec3::new(30.0, 30.0, 20.0)));
    let plain = slice(&job(mesh.clone(), p.clone()), &Progress::default()).unwrap();
    let mut j = job(mesh, p);
    j.objects[0].ranges = vec![LayerRange { from: 8.0, to: 12.0, walls: Some(5), infill: Some(60.0), pattern: None }];
    let ranged = slice(&j, &Progress::default()).unwrap();
    // Count inner-wall and sparse lines on the layers inside and outside the range.
    let count = |r: &FdmResult, f: Feature, inside: bool| {
        r.segs.iter().filter(|s| s.feature == f as u32 && ((s.a[2] > 8.0 && s.a[2] <= 12.0) == inside)).count()
    };
    assert!(count(&ranged, Feature::InnerWall, true) > count(&plain, Feature::InnerWall, true) * 2);
    assert!(count(&ranged, Feature::SparseInfill, true) > count(&plain, Feature::SparseInfill, true) * 2);
    assert_eq!(count(&ranged, Feature::InnerWall, false), count(&plain, Feature::InnerWall, false));
    assert_eq!(count(&ranged, Feature::SparseInfill, false), count(&plain, Feature::SparseInfill, false));
}

/// A 20 mm box painted all over with one mixed filament, on a two-tool printer.
fn mixed_box(cycle: Vec<u8>, layer_height: f32) -> FdmJob {
    use crate::mixing::{paint_value, MixedFilament};
    use std::sync::Arc;
    let mesh = centered(make_box(Vec3::new(20.0, 20.0, 6.0)));
    let paint = vec![paint_value(0); mesh.t.len()];
    let mut p = FdmProcess::default();
    p.layer_height = layer_height;
    p.first_layer_height = layer_height;
    let mut j = job(mesh, p);
    j.printer.extruders = 2;
    j.filaments = vec![Filament::default(), Filament::default()];
    j.mixes = vec![MixedFilament { name: "test".into(), cycle, target: None }];
    j.objects[0].paint = Some(Arc::new(paint));
    // Paint reaches through the whole box so every layer is mixed.
    j.objects[0].paint_depth = 30.0;
    j
}

#[test]
fn a_mixed_filament_alternates_tools_layer_by_layer() {
    let r = slice(&mixed_box(vec![0, 1], 0.2), &Progress::default()).unwrap();
    // Every wall line sits on a layer whose tool is the one the cycle picks.
    let walls: Vec<_> = r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32).collect();
    assert!(walls.len() > 50);
    for s in &walls {
        assert_eq!(s.tool as usize, s.layer as usize % 2, "layer {} printed with tool {}", s.layer, s.tool);
    }
    assert!(r.tool_changes >= 20, "about one change per layer, got {}", r.tool_changes);
    assert!(r.segs.iter().any(|s| s.feature == Feature::PrimeTower as u32), "the prime tower cleans the nozzle");
}

#[test]
fn mixed_layers_use_about_the_same_plastic_as_plain_ones() {
    let mixed = slice(&mixed_box(vec![0, 1], 0.2), &Progress::default()).unwrap();
    let mut plain_job = mixed_box(vec![0, 1], 0.2);
    plain_job.objects[0].paint = None;
    let plain = slice(&plain_job, &Progress::default()).unwrap();
    let part = |r: &FdmResult| -> f32 {
        Feature::ALL
            .iter()
            .filter(|f| !matches!(f, Feature::PrimeTower | Feature::Travel))
            .map(|f| r.filament_by_feature[*f as usize])
            .sum()
    };
    let (a, b) = (part(&plain), part(&mixed));
    assert!(b > a * 0.9 && b < a * 1.2, "{a} vs {b}");
}

#[test]
fn a_three_layer_cycle_follows_its_pattern_and_a_missing_mix_falls_back() {
    let r = slice(&mixed_box(vec![0, 1, 1], 0.2), &Progress::default()).unwrap();
    for s in r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32) {
        let want = [0u32, 1, 1][s.layer as usize % 3];
        assert_eq!(s.tool, want, "layer {}", s.layer);
    }
    // A painted value whose mix was deleted prints in the model's own filament.
    let mut j = mixed_box(vec![0, 1], 0.2);
    j.mixes.clear();
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32).all(|s| s.tool == 0));
}

#[test]
fn tall_stacks_and_adaptive_layers_are_warned_about() {
    let has = |j: &FdmJob, text: &str| slice(j, &Progress::default()).unwrap().warnings.iter().any(|w| w.contains(text));
    assert!(!has(&mixed_box(vec![0, 1], 0.1), "stripes"), "a 0.2 mm stack is fine");
    assert!(has(&mixed_box(vec![0, 1, 1, 0, 1], 0.1), "stripes"), "five layers of 0.1 mm is 0.5 mm");
    let mut j = mixed_box(vec![0, 1], 0.1);
    j.process.adaptive_layers = true;
    assert!(has(&j, "adaptive layer"));
    let mut j = mixed_box(vec![0, 1], 0.1);
    j.printer.extruders = 1;
    assert!(has(&j, "tool heads"));
    // Plain prints never mention mixing.
    let mut j = mixed_box(vec![0, 1], 0.1);
    j.objects[0].paint = None;
    assert!(!slice(&j, &Progress::default()).unwrap().warnings.iter().any(|w| w.to_lowercase().contains("mix")));
}

// ------------------------------------------------------------- Z contouring

/// A dome (the top half of a ball shows) of radius 12 standing on the plate.
fn dome_job(zaa: bool) -> FdmJob {
    let ball = crate::mesh::make_sphere(Vec3::new(90.0, 90.0, 0.0), 12.0, 96, 48);
    // Keep only what is above the plate.
    let (_, upper) = ball.cut_z(0.0);
    let mut p = FdmProcess::default();
    p.layer_height = 0.2;
    p.first_layer_height = 0.2;
    p.zaa_enabled = zaa;
    job(upper, p)
}

/// A ramp 30 mm long rising from 2 to 7 mm (about 9.5 degrees), 20 mm deep.
fn ramp_job(zaa: bool) -> FdmJob {
    let profile = [(0.0f32, 0.0f32), (30.0, 0.0), (30.0, 7.0), (0.0, 2.0)];
    let mut m = Mesh::default();
    for y in [0.0f32, 20.0] {
        for (x, z) in profile {
            m.v.push(Vec3::new(75.0 + x, 80.0 + y, z));
        }
    }
    // Two caps (fans) and the four sides.
    m.t.extend([[0, 1, 2], [0, 2, 3], [4, 6, 5], [4, 7, 6]]);
    for k in 0..4u32 {
        let j = (k + 1) % 4;
        m.t.push([k, k + 4, j + 4]);
        m.t.push([k, j + 4, j]);
    }
    if m.volume() < 0.0 {
        for t in &mut m.t {
            t.swap(1, 2);
        }
    }
    let mut p = FdmProcess::default();
    p.layer_height = 0.2;
    p.first_layer_height = 0.2;
    p.zaa_enabled = zaa;
    job(m, p)
}

fn contour_features(f: u32) -> bool {
    [Feature::TopSurface, Feature::Ironing, Feature::OuterWall, Feature::InnerWall, Feature::OverhangWall]
        .iter()
        .any(|x| *x as u32 == f)
}

#[test]
fn z_contouring_off_changes_nothing_even_with_its_settings_moved() {
    let plain = slice(&dome_job(false), &Progress::default()).unwrap();
    let mut j = dome_job(false);
    j.process.zaa_min_z = 0.12;
    j.process.zaa_wall_angle = 10.0;
    j.process.zaa_keep_direction = true;
    let moved = slice(&j, &Progress::default()).unwrap();
    assert_eq!(plain.gcode, moved.gcode);
    assert_eq!(plain.contoured_lines, 0);
}

#[test]
fn z_contouring_follows_a_ramp_within_its_limits() {
    let j = ramp_job(true);
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.contoured_lines > 20, "only {} lines contoured", r.contoured_lines);
    let min_z = j.process.zaa_min_z;
    let eps = 2e-3;
    let mut varied_top_layers = 0;
    for (li, l) in r.layers.iter().enumerate().skip(1) {
        let segs = &r.segs[..];
        let mine = segs.iter().filter(|s| s.layer as usize == li && s.feature != Feature::Travel as u32);
        let (top, bottom) = (l.z, l.z - l.height);
        let mut zs: Vec<f32> = Vec::new();
        for s in mine {
            let z = s.b[2];
            if !contour_features(s.feature) {
                assert!((z - top).abs() < eps, "layer {li}: feature {} left the layer at {z}", s.feature);
                continue;
            }
            if s.feature == Feature::Ironing as u32 {
                assert!(z <= top + l.height + eps && z >= bottom - 0.1 - eps, "layer {li}: ironing at {z}");
                continue;
            }
            // Never thinner than the lowest contour height, never above the top by more than it.
            assert!(z >= bottom + min_z - eps, "layer {li}: {z} is below {} + {min_z}", bottom);
            assert!(z <= top + min_z + eps, "layer {li}: {z} is too high above {top}");
            let wall = [Feature::OuterWall, Feature::InnerWall, Feature::OverhangWall].iter().any(|f| *f as u32 == s.feature);
            if wall {
                assert!(z <= top + eps, "layer {li}: a wall was raised to {z}");
            }
            if s.feature == Feature::TopSurface as u32 {
                zs.push(z);
                // A lowered line is a thinner line.
                if z < top - 0.03 {
                    assert!(s.height < l.height - 0.02, "layer {li}: lowered to {z} but {} thick", s.height);
                }
            }
        }
        if zs.iter().any(|z| (z - top).abs() > 0.02) {
            varied_top_layers += 1;
        }
    }
    assert!(varied_top_layers > 10, "only {varied_top_layers} layers have a contoured top");
    // The layer list keeps the nominal heights.
    for w in r.layers.windows(2) {
        assert!((w[1].z - w[0].z - w[1].height).abs() < 1e-3);
    }
}

#[test]
fn z_contouring_uses_less_plastic_on_lowered_lines() {
    let flat = slice(&ramp_job(false), &Progress::default()).unwrap();
    let curved = slice(&ramp_job(true), &Progress::default()).unwrap();
    let (e_flat, ..) = replay(&flat.gcode);
    let (e_curved, ..) = replay(&curved.gcode);
    // Lines that drop toward the surface get thinner; it's a small share of the whole.
    assert!(e_curved < e_flat * 1.02, "{e_curved} vs {e_flat}");
    assert!(e_curved > e_flat * 0.85, "{e_curved} vs {e_flat}");
}

#[test]
fn flat_tops_are_left_alone() {
    let mut p = FdmProcess::default();
    p.layer_height = 0.2;
    p.first_layer_height = 0.2;
    p.zaa_enabled = true;
    let r = slice(&job(centered(make_box(Vec3::new(20.0, 20.0, 10.0))), p), &Progress::default()).unwrap();
    assert_eq!(r.contoured_lines, 0);
    for s in r.segs.iter().filter(|s| s.feature != Feature::Travel as u32) {
        let l = &r.layers[s.layer as usize];
        assert!((s.b[2] - l.z).abs() < 1e-3, "{} at {}", s.b[2], l.z);
    }
}

#[test]
fn layers_are_cut_low_for_z_contouring() {
    let layers = vec![plan::Layer { z: 0.2, height: 0.2 }, plan::Layer { z: 0.4, height: 0.2 }, plan::Layer { z: 0.6, height: 0.2 }];
    let mut p = FdmProcess::default();
    let mid = contour::cut_heights(&layers, &p);
    assert!((mid[1] - 0.3).abs() < 1e-9);
    p.zaa_enabled = true;
    p.zaa_min_z = 0.05;
    let low = contour::cut_heights(&layers, &p);
    assert!((low[0] - 0.1).abs() < 1e-9, "the first layer is cut in its middle");
    assert!((low[1] - 0.25).abs() < 1e-9 && (low[2] - 0.45).abs() < 1e-9, "{low:?}");
    // A lowest height above the layer is held inside it.
    p.zaa_min_z = 0.5;
    let held = contour::cut_heights(&layers, &p);
    assert!(held[1] < 0.4 && held[1] > 0.2, "{held:?}");
}

#[test]
fn keep_fill_direction_keeps_the_top_lines_parallel() {
    // The longest top-surface line on each layer, as an angle in [0, pi).
    let angles = |r: &FdmResult| -> Vec<f32> {
        let mut out = Vec::new();
        for li in 1..r.layers.len() {
            let best = r
                .segs
                .iter()
                .filter(|s| s.layer as usize == li && s.feature == Feature::SolidInfill as u32)
                .max_by(|a, b| {
                    let la = (a.b[0] - a.a[0]).hypot(a.b[1] - a.a[1]);
                    let lb = (b.b[0] - b.a[0]).hypot(b.b[1] - b.a[1]);
                    la.total_cmp(&lb)
                });
            if let Some(s) = best {
                if (s.b[0] - s.a[0]).hypot(s.b[1] - s.a[1]) > 5.0 {
                    out.push((s.b[1] - s.a[1]).atan2(s.b[0] - s.a[0]).rem_euclid(std::f32::consts::PI));
                }
            }
        }
        out
    };
    let differ = |v: &[f32]| v.windows(2).filter(|w| ((w[0] - w[1]).abs() - std::f32::consts::FRAC_PI_2).abs() < 0.2).count();
    let mut p = FdmProcess::default();
    p.zaa_enabled = true;
    let boxed = || centered(make_box(Vec3::new(20.0, 20.0, 6.0)));
    let turning = slice(&job(boxed(), p.clone()), &Progress::default()).unwrap();
    p.zaa_keep_direction = true;
    let kept = slice(&job(boxed(), p), &Progress::default()).unwrap();
    let (a, b) = (angles(&turning), angles(&kept));
    assert!(a.len() >= 2 && b.len() >= 2, "{a:?} {b:?}");
    assert!(differ(&a) > 0, "solid layers normally turn: {a:?}");
    assert_eq!(differ(&b), 0, "kept: {b:?}");
}

#[test]
fn z_contouring_warns_when_it_cannot_do_what_was_asked() {
    let mut j = dome_job(true);
    j.process.zaa_min_z = 0.5;
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("lowest contour height")), "{:?}", r.warnings);
}

#[test]
fn a_dome_gets_its_walls_lowered_toward_the_curve() {
    let r = slice(&dome_job(true), &Progress::default()).unwrap();
    let lowered = r
        .segs
        .iter()
        .filter(|s| s.feature == Feature::OuterWall as u32)
        .filter(|s| s.b[2] < r.layers[s.layer as usize].z - 0.02)
        .count();
    assert!(lowered > 500, "{lowered} outer wall lines lowered");
    // Turning the wall angle off keeps walls on the layer unless the surface itself is lower.
    let mut j = dome_job(true);
    j.process.zaa_wall_angle = 0.0;
    let r0 = slice(&j, &Progress::default()).unwrap();
    let lowered0 = r0
        .segs
        .iter()
        .filter(|s| s.feature == Feature::OuterWall as u32)
        .filter(|s| s.b[2] < r0.layers[s.layer as usize].z - 0.02)
        .count();
    assert!(lowered0 < lowered, "{lowered0} vs {lowered}");
}

#[test]
fn skirt_goes_round_a_part_that_leans_out_over_its_base() {
    // A cone standing on its tip: 5 mm round at the bed, 15 mm round at the top. The skirt has
    // to clear the widest layer, not just the small first one (issue #111).
    let cone = make_frustum(Vec3::ZERO, Vec3::new(0.0, 0.0, 15.0), 5.0, 15.0, 64);
    let p = FdmProcess::default();
    let want = 15.0 + p.skirt_distance;
    let r = slice(&job(centered(cone), p), &Progress::default()).unwrap();
    let skirt: Vec<f32> = r.segs.iter().filter(|s| s.feature == Feature::Skirt as u32).map(|s| ((s.a[0] - 90.0).powi(2) + (s.a[1] - 90.0).powi(2)).sqrt()).collect();
    assert!(!skirt.is_empty(), "no skirt");
    let nearest = skirt.iter().cloned().fold(f32::MAX, f32::min);
    assert!(nearest > want - 0.5, "skirt comes within {nearest:.1} mm of the middle, wanted {want:.1}");
    assert!(nearest < want + 1.0, "skirt is {nearest:.1} mm out, wanted {want:.1}");
}

#[test]
fn every_brand_printer_slices_the_starter_model_on_its_bed() {
    for printer in crate::profiles::brand_fdm_printers() {
        let bear = crate::shapes::starter_bear(0.5);
        let (lo, hi) = bear.bounds();
        let centre = Vec3::new(printer.bed_x / 2.0, printer.bed_y / 2.0, 0.0) - Vec3::new((lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0, lo.z);
        let mut j = job(bear.transformed(&Mat4::from_translation(centre)), FdmProcess::default());
        j.printer = printer.clone();
        let r = slice(&j, &Progress::default()).unwrap();
        assert!(r.warnings.is_empty(), "{}: {:?}", printer.name, r.warnings);
        let (e_mm, mn, mx, _) = replay(&r.gcode);
        assert!(e_mm > 100.0, "{}: {e_mm} mm of filament", printer.name);
        assert!(mn.x >= -2.5 && mn.y >= -2.5 && mx.x <= printer.bed_x + 0.5 && mx.y <= printer.bed_y + 0.5, "{}: moves from {mn:?} to {mx:?}", printer.name);
    }
}

/// Slices a calibration print on a Klipper printer the way the app lays it out.
fn slice_calibration(c: crate::shapes::Calibration) -> (String, Vec<crate::scene::PlateObject>) {
    let cat = Catalogue::builtin();
    let mut printer = cat.fdm_printers.iter().find(|p| p.name == "Voron 2.4 350").unwrap().clone();
    printer.start_gcode = "G28".into();
    let mut objects = crate::scene::calibration_objects(c.parts, c.fixed_layout, glam::Vec2::new(printer.bed_x, printer.bed_y));
    if !c.fixed_layout {
        crate::scene::arrange_avoiding(&mut objects, glam::Vec2::new(printer.bed_x, printer.bed_y), 5.0, &[]);
    }
    let mut j = job(make_box(Vec3::ONE), FdmProcess::default());
    j.objects = objects
        .iter()
        .map(|o| JobObject { name: o.name.clone(), mesh: o.world_mesh(), flow: o.flow, infill: o.infill, walls: o.walls, pressure_advance: o.pressure_advance, ..Default::default() })
        .collect();
    j.printer = printer;
    j.z_changes = c.z_changes;
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    (r.gcode, objects)
}

/// Reads G-code like a printer: for every extruding move, the height, the position and the
/// value the last matching command set (`key=` inside the line, e.g. "ADVANCE=").
fn extrusions_with(gcode: &str, command: &str, key: &str) -> Vec<(f32, f32, f32, f32)> {
    let (mut x, mut y, mut z, mut value) = (0f32, 0f32, 0f32, f32::NAN);
    let mut out = Vec::new();
    for line in gcode.lines() {
        let code = line.split(';').next().unwrap_or("").trim();
        if code.starts_with(command) {
            if let Some(v) = code.split_whitespace().find_map(|w| w.strip_prefix(key)).and_then(|v| v.parse().ok()) {
                value = v;
            }
            continue;
        }
        if !(code.starts_with("G1 ") || code.starts_with("G0 ") || code.starts_with("G2 ") || code.starts_with("G3 ")) {
            continue;
        }
        let mut e = 0.0;
        for w in code.split_whitespace().skip(1) {
            let (k, v) = w.split_at(1);
            let v: f32 = v.parse().unwrap_or(0.0);
            match k {
                "X" => x = v,
                "Y" => y = v,
                "Z" => z = v,
                "E" => e = v,
                _ => {}
            }
        }
        // An un-retract has no X or Y: it lays nothing down where it stands.
        if e > 0.0 && (code.contains('X') || code.contains('Y')) {
            out.push((x, y, z, value));
        }
    }
    out
}

#[test]
fn pressure_advance_lines_set_each_lines_own_value() {
    use crate::shapes::CalTest;
    let setup = CalTest::PressureAdvanceLines.setup(&FdmPrinter::default());
    let values = setup.values();
    let (g, objects) = slice_calibration(setup.build());
    let moves = extrusions_with(&g, "SET_PRESSURE_ADVANCE", "ADVANCE=");
    // The lines stand 4 mm apart front to back; group the plastic laid above the first
    // layer by line, and each line must have been printed with its own value only.
    // The start marker (the first object) and the skirt stand outside the lines.
    let (lo, hi) = crate::scene::world_bounds_of(&objects[1..]).unwrap();
    let on_lines = |m: &&(f32, f32, f32, f32)| m.0 > lo.x - 0.3 && m.0 < hi.x + 0.3 && m.1 > lo.y - 0.3 && m.1 < hi.y + 0.3;
    let lines: Vec<_> = moves.iter().filter(|m| m.2 > 0.25 && m.3.is_finite()).filter(on_lines).collect();
    let y0 = lines.iter().map(|m| m.1).fold(f32::MAX, f32::min);
    for (i, k) in values.iter().enumerate() {
        let here: Vec<f32> = lines.iter().filter(|m| ((m.1 - y0) / 4.0).round() as usize == i).map(|m| m.3).collect();
        assert!(!here.is_empty(), "line {i} printed nothing");
        let bad: Vec<_> = lines.iter().filter(|m| ((m.1 - y0) / 4.0).round() as usize == i && (m.3 - k).abs() > 1e-4).collect();
        assert!(bad.is_empty(), "line {i} should print at {k}, y0 {y0}, wrong: {:?}", &bad[..bad.len().min(4)]);
    }
}

#[test]
fn the_pressure_advance_pattern_prints_every_chevron_with_its_value() {
    use crate::shapes::CalTest;
    let setup = CalTest::PressureAdvancePattern.setup(&FdmPrinter::default());
    let (g, _) = slice_calibration(setup.build());
    let used: std::collections::BTreeSet<i32> = extrusions_with(&g, "SET_PRESSURE_ADVANCE", "ADVANCE=").iter().filter(|m| m.3.is_finite()).map(|m| (m.3 * 1000.0).round() as i32).collect();
    let wanted: std::collections::BTreeSet<i32> = setup.values().iter().map(|v| (v * 1000.0).round() as i32).collect();
    assert_eq!(used, wanted);
}

#[test]
fn tower_steps_change_at_their_heights() {
    use crate::shapes::CalTest;
    for (test, command, key) in [
        (CalTest::ShaperFrequency, "SET_INPUT_SHAPER", "SHAPER_FREQ_X="),
        (CalTest::ShaperDamping, "SET_INPUT_SHAPER", "DAMPING_RATIO_X="),
        (CalTest::Cornering, "SET_VELOCITY_LIMIT SQUARE", "SQUARE_CORNER_VELOCITY="),
    ] {
        let setup = test.setup(&FdmPrinter::default());
        let values = setup.values();
        let (g, _) = slice_calibration(setup.build());
        let moves = extrusions_with(&g, command, key);
        // Steps are 4 mm tall above a 1 mm base; look at the middle of each one.
        for (i, v) in values.iter().enumerate() {
            let mid = 1.0 + i as f32 * 4.0 + 2.0;
            let here: Vec<f32> = moves.iter().filter(|m| (m.2 - mid).abs() < 0.15).map(|m| m.3).collect();
            assert!(!here.is_empty(), "{test:?}: nothing printed at {mid} mm");
            assert!(here.iter().all(|x| (x - v).abs() < 1e-3), "{test:?} at {mid} mm should be {v}, got {:?}", &here[..here.len().min(3)]);
        }
    }
}

#[test]
fn object_labels_wrap_the_objects_own_moves() {
    let mut j = job(centered(make_box(Vec3::splat(10.0))), FdmProcess::default());
    let mut second = j.objects[0].clone();
    second.name = "second".into();
    second.mesh = make_box(Vec3::splat(10.0)).transformed(&Mat4::from_translation(Vec3::new(130.0, 90.0, 0.0)));
    j.objects.push(second);
    j.printer.label_objects = true;
    j.printer.firmware = Firmware::Klipper;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    // Every label pair has plastic inside it, and no plastic is laid outside a label.
    let mut inside: Option<String> = None;
    let mut laid_inside = 0;
    for line in g.lines().skip_while(|l| !l.starts_with(";LAYER_CHANGE")) {
        if let Some(n) = line.strip_prefix("EXCLUDE_OBJECT_START NAME=") {
            inside = Some(n.to_string());
            laid_inside = 0;
        } else if line.starts_with("EXCLUDE_OBJECT_END") {
            assert!(laid_inside > 0, "{inside:?} wraps no plastic");
            inside = None;
        } else if line.starts_with("G1 ") && line.contains(" E") && !line.contains(" E-") && line.contains('X') {
            if inside.is_some() {
                laid_inside += 1;
            } else if !line.contains("Z") {
                // Skirt and brim belong to no object.
                continue;
            }
        }
    }
}

/// Plastic in a sliced job, in mm³, without the prime line.
fn plastic(j: &mut FdmJob) -> (f64, FdmResult) {
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    let r = slice(j, &Progress::default()).unwrap();
    let (e_mm, ..) = replay(&r.gcode);
    let f = &j.filaments[0];
    let area = std::f64::consts::PI * (f.diameter as f64).powi(2) / 4.0;
    (e_mm * area / f.flow as f64, r)
}

fn rib(width: f32) -> FdmJob {
    let mut p = FdmProcess::default();
    p.skirt_loops = 0;
    p.elephant_foot = 0.0;
    p.brim_width = 0.0;
    job(centered(make_box(Vec3::new(width, 20.0, 5.0))), p)
}

#[test]
fn variable_walls_fill_a_rib_too_thin_for_a_loop() {
    // 0.6 mm is too narrow for a loop of 0.4 mm lines: one line as wide as the rib.
    let volume = 0.6 * 20.0 * 5.0;
    let mut j = rib(0.6);
    j.process.wall_generator = WallGenerator::Variable;
    let (v, r) = plastic(&mut j);
    assert!((v - volume).abs() / volume < 0.15, "variable walls used {v:.1} mm³ for {volume} mm³");
    let w = widths_of(&r, Feature::OuterWall);
    assert!(!w.is_empty());
    let nozzle = j.printer.nozzle as f32;
    assert!(w.iter().all(|&w| w >= nozzle * 0.5 - 1e-3 && w <= 0.75), "{:?}", w.iter().fold((9f32, 0f32), |a, &w| (a.0.min(w), a.1.max(w))));
    assert!(w.iter().any(|&w| (w - 0.6).abs() < 0.08), "no line near the rib's width");
}

#[test]
fn variable_walls_fill_the_gap_between_loops() {
    // 1.3 mm takes one loop with a gap between its sides; the gap gets a line of its width.
    let volume = 1.3 * 20.0 * 5.0;
    let mut j = rib(1.3);
    j.process.wall_generator = WallGenerator::Variable;
    let (v, _) = plastic(&mut j);
    assert!((v - volume).abs() / volume < 0.1, "variable walls used {v:.1} mm³ for {volume} mm³");
    // Classic folds a second loop into the same space and overfills it.
    let (classic, _) = plastic(&mut rib(1.3));
    assert!((v - volume).abs() < (classic - volume).abs(), "variable {v:.1}, classic {classic:.1}");
}

#[test]
fn variable_walls_leave_a_thick_part_like_classic() {
    // Where every loop fits there is nothing for the variable lines to do.
    let mut a = job(centered(make_box(Vec3::splat(12.0))), FdmProcess::default());
    let mut b = job(centered(make_box(Vec3::splat(12.0))), FdmProcess::default());
    b.process.wall_generator = WallGenerator::Variable;
    let (va, _) = plastic(&mut a);
    let (vb, _) = plastic(&mut b);
    assert!((va - vb).abs() / va < 0.02, "classic {va:.1}, variable {vb:.1}");
}

/// One extrusion read back from G-code: length in mm, flow in mm³/s, the pressure advance
/// set at the time, and whether a travel or retraction came between it and the one before.
struct Laid {
    length: f64,
    flow: f64,
    time: f64,
    pa: f64,
    joined: bool,
}

fn laid(j: &FdmJob, gcode: &str) -> Vec<Laid> {
    let f = &j.filaments[0];
    let mm3_per_e = std::f64::consts::PI * (f.diameter as f64).powi(2) / 4.0 / f.flow as f64;
    let (mut x, mut y, mut feed, mut pa, mut joined) = (0f64, 0f64, 0f64, f64::NAN, false);
    let mut out = Vec::new();
    for line in gcode.lines() {
        let code = line.split(';').next().unwrap_or("").trim();
        if let Some(v) = code.strip_prefix("SET_PRESSURE_ADVANCE ADVANCE=") {
            pa = v.trim().parse().unwrap_or(f64::NAN);
            continue;
        }
        if !code.starts_with("G1 ") {
            continue;
        }
        let (mut nx, mut ny, mut e) = (x, y, 0.0);
        for w in code.split_whitespace().skip(1) {
            let (k, v) = w.split_at(1);
            let v: f64 = v.parse().unwrap_or(0.0);
            match k {
                "X" => nx = v,
                "Y" => ny = v,
                "F" => feed = v / 60.0,
                "E" => e = v,
                _ => {}
            }
        }
        let d = ((nx - x).powi(2) + (ny - y).powi(2)).sqrt();
        if e > 0.0 && d > 1e-6 {
            out.push(Laid { length: d, flow: e * mm3_per_e * feed / d, time: d / feed, pa, joined });
            joined = true;
        } else {
            joined = false;
        }
        x = nx;
        y = ny;
    }
    out
}

fn klipper_cube() -> FdmJob {
    let mut p = FdmProcess::default();
    p.skirt_loops = 0;
    p.infill_density = 30.0;
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), p);
    j.printer.firmware = crate::profiles::Firmware::Klipper;
    j.printer.arc_fitting = false;
    j.printer.start_gcode = "G28".into();
    j
}

#[test]
fn adaptive_pressure_advance_follows_the_flow() {
    let mut j = klipper_cube();
    j.filaments[0].adaptive_pa = true;
    j.filaments[0].pa_points = "1, 1000, 0.06\n15, 1000, 0.02".into();
    let model = super::flow::PaModel::parse(&j.filaments[0].pa_points).unwrap();
    let r = slice(&j, &Progress::default()).unwrap();
    let moves = laid(&j, &r.gcode);
    let values: std::collections::BTreeSet<i64> = moves.iter().filter(|m| m.pa.is_finite()).map(|m| (m.pa * 1000.0).round() as i64).collect();
    assert!(values.len() >= 3, "only {values:?}");
    // Each stretch of one value: its mean flow gives that value back.
    let mut i = 0;
    let mut checked = 0;
    while i < moves.len() {
        let mut k = i;
        let (mut sum, mut len) = (0.0, 0.0);
        while k < moves.len() && moves[k].pa.to_bits() == moves[i].pa.to_bits() {
            sum += moves[k].flow * moves[k].length;
            len += moves[k].length;
            k += 1;
        }
        if moves[i].pa.is_finite() && len > 5.0 {
            let want = model.value(sum / len, 1000.0);
            assert!((want - moves[i].pa).abs() < 0.004, "flow {:.2} wants {want:.3}, set {}", sum / len, moves[i].pa);
            checked += 1;
        }
        i = k;
    }
    assert!(checked >= 3);
    // Without the switch the file has no such lines.
    let mut plain = klipper_cube();
    plain.filaments[0].pa_points = j.filaments[0].pa_points.clone();
    assert!(!slice(&plain, &Progress::default()).unwrap().gcode.contains("SET_PRESSURE_ADVANCE"));
}

#[test]
fn flow_never_changes_faster_than_the_limit() {
    let mut j = klipper_cube();
    j.objects[0].mesh = centered(make_cylinder(10.0, 4.0, 64));
    // The scarf seam ramps the flow up and down along the outer wall.
    j.process.scarf_seam = true;
    let free = slice(&j, &Progress::default()).unwrap();
    let slope = 10.0;
    j.process.max_flow_change = slope as f32;
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(r.total_time > free.total_time, "limiting the flow change should take longer");
    let moves = laid(&j, &r.gcode);
    let mut pairs = 0;
    for w in moves.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        // Very short moves read back too roughly from the rounded numbers.
        if !b.joined || a.length < 0.3 || b.length < 0.3 || a.flow < 0.2 || b.flow < 0.2 {
            continue;
        }
        // A climb fits in the time of the move that climbs, a fall in the one before it.
        let time = if b.flow > a.flow { b.time } else { a.time };
        assert!((b.flow - a.flow).abs() <= slope * time + 0.1, "{:.2} to {:.2} in {time:.3} s", a.flow, b.flow);
        pairs += 1;
    }
    assert!(pairs > 100);
}

#[test]
fn short_infill_lines_get_less_plastic_in_small_areas() {
    let small = || {
        let mut j = klipper_cube();
        j.objects[0].mesh = centered(make_box(Vec3::new(5.0, 5.0, 3.0)));
        j.process.infill_density = 100.0;
        j.process.infill_pattern = InfillPattern::Rectilinear;
        j
    };
    let mut a = small();
    let mut b = small();
    b.process.small_area_flow = true;
    let (va, ra) = plastic(&mut a);
    let (vb, rb) = plastic(&mut b);
    // The walls stay the same; infill lines shorter than 10 mm get less.
    let walls = |r: &FdmResult| r.filament_by_feature[Feature::OuterWall as usize] + r.filament_by_feature[Feature::InnerWall as usize];
    assert!((walls(&ra) - walls(&rb)).abs() < 1e-3);
    assert!(vb < va * 0.97 && vb > va * 0.75, "{va:.1} then {vb:.1}");
}

/// An upside-down cone: every layer reaches out past the one below by `spread` mm per mm of height.
fn overhang_job(spread: f32) -> FdmJob {
    let h = 8.0;
    let mesh = make_frustum(Vec3::ZERO, Vec3::new(0.0, 0.0, h), 4.0, 4.0 + spread * h, 64);
    let mut p = FdmProcess::default();
    p.skirt_loops = 0;
    let mut j = job(centered(mesh), p);
    j.filaments[0].min_layer_time = 0.0;
    j
}

/// Which way the outer wall of each layer runs: +1 counter-clockwise, -1 clockwise.
fn outer_turns(r: &FdmResult) -> Vec<i32> {
    let mut area = vec![0f64; r.layers.len()];
    for s in r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32 || s.feature == Feature::OverhangWall as u32) {
        let (a, b) = ((s.a[0] - 90.0) as f64, (s.a[1] - 90.0) as f64);
        let (c, d) = ((s.b[0] - 90.0) as f64, (s.b[1] - 90.0) as f64);
        area[s.layer as usize] += a * d - c * b;
    }
    area.iter().map(|a| if *a > 1.0 { 1 } else if *a < -1.0 { -1 } else { 0 }).collect()
}

#[test]
fn walls_over_overhangs_turn_round_every_other_layer() {
    let mut j = overhang_job(1.5);
    let plain = outer_turns(&slice(&j, &Progress::default()).unwrap());
    assert!(plain[5..30].windows(2).all(|w| w[0] == w[1]), "{plain:?}");
    j.process.reverse_overhangs = true;
    let turned = outer_turns(&slice(&j, &Progress::default()).unwrap());
    assert!(turned[5..30].windows(2).all(|w| w[0] == -w[1] && w[0] != 0), "{turned:?}");
}

#[test]
fn walls_slow_down_over_an_edge_that_may_have_curled() {
    let mut j = overhang_job(1.5);
    j.process.speed_overhang = 11.0;
    let slow = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32 || s.feature == Feature::InnerWall as u32).filter(|s| (s.speed - 11.0).abs() < 0.01).count();
    let plain = slice(&j, &Progress::default()).unwrap();
    assert_eq!(slow(&plain), 0);
    j.process.slow_curled = true;
    let careful = slice(&j, &Progress::default()).unwrap();
    assert!(slow(&careful) > 100, "{}", slow(&careful));
    assert!(careful.total_time > plain.total_time);
}

#[test]
fn the_overhang_fan_can_start_before_a_line_hangs_entirely() {
    // A gentle slope: lines hang part of their width, never all of it.
    let mut j = overhang_job(0.9);
    j.filaments[0].fan_max = 60.0;
    j.filaments[0].fan_min = 60.0;
    j.filaments[0].fan_bridge = 100.0;
    let boosts = |g: &str| g.lines().filter(|l| l.starts_with("M106 S255")).count();
    let plain = slice(&j, &Progress::default()).unwrap();
    assert_eq!(boosts(&plain.gcode), 0);
    j.process.overhang_fan_from = 25.0;
    let fanned = slice(&j, &Progress::default()).unwrap();
    assert!(boosts(&fanned.gcode) > 10, "{}", boosts(&fanned.gcode));
    // The fan goes back to the layer's speed after each overhang.
    assert!(fanned.gcode.matches("M106 S153").count() >= boosts(&fanned.gcode) - 1);
}

#[test]
fn printable_overhangs_need_no_support() {
    // A plate on a thin stem: filled from below, the steepest slope is left.
    let mut mesh = make_box(Vec3::new(20.0, 20.0, 2.0)).transformed(&Mat4::from_translation(Vec3::new(0.0, 0.0, 10.0)));
    mesh.append(&make_box(Vec3::new(4.0, 4.0, 10.0)).transformed(&Mat4::from_translation(Vec3::new(8.0, 8.0, 0.0))));
    let mut j = job(centered(mesh), FdmProcess::default());
    j.process.skirt_loops = 0;
    let width_at = |r: &FdmResult, z: f32| {
        let v: Vec<f32> = r.segs.iter().filter(|s| s.feature != Feature::Travel as u32 && (s.a[2] - z).abs() < 0.05).map(|s| s.a[0]).collect();
        v.iter().cloned().fold(f32::MIN, f32::max) - v.iter().cloned().fold(f32::MAX, f32::min)
    };
    let plain = slice(&j, &Progress::default()).unwrap();
    j.process.make_printable = true;
    j.process.printable_angle = 45.0;
    let filled = slice(&j, &Progress::default()).unwrap();
    // 4 mm below the plate, a 45° slope reaches 6 mm further out on each side than the stem.
    let (a, b) = (width_at(&plain, 6.0), width_at(&filled, 6.0));
    assert!(a < 4.5 && (b - 12.0).abs() < 1.0, "stem {a}, filled {b}");
}

/// A 20 mm square block from `z0` to `z1` with a square hole of `hole` mm through its middle.
fn frame(hole: f32, z0: f32, z1: f32) -> Mesh {
    let (a, b, h) = (10.0 - hole * 0.5, 10.0 + hole * 0.5, z1 - z0);
    let part = |x0: f32, y0: f32, x1: f32, y1: f32| make_box(Vec3::new(x1 - x0, y1 - y0, h)).transformed(&Mat4::from_translation(Vec3::new(x0, y0, z0)));
    let mut m = part(0.0, 0.0, a, 20.0);
    m.append(&part(b, 0.0, 20.0, 20.0));
    m.append(&part(a, 0.0, b, a));
    m.append(&part(a, b, b, 20.0));
    m
}

fn bridge_segs(r: &FdmResult, layer: u32) -> Vec<&PreviewSeg> {
    r.segs.iter().filter(|s| s.layer == layer && s.feature == Feature::Bridge as u32).collect()
}

/// The main direction of a layer's bridge lines, in radians from 0 to π.
fn bridge_direction(r: &FdmResult, layer: u32) -> f64 {
    let (mut c, mut s) = (0.0, 0.0);
    for seg in bridge_segs(r, layer) {
        let (dx, dy) = ((seg.b[0] - seg.a[0]) as f64, (seg.b[1] - seg.a[1]) as f64);
        let a = dy.atan2(dx) * 2.0;
        let l = (dx * dx + dy * dy).sqrt();
        c += a.cos() * l;
        s += a.sin() * l;
    }
    (s.atan2(c) * 0.5).rem_euclid(std::f64::consts::PI)
}

#[test]
fn counterbores_bridge_wall_to_wall() {
    let mut mesh = frame(10.0, 0.0, 3.0);
    mesh.append(&frame(4.0, 3.0, 6.0));
    let mut j = job(centered(mesh), FdmProcess::default());
    j.process.skirt_loops = 0;
    let step = 15; // the first layer above 3 mm
    // Bridge lines that end next to the narrow hole hang there, held at one end only.
    let ends_at_hole = |r: &FdmResult| {
        // Distance from the 4 mm hole: its walls take about a millimetre.
        let near = |p: [f32; 3]| (((p[0] - 100.0).abs() - 2.0).max(0.0)).hypot(((p[1] - 100.0).abs() - 2.0).max(0.0)) < 1.6;
        bridge_segs(r, step).iter().flat_map(|s| [s.a, s.b]).filter(|p| near(*p)).count()
    };
    let plain = slice(&j, &Progress::default()).unwrap();
    assert!(!bridge_segs(&plain, step).is_empty());
    assert!(ends_at_hole(&plain) > 0);
    j.process.counterbore_bridging = true;
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(bridge_segs(&r, step).len() > 4);
    assert_eq!(ends_at_hole(&r), 0);
    // The next layer bridges the slot, across the first.
    assert!(!bridge_segs(&r, step + 1).is_empty());
    let turn = (bridge_direction(&r, step + 1) - bridge_direction(&r, step)).rem_euclid(std::f64::consts::PI);
    assert!((turn - std::f64::consts::FRAC_PI_2).abs() < 0.2, "turned {turn}");
}

#[test]
fn solid_layers_on_sparse_infill_can_be_internal_bridges() {
    let mut j = job(centered(make_box(Vec3::splat(20.0))), FdmProcess::default());
    j.process.skirt_loops = 0;
    let plain = slice(&j, &Progress::default()).unwrap();
    assert_eq!(plain.filament_by_feature[Feature::Bridge as usize], 0.0);
    j.process.internal_bridges = true;
    let full = slice(&j, &Progress::default()).unwrap();
    let layers: std::collections::BTreeSet<u32> = full.segs.iter().filter(|s| s.feature == Feature::Bridge as u32).map(|s| s.layer).collect();
    // One layer: the first solid one under the top.
    assert_eq!(layers.len(), 1, "{layers:?}");
    let top = full.layers.len() as u32 - j.process.top_layers;
    assert_eq!(*layers.iter().next().unwrap(), top);
    j.process.internal_bridge_density = 50.0;
    j.process.internal_bridge_flow = 1.2;
    let half = slice(&j, &Progress::default()).unwrap();
    let (a, b) = (full.filament_by_feature[Feature::Bridge as usize], half.filament_by_feature[Feature::Bridge as usize]);
    // Half the lines, each with 1.2 times the plastic.
    assert!((b / a - 0.6).abs() < 0.1, "{a} then {b}");
}

#[test]
fn an_extra_bridge_layer_crosses_the_first() {
    let mut j = job(centered(table()), FdmProcess::default());
    j.process.skirt_loops = 0;
    let layers_of = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::Bridge as u32).map(|s| s.layer).collect::<std::collections::BTreeSet<u32>>();
    let plain = slice(&j, &Progress::default()).unwrap();
    let one = layers_of(&plain);
    assert_eq!(one.len(), 1, "{one:?}");
    j.process.extra_bridge_layer = true;
    let r = slice(&j, &Progress::default()).unwrap();
    let two: Vec<u32> = layers_of(&r).into_iter().collect();
    assert_eq!(two.len(), 2, "{two:?}");
    assert_eq!(two[1], two[0] + 1);
    let turn = (bridge_direction(&r, two[1]) - bridge_direction(&r, two[0])).rem_euclid(std::f64::consts::PI);
    assert!((turn - std::f64::consts::FRAC_PI_2).abs() < 0.2, "turned {turn}");
}

/// How close sparse infill comes to the surface of a ball of radius 12 on the bed, above its middle.
fn nearest_sparse_to_dome(r: &FdmResult) -> f32 {
    let c = Vec3::new(90.0, 90.0, 12.0);
    r.segs
        .iter()
        .filter(|s| s.feature == Feature::SparseInfill as u32 && s.a[2] > 13.0)
        .flat_map(|s| [Vec3::from(s.a), Vec3::from(s.b)])
        .map(|p| 12.0 - p.distance(c))
        .fold(f32::MAX, f32::min)
}

fn ball_job() -> FdmJob {
    let mut p = FdmProcess::default();
    p.walls = 3;
    p.top_layers = 7;
    p.skirt_loops = 0;
    let mut j = job(centered(crate::mesh::make_sphere(Vec3::new(0.0, 0.0, 12.0), 12.0, 96, 64)), p);
    j.filaments[0].min_layer_time = 0.0;
    j
}

#[test]
fn sloped_tops_keep_their_shell_thickness() {
    let mut j = ball_job();
    // Three walls are about 1.2 mm across; seven top layers 1.4 mm deep.
    let shell = (j.process.outer_line_width + 2.0 * 0.4) as f32;
    let (v0, plain) = plastic(&mut j);
    let thin = nearest_sparse_to_dome(&plain);
    assert!(thin < shell * 0.75, "already {thin} mm without the check");
    j.process.shell_check = ShellCheck::All;
    let (v1, all) = plastic(&mut j);
    // Sparse lines reach a little into the solid they meet.
    assert!(nearest_sparse_to_dome(&all) > shell - 0.15, "{} against {shell}", nearest_sparse_to_dome(&all));
    j.process.shell_check = ShellCheck::Critical;
    let (v2, critical) = plastic(&mut j);
    let mid = nearest_sparse_to_dome(&critical);
    assert!(mid > thin && mid < nearest_sparse_to_dome(&all) + 1e-3);
    // Solid lines are denser than sparse ones: a little more plastic, never less.
    assert!(v0 < v2 && v2 <= v1 && v1 < v0 * 1.05, "{v0:.0}, {v2:.0}, {v1:.0}");
}

#[test]
fn a_solid_layer_every_few_layers() {
    let mut j = job(centered(make_box(Vec3::splat(20.0))), FdmProcess::default());
    j.process.skirt_loops = 0;
    j.process.solid_every = 10;
    let r = slice(&j, &Progress::default()).unwrap();
    let solid_layers: std::collections::BTreeSet<u32> = r.segs.iter().filter(|s| s.feature == Feature::SolidInfill as u32).map(|s| s.layer).collect();
    let top = r.layers.len() as u32 - j.process.top_layers;
    let middle: Vec<u32> = solid_layers.into_iter().filter(|&l| l > j.process.bottom_layers && l < top).collect();
    assert_eq!(middle, vec![9, 19, 29, 39, 49, 59, 69, 79, 89]);
}

fn fuzzy_cylinder(noise: FuzzyNoise, how: FuzzyHow) -> (FdmJob, FdmResult) {
    let mut p = FdmProcess::default();
    p.skirt_loops = 0;
    p.fuzzy_skin = true;
    p.fuzzy_thickness = 0.4;
    p.fuzzy_noise = noise;
    p.fuzzy_how = how;
    let mut j = job(centered(make_cylinder(8.0, 4.0, 128)), p);
    j.filaments[0].min_layer_time = 0.0;
    let r = slice(&j, &Progress::default()).unwrap();
    (j, r)
}

/// How far the outer wall's points lie from its smooth middle line, smallest and largest.
fn outer_wall_spread(j: &FdmJob, r: &FdmResult) -> (f32, f32) {
    let middle = 8.0 - j.process.outer_line_width * 0.5;
    r.segs
        .iter()
        .filter(|s| s.feature == Feature::OuterWall as u32 && s.layer > 0)
        .map(|s| ((s.b[0] - 90.0).hypot(s.b[1] - 90.0)) - middle)
        .fold((f32::MAX, f32::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)))
}

#[test]
fn every_fuzzy_skin_pattern_stays_within_its_thickness() {
    for noise in FuzzyNoise::ALL {
        let (j, r) = fuzzy_cylinder(noise, FuzzyHow::Position);
        let (lo, hi) = outer_wall_spread(&j, &r);
        // The 128-sided outline sits a hair inside the true circle.
        assert!(lo > -0.21 && hi < 0.21, "{noise:?}: {lo}..{hi}");
        assert!(hi - lo > 0.2, "{noise:?} hardly moves: {lo}..{hi}");
        // The same settings give the same file.
        let (_, again) = fuzzy_cylinder(noise, FuzzyHow::Position);
        assert!(r.gcode == again.gcode, "{noise:?} changed between runs");
    }
    let (_, classic) = fuzzy_cylinder(FuzzyNoise::Classic, FuzzyHow::Position);
    let (_, smooth) = fuzzy_cylinder(FuzzyNoise::Smooth, FuzzyHow::Position);
    assert!(classic.gcode != smooth.gcode);
}

#[test]
fn fuzzy_skin_by_flow_keeps_the_nozzle_on_the_wall() {
    let (j, r) = fuzzy_cylinder(FuzzyNoise::Smooth, FuzzyHow::Flow);
    let (lo, hi) = outer_wall_spread(&j, &r);
    assert!(lo > -0.02 && hi < 0.02, "{lo}..{hi}");
    // The plastic per mm swings by up to half the thickness over the line width.
    let per_mm: Vec<f32> = r.segs.iter().filter(|s| s.feature == Feature::OuterWall as u32 && s.layer > 0).map(|s| s.flow / s.speed).collect();
    let (a, b) = per_mm.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    let swing = 0.2 / j.process.outer_line_width;
    assert!(b / a > 1.0 + swing && b / a < (1.0 + swing) / (1.0 - swing) + 0.05, "{a} to {b}");
    let (_, both) = fuzzy_cylinder(FuzzyNoise::Smooth, FuzzyHow::Both);
    let (lo, hi) = outer_wall_spread(&j, &both);
    assert!(hi - lo > 0.2);
}

fn infill_box(pattern: InfillPattern) -> FdmJob {
    let mut p = FdmProcess::default();
    p.skirt_loops = 0;
    p.infill_pattern = pattern;
    p.infill_density = 20.0;
    let mut j = job(centered(make_box(Vec3::new(40.0, 40.0, 20.0))), p);
    j.filaments[0].min_layer_time = 0.0;
    j
}

#[test]
fn adaptive_cubic_uses_less_plastic_than_cubic() {
    let (cubic, rc) = plastic(&mut infill_box(InfillPattern::Cubic));
    let (adaptive, ra) = plastic(&mut infill_box(InfillPattern::AdaptiveCubic));
    let sparse = |r: &FdmResult| r.filament_by_feature[Feature::SparseInfill as usize];
    assert!(sparse(&ra) < sparse(&rc) * 0.9, "{} against {}", sparse(&ra), sparse(&rc));
    assert!(adaptive < cubic);
    // Dense under the top: the last sparse layers get more than the middle ones.
    let per_layer = |r: &FdmResult, l: u32| r.segs.iter().filter(|s| s.layer == l && s.feature == Feature::SparseInfill as u32).map(|s| Vec3::from(s.a).distance(Vec3::from(s.b))).sum::<f32>();
    let top_sparse = ra.layers.len() as u32 - infill_box(InfillPattern::Cubic).process.top_layers - 1;
    assert!(per_layer(&ra, top_sparse) > per_layer(&ra, 50) * 1.4, "{} against {}", per_layer(&ra, top_sparse), per_layer(&ra, 50));
}

#[test]
fn support_cubic_only_fills_under_the_top() {
    let (_, r) = plastic(&mut infill_box(InfillPattern::SupportCubic));
    let (_, plain) = plastic(&mut infill_box(InfillPattern::Cubic));
    let sparse = |r: &FdmResult| r.filament_by_feature[Feature::SparseInfill as usize];
    // Only a cone under the top, much less than cubic everywhere.
    assert!(sparse(&r) < sparse(&plain) * 0.8 && sparse(&r) > 0.0, "{} against {}", sparse(&r), sparse(&plain));
}

#[test]
fn infill_every_few_layers_keeps_the_plastic() {
    let (one, r1) = plastic(&mut infill_box(InfillPattern::Grid));
    let mut j = infill_box(InfillPattern::Grid);
    j.process.infill_every = 2;
    let (two, r2) = plastic(&mut j);
    assert!((one - two).abs() / one < 0.03, "{one:.0} against {two:.0}");
    let layers = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::SparseInfill as u32).map(|s| s.layer).collect::<std::collections::BTreeSet<u32>>();
    let (l1, l2) = (layers(&r1), layers(&r2));
    // Half as many layers carry sparse infill in the middle of the box.
    let mid = |l: &std::collections::BTreeSet<u32>| l.iter().filter(|&&x| (20..80).contains(&x)).count();
    assert_eq!(mid(&l1), 60);
    assert_eq!(mid(&l2), 30);
    // Several lines side by side: the same plastic.
    let mut k = infill_box(InfillPattern::Grid);
    k.process.infill_lines = 2;
    let (side, _) = plastic(&mut k);
    assert!((one - side).abs() / one < 0.03, "{one:.0} against {side:.0}");
}

#[test]
fn organic_trees_use_less_plastic_than_grid_supports() {
    let run = |kind: SupportKind| {
        let mut j = job(centered(table()), FdmProcess::default());
        j.process.skirt_loops = 0;
        j.process.support = kind;
        let r = slice(&j, &Progress::default()).unwrap();
        r.filament_by_feature[Feature::Support as usize] + r.filament_by_feature[Feature::SupportInterface as usize]
    };
    let (grid, organic) = (run(SupportKind::Normal), run(SupportKind::Organic));
    assert!(organic > 0.0 && organic < grid * 0.8, "organic {organic} against grid {grid}");
}

fn supported_table(tune: impl Fn(&mut FdmProcess)) -> (FdmJob, FdmResult) {
    let mut j = job(centered(table()), FdmProcess::default());
    j.process.skirt_loops = 0;
    j.process.support = SupportKind::Normal;
    tune(&mut j.process);
    let r = slice(&j, &Progress::default()).unwrap();
    (j, r)
}

/// Directions (in whole degrees, 0 to 179) of one kind of line on one layer.
fn directions(r: &FdmResult, layer: u32, f: Feature) -> std::collections::BTreeSet<i32> {
    r.segs
        .iter()
        .filter(|s| s.layer == layer && s.feature == f as u32)
        .filter(|s| Vec3::from(s.a).distance(Vec3::from(s.b)) > 2.0)
        .map(|s| ((s.b[1] - s.a[1]).atan2(s.b[0] - s.a[0]).to_degrees().rem_euclid(180.0).round() as i32) % 180)
        .collect()
}

#[test]
fn support_interface_patterns_lay_their_own_lines() {
    let iface_layer = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::SupportInterface as u32).map(|s| s.layer).max().unwrap();
    let (_, lines) = supported_table(|_| {});
    let top = iface_layer(&lines);
    assert_eq!(directions(&lines, top, Feature::SupportInterface).len(), 1);
    let (_, grid) = supported_table(|p| p.support_interface_pattern = InterfacePattern::Grid);
    assert_eq!(directions(&grid, top, Feature::SupportInterface), [45, 135].into_iter().collect());
    let (_, inter) = supported_table(|p| p.support_interface_pattern = InterfacePattern::Interlaced);
    let both: std::collections::BTreeSet<i32> = directions(&inter, top, Feature::SupportInterface).union(&directions(&inter, top - 1, Feature::SupportInterface)).copied().collect();
    assert_eq!(both, [0, 90].into_iter().collect());
    let (_, rings) = supported_table(|p| p.support_interface_pattern = InterfacePattern::Concentric);
    // Loops round the outline: lines in both directions, closed back on themselves.
    assert!(directions(&rings, top, Feature::SupportInterface).len() >= 2);
}

#[test]
fn the_top_of_the_support_can_be_ironed() {
    let (_, plain) = supported_table(|_| {});
    assert!(plain.segs.iter().all(|s| s.feature != Feature::Ironing as u32));
    let (_, ironed) = supported_table(|p| p.support_ironing = true);
    let layers: std::collections::BTreeSet<u32> = ironed.segs.iter().filter(|s| s.feature == Feature::Ironing as u32).map(|s| s.layer).collect();
    let top = ironed.segs.iter().filter(|s| s.feature == Feature::SupportInterface as u32).map(|s| s.layer).max().unwrap();
    // On the top interface layer only, under the table top.
    assert_eq!(layers.into_iter().collect::<Vec<_>>(), vec![top]);
}

#[test]
fn support_base_patterns_and_thicker_support_layers() {
    let amount = |r: &FdmResult| r.filament_by_feature[Feature::Support as usize];
    let (_, lines) = supported_table(|_| {});
    // Plain lines keep one direction, so each layer's lines stand on the ones below;
    // crossed lines turn a right angle from layer to layer. (The short joins between rows
    // run across, so count length.)
    let along_x = |r: &FdmResult, layer: u32| {
        let (mut x, mut all) = (0.0, 0.0);
        for s in r.segs.iter().filter(|s| s.layer == layer && s.feature == Feature::Support as u32) {
            let d = Vec3::from(s.b) - Vec3::from(s.a);
            all += d.length();
            x += d.x.abs();
        }
        x / all
    };
    for l in [20, 21] {
        assert!(along_x(&lines, l) > 0.8, "layer {l}: {}", along_x(&lines, l));
    }
    let (_, crossed) = supported_table(|p| p.support_base = SupportBase::Crossed);
    let (a, b) = (along_x(&crossed, 20), along_x(&crossed, 21));
    assert!(a.min(b) < 0.2 && a.max(b) > 0.8, "{a} and {b}");
    let (_, honey) = supported_table(|p| p.support_base = SupportBase::Honeycomb);
    assert!(directions(&honey, 20, Feature::Support).len() >= 3, "{:?}", directions(&honey, 20, Feature::Support));
    assert!(amount(&honey) > 0.0);
    let (_, light) = supported_table(|p| p.support_base = SupportBase::Lightning);
    assert!(amount(&light) < amount(&lines), "{} against {}", amount(&light), amount(&lines));
    // Support in layers twice as thick: half the layers carry the body, with the same plastic.
    let (_, thick) = supported_table(|p| p.support_layer_height = 0.4);
    let with_support = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::Support as u32 && (10..50).contains(&s.layer)).map(|s| s.layer).collect::<std::collections::BTreeSet<u32>>().len();
    assert_eq!(with_support(&lines), 40);
    assert_eq!(with_support(&thick), 20);
    assert!((amount(&thick) / amount(&lines) - 1.0).abs() < 0.05, "{} against {}", amount(&thick), amount(&lines));
}

/// A box-shaped part of one kind, given in printed (world) coordinates from `lo` to `hi`.
fn part_box(kind: crate::profiles::PartKind, lo: Vec3, hi: Vec3, tune: impl Fn(&mut crate::profiles::ModifierPart)) -> (crate::profiles::ModifierPart, Mesh) {
    let mut part = crate::profiles::ModifierPart { kind, centre: ((lo + hi) * 0.5).into(), size: (hi - lo).into(), ..Default::default() };
    tune(&mut part);
    let mesh = part.mesh();
    (part, mesh)
}

/// Length of one kind of line whose middle lies in the box `lo`..`hi` (x and y only).
fn length_in(r: &FdmResult, f: Feature, lo: Vec3, hi: Vec3) -> f32 {
    r.segs
        .iter()
        .filter(|s| s.feature == f as u32)
        .filter(|s| {
            let m = (Vec3::from(s.a) + Vec3::from(s.b)) * 0.5;
            m.x > lo.x && m.x < hi.x && m.y > lo.y && m.y < hi.y && m.z > lo.z && m.z < hi.z
        })
        .map(|s| Vec3::from(s.a).distance(Vec3::from(s.b)))
        .sum()
}

#[test]
fn a_cut_out_part_leaves_its_space_empty() {
    use crate::profiles::PartKind;
    let (lo, hi) = (Vec3::new(100.0, 100.0, 5.0), Vec3::new(120.0, 120.0, 15.0));
    // A solid block, so the plastic that goes missing is the hole's.
    let solid = || {
        let mut j = infill_box(InfillPattern::Grid);
        j.process.infill_density = 100.0;
        j
    };
    let (whole, _) = plastic(&mut solid());
    let mut j = solid();
    j.objects[0].parts.push(part_box(PartKind::Negative, lo, hi, |_| {}));
    let (cut, r) = plastic(&mut j);
    // Nothing is laid inside the hole, away from its own new walls.
    let inside = r.segs.iter().filter(|s| s.feature != Feature::Travel as u32).any(|s| {
        let m = (Vec3::from(s.a) + Vec3::from(s.b)) * 0.5;
        m.x > lo.x + 1.0 && m.x < hi.x - 1.0 && m.y > lo.y + 1.0 && m.y < hi.y - 1.0 && m.z > lo.z + 0.5 && m.z < hi.z - 0.5
    });
    assert!(!inside, "something was printed inside the cut-out");
    // The hole is 4 cm³; about that much less plastic goes in (the block itself comes out a
    // little under its volume, as beads leave small gaps).
    let missing = whole - cut;
    assert!(missing > 3000.0 && missing < 4400.0, "{whole} mm³ before, {cut} mm³ with the cut-out");
}

#[test]
fn a_settings_modifier_changes_infill_only_inside_it() {
    use crate::profiles::PartKind;
    // The left half of the 40 mm box, the whole height.
    let (lo, hi) = (Vec3::new(89.0, 89.0, -1.0), Vec3::new(110.0, 131.0, 21.0));
    let (_, plain) = plastic(&mut infill_box(InfillPattern::Grid));
    let mut j = infill_box(InfillPattern::Grid);
    j.objects[0].parts.push(part_box(PartKind::Modifier, lo, hi, |m| {
        m.infill = Some(60.0);
        m.walls = Some(4);
    }));
    let (_, r) = plastic(&mut j);
    let left = |r: &FdmResult| length_in(r, Feature::SparseInfill, Vec3::new(91.0, 91.0, 0.0), Vec3::new(109.0, 129.0, 20.0));
    let right = |r: &FdmResult| length_in(r, Feature::SparseInfill, Vec3::new(111.0, 91.0, 0.0), Vec3::new(129.0, 129.0, 20.0));
    // Three times the density inside: about three times the lines.
    let ratio = left(&r) / left(&plain);
    assert!(ratio > 2.3 && ratio < 3.7, "inside the modifier the infill grew {ratio} times");
    let outside = right(&r) / right(&plain);
    assert!((outside - 1.0).abs() < 0.1, "outside the modifier the infill changed {outside} times");
    // The island is not mostly inside the modifier, so its walls stay as they are.
    let walls = |r: &FdmResult| r.segs.iter().filter(|s| s.feature == Feature::InnerWall as u32).count();
    assert!((walls(&r) as f32 / walls(&plain) as f32 - 1.0).abs() < 0.2);
}

#[test]
fn a_settings_modifier_around_the_whole_model_sets_its_walls() {
    use crate::profiles::PartKind;
    let (_, plain) = plastic(&mut infill_box(InfillPattern::Grid));
    let mut j = infill_box(InfillPattern::Grid);
    j.objects[0].parts.push(part_box(PartKind::Modifier, Vec3::new(80.0, 80.0, -1.0), Vec3::new(140.0, 140.0, 21.0), |m| m.walls = Some(5)));
    let (_, r) = plastic(&mut j);
    let inner = |r: &FdmResult| length_in(r, Feature::InnerWall, Vec3::new(80.0, 80.0, 5.0), Vec3::new(140.0, 140.0, 15.0));
    // Two walls by default (one outer, one inner); five makes four inner loops.
    let ratio = inner(&r) / inner(&plain);
    assert!(ratio > 3.5, "inner walls grew {ratio} times");
}

#[test]
fn a_support_blocker_part_keeps_support_out_and_an_enforcer_adds_it() {
    use crate::profiles::PartKind;
    let left = (Vec3::new(85.0, 85.0, 0.0), Vec3::new(104.0, 135.0, 12.0));
    let (_, plain) = supported_table(|_| {});
    let before = length_in(&plain, Feature::Support, left.0, left.1);
    assert!(before > 100.0, "{before}");
    let mut j = job(centered(table()), FdmProcess::default());
    j.process.skirt_loops = 0;
    j.process.support = SupportKind::Normal;
    j.objects[0].parts.push(part_box(PartKind::SupportBlocker, left.0 - Vec3::Z, left.1 + Vec3::Z * 4.0, |_| {}));
    let r = slice(&j, &Progress::default()).unwrap();
    let after = length_in(&r, Feature::Support, left.0 + Vec3::X, left.1 - Vec3::X);
    assert!(after < before * 0.05, "{before} mm of support before, {after} mm with the blocker");
    // With supports off, an enforcer brings them back where it is, and only there.
    j.process.support = SupportKind::None;
    j.objects[0].parts.clear();
    j.objects[0].parts.push(part_box(PartKind::SupportEnforcer, left.0 - Vec3::Z, left.1 + Vec3::Z * 4.0, |_| {}));
    let r = slice(&j, &Progress::default()).unwrap();
    assert!(length_in(&r, Feature::Support, left.0, left.1) > before * 0.5);
    assert!(length_in(&r, Feature::Support, Vec3::new(107.0, 85.0, 0.0), Vec3::new(135.0, 135.0, 12.0)) < 1.0);
}

/// Two 10 mm cubes, 20 mm tall, `gap` mm apart along x, with a skirt.
fn two_towers(gap: f32, tune: impl Fn(&mut FdmProcess)) -> FdmResult {
    let mut p = FdmProcess::default();
    p.skirt_loops = 1;
    p.skirt_distance = 4.0;
    tune(&mut p);
    let tower = |x: f32| centered(make_box(Vec3::new(10.0, 10.0, 20.0))).transformed(&Mat4::from_translation(Vec3::new(x, 0.0, 0.0)));
    let mut j = job(tower(0.0), p);
    let second = JobObject { name: "second".into(), mesh: tower(10.0 + gap), flow: 1.0, ..Default::default() };
    j.objects.push(second);
    j.filaments[0].min_layer_time = 0.0;
    slice(&j, &Progress::default()).unwrap()
}

fn skirt_layers(r: &FdmResult) -> std::collections::BTreeSet<u32> {
    r.segs.iter().filter(|s| s.feature == Feature::Skirt as u32).map(|s| s.layer).collect()
}

#[test]
fn a_taller_skirt_reaches_its_height_and_a_draft_shield_the_top() {
    let plain = two_towers(30.0, |_| {});
    assert_eq!(skirt_layers(&plain).into_iter().collect::<Vec<_>>(), vec![0]);
    let tall = two_towers(30.0, |p| p.skirt_height = 3);
    assert_eq!(skirt_layers(&tall).into_iter().collect::<Vec<_>>(), vec![0, 1, 2]);
    let shield = two_towers(30.0, |p| p.draft_shield = true);
    let top = plain.segs.iter().map(|s| s.layer).max().unwrap();
    let layers = skirt_layers(&shield);
    assert_eq!(layers.len() as u32, top + 1, "the draft shield goes up every layer");
    // Upper layers of the skirt are laid at the normal line width, on the same ring.
    let len_at = |r: &FdmResult, l: u32| -> f32 { r.segs.iter().filter(|s| s.feature == Feature::Skirt as u32 && s.layer == l).map(|s| Vec3::from(s.a).distance(Vec3::from(s.b))).sum() };
    assert!((len_at(&shield, top) - len_at(&shield, 0)).abs() < 1.0);
}

#[test]
fn skirts_round_each_model_keep_apart_or_join() {
    // Far apart: a skirt round each, none of it in the middle between them.
    let apart = two_towers(30.0, |p| p.skirt_per_object = true);
    let skirt: Vec<_> = apart.segs.iter().filter(|s| s.feature == Feature::Skirt as u32).collect();
    assert!(!skirt.is_empty());
    let between = |s: &&PreviewSeg| {
        let m = (Vec3::from(s.a) + Vec3::from(s.b)) * 0.5;
        m.x > 106.0 && m.x < 124.0
    };
    assert!(!skirt.iter().any(between), "a skirt line runs between the two models");
    // Close together the two skirts would cross: they become one ring that never doubles up.
    let close = two_towers(5.0, |p| p.skirt_per_object = true);
    let pts: Vec<Vec3> = close.segs.iter().filter(|s| s.feature == Feature::Skirt as u32).map(|s| (Vec3::from(s.a) + Vec3::from(s.b)) * 0.5).collect();
    assert!(!pts.is_empty());
    // No skirt line inside the other model's skirt distance.
    for m in &pts {
        let away = |x0: f32| {
            let dx = (x0 - m.x).max(m.x - (x0 + 10.0)).max(0.0);
            let dy = (90.0 - m.y).max(m.y - 100.0).max(0.0);
            (dx * dx + dy * dy).sqrt()
        };
        assert!(away(90.0) > 3.5 && away(105.0) > 3.5, "skirt line at {m} cuts into a model's skirt distance");
    }
}

#[test]
fn printing_one_after_another_each_model_gets_its_skirt_just_before_it() {
    let r = two_towers(40.0, |p| {
        p.skirt_per_object = true;
        p.sequence = Sequence::ByObject;
    });
    // Walk the G-code in order: (type, x, z) of every extruding move.
    let mut order: Vec<(String, f32, f32)> = Vec::new();
    let (mut kind, mut x, mut z) = (String::new(), 0.0f32, 0.0f32);
    for line in r.gcode.lines() {
        if let Some(t) = line.strip_prefix(";TYPE:") {
            kind = t.to_string();
            continue;
        }
        let code = line.split(';').next().unwrap_or("");
        if !(code.starts_with("G1 ") || code.starts_with("G0 ")) {
            continue;
        }
        let mut extrudes = false;
        for w in code.split_whitespace() {
            match w.as_bytes()[0] {
                b'X' => x = w[1..].parse().unwrap_or(x),
                b'Z' => z = w[1..].parse().unwrap_or(z),
                b'E' => extrudes = w[1..].parse::<f32>().map(|e| e > 0.0).unwrap_or(false),
                _ => {}
            }
        }
        if extrudes {
            order.push((kind.clone(), x, z));
        }
    }
    let first_top = order.iter().position(|(k, x, z)| k != "Skirt" && *x < 105.0 && *z > 19.0).expect("the first model reaches its top");
    let second_skirt = order.iter().position(|(k, x, _)| k == "Skirt" && *x > 135.0).expect("the second model has a skirt");
    let first_skirt = order.iter().position(|(k, x, _)| k == "Skirt" && *x < 100.0).expect("the first model has a skirt");
    assert!(first_skirt < first_top);
    assert!(second_skirt > first_top, "second skirt at {second_skirt}, first model's top at {first_top}");
}

#[test]
fn an_automatic_brim_goes_only_to_a_model_that_needs_it() {
    let mut p = FdmProcess::default();
    p.skirt_loops = 0;
    p.brim_auto = true;
    // A wide flat plate, and a thin 4 mm pin 30 mm tall.
    let mut j = job(centered(make_box(Vec3::new(30.0, 30.0, 3.0))), p);
    let pin = centered(make_box(Vec3::new(4.0, 4.0, 30.0))).transformed(&Mat4::from_translation(Vec3::new(50.0, 0.0, 0.0)));
    j.objects.push(JobObject { name: "pin".into(), mesh: pin, flow: 1.0, ..Default::default() });
    let r = slice(&j, &Progress::default()).unwrap();
    let brim: Vec<Vec3> = r.segs.iter().filter(|s| s.feature == Feature::Brim as u32).map(|s| Vec3::from(s.a)).collect();
    assert!(!brim.is_empty(), "the pin gets a brim");
    assert!(brim.iter().all(|a| a.x > 125.0), "the plate gets none");
    // At least 3 mm out from the pin.
    assert!(brim.iter().any(|a| a.x < 137.5));
}

#[test]
fn older_marlin_repetier_and_smoothieware_get_their_own_commands() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 2.0))), FdmProcess { accel_inner: 1234.0, ..FdmProcess::default() });
    j.printer.start_gcode = "G28".into();
    j.printer.end_gcode = String::new();
    j.printer.emit_limits = true;
    j.printer.max_speed = 250.0;
    j.printer.max_accel = 5000.0;
    j.printer.corner_speed = 8.0;
    j.printer.shaper_freq_x = 40.0;
    j.printer.label_objects = true;
    j.filaments[0].pressure_advance = 0.04;
    j.printer.firmware = Firmware::MarlinLegacy;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M203 X250 Y250") && g.contains("M205 X8.0 Y8.0") && g.contains("M204 S1234") && g.contains("M900 K0.040"));
    assert!(!g.contains("M593") && !g.contains("M486"), "no input shaping or object labels in Marlin 1.x");
    assert_eq!(Firmware::MarlinLegacy.pause_command(), "M25");

    j.printer.firmware = Firmware::Repetier;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M201 X5000 Y5000 ; print acceleration") && g.contains("M202 X5000 Y5000") && g.contains("M207 X8.0"));
    assert!(g.contains("M201 X1234 Y1234") && g.contains("M233 Y0.040"));
    assert!(!g.contains("M203") && !g.contains("M204") && !g.contains("M593"));

    j.printer.firmware = Firmware::Smoothie;
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains("M203 X250 Y250") && g.contains("M204 S5000") && g.contains("M204 S1234"));
    // Smoothieware corners by junction deviation: 0.4 v² / a.
    assert!(g.contains(&format!("M205 X{:.3} ; junction deviation", 0.4 * 64.0 / 5000.0)));
    assert!(!g.contains("M900") && !g.contains("M593") && !g.contains("M486"));
}

#[test]
fn scripts_brought_over_from_orcaslicer_are_filled_in() {
    // Start and end scripts as an OrcaSlicer Neptune 4 Pro profile writes them: a bed mesh
    // over the print, and an end that lifts by how tall the print is.
    let mut j = job(centered(make_box(Vec3::new(40.0, 20.0, 3.0))), FdmProcess { layer_height: 0.2, first_layer_height: 0.2, ..FdmProcess::default() });
    j.printer.firmware = Firmware::Klipper;
    j.printer.height = 265.0;
    j.printer.start_gcode = "G28\nBED_MESH_CALIBRATE mesh_min={adaptive_bed_mesh_min[0]},{adaptive_bed_mesh_min[1]} mesh_max={adaptive_bed_mesh_max[0]},{adaptive_bed_mesh_max[1]} ALGORITHM=[bed_mesh_algo] PROBE_COUNT={bed_mesh_probe_count[0]},{bed_mesh_probe_count[1]}\nSET_PRINT_STATS_INFO TOTAL_LAYER=[total_layer_count]\n{if filament_type[initial_extruder]==\"PLA\"}M106 P3 S0{else}M106 P3 S200{endif}".into();
    j.printer.end_gcode = "{if max_layer_z < printable_height}G1 Z{z_offset+min(max_layer_z+2, printable_height)} F600 ; up{endif}\nG1 X5 Y{print_bed_max[1]*0.8} F{travel_speed*60} ; present print\n{if max_layer_z < printable_height-10}G1 Z{z_offset+min(max_layer_z+20, printable_height-10)} F600{endif}\n{if max_layer_z < printable_height*0.6}G1 Z{printable_height*0.6} F600{endif}".into();
    j.filaments[0].kind = "PLA".into();
    let res = slice(&j, &Progress::default()).unwrap();
    let g = &res.gcode;
    assert!(res.warnings.iter().all(|w| !w.contains("script")), "{:?}", res.warnings);
    let start = &g[g.find("G28").unwrap()..];
    let end = &g[g.rfind("M73 P100").unwrap()..];
    for part in [start.split("\nG90\n").next().unwrap(), end] {
        assert!(!part.contains(['{', '[']), "nothing may stay unfilled: {part}");
    }
    // The mesh covers the box and 5 mm round it, with points about every 50 mm.
    let (lo, hi) = j.objects[0].mesh.bounds();
    let mesh = format!("BED_MESH_CALIBRATE mesh_min={},{} mesh_max={},{} ALGORITHM=lagrange PROBE_COUNT=3,3", lo.x - 5.0, lo.y - 5.0, hi.x + 5.0, hi.y + 5.0);
    assert!(start.contains(&mesh), "{}", &start[..300]);
    assert!(start.contains("SET_PRINT_STATS_INFO TOTAL_LAYER=15\n"));
    assert!(start.contains("M106 P3 S0\n") && !start.contains("S200"));
    // The box is 3 mm tall: up 2 mm, show the print, up 20 mm, then to 60% of the height.
    let travel = j.process.speed_travel * 60.0;
    let want = format!("G1 Z5 F600 ; up\nG1 X5 Y{} F{travel} ; present print\nG1 Z23 F600\nG1 Z159 F600", j.printer.bed_y * 0.8);
    assert!(end.contains(&want), "{end}");
}

#[test]
fn layer_scripts_chamber_and_bed_mesh_follow_the_settings() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 10.0, 1.0))), FdmProcess { layer_height: 0.2, first_layer_height: 0.2, ..FdmProcess::default() });
    j.printer.end_gcode = String::new();
    j.printer.start_gcode = "G28\nG29 ; level\nM117 {print_min_x} {print_max_y}".into();
    let plain = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(plain.contains("\nG29 ; level\n"), "no change without the setting");
    assert!(!plain.contains("M141"));

    j.printer.adaptive_mesh = true;
    j.printer.before_layer_gcode = "; before {layer_num} at {layer_z}".into();
    j.printer.layer_gcode = "M117 Layer {layer_num}".into();
    j.filaments[0].chamber_temp = 45.0;
    let res = slice(&j, &Progress::default()).unwrap();
    let g = &res.gcode;
    // The area is the box and 5 mm around it.
    let (lo, hi) = j.objects[0].mesh.bounds();
    let (cx, cy) = ((lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0);
    assert!(g.contains(&format!("G29 L{:.0} R{:.0} F{:.0} B{:.0} ; level", cx - 15.0, cx + 15.0, cy - 10.0, cy + 10.0)), "{}", &g[g.find("G28").unwrap()..][..300]);
    assert!(g.contains(&format!("M117 {:.1} {:.1}", cx - 15.0, cy + 10.0)));
    assert!(g.starts_with("M141 S45") || g.contains("\nM141 S45 ; chamber"));
    assert!(g.find("M141 S45").unwrap() < g.find("G28").unwrap(), "the chamber starts warming first");
    for n in 1..=5 {
        let before = g.find(&format!("; before {n} at {:.3}", n as f32 * 0.2)).unwrap_or_else(|| panic!("layer {n}"));
        let after = g.find(&format!("M117 Layer {n}\n")).unwrap();
        assert!(before < after);
        // The nozzle reaches the layer's height between the two.
        let between = &g[before..after];
        assert!(between.contains(&format!("Z{:.1}", n as f32 * 0.2)) || between.contains(&format!("Z{:.2}", n as f32 * 0.2)), "layer {n}: {between}");
    }

    j.printer.firmware = Firmware::Klipper;
    j.printer.start_gcode = "BED_MESH_CALIBRATE".into();
    let g = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(g.contains(&format!("BED_MESH_CALIBRATE MESH_MIN={:.1},{:.1} MESH_MAX={:.1},{:.1}", cx - 15.0, cy - 10.0, cx + 15.0, cy + 10.0)));

    j.printer.file_name = "{name}_{filament_type}_{print_time}".into();
    let res = slice(&j, &Progress::default()).unwrap();
    let s = res.total_time as u64;
    assert_eq!(res.file_name, format!("{}_PLA_{}h{:02}m", j.objects[0].name, s / 3600, s % 3600 / 60));
}

#[test]
fn binary_gcode_holds_the_same_moves_and_the_pictures() {
    let mut j = job(centered(make_box(Vec3::new(20.0, 20.0, 2.0))), FdmProcess::default());
    j.printer.name = "Prusa MK4S".into();
    j.thumbnails = vec![super::thumbnails::Thumbnail { width: 16, height: 16, format: super::thumbnails::ThumbFormat::Png, rgb: vec![90; 16 * 16 * 3] }];
    let text = slice(&j, &Progress::default()).unwrap().gcode;
    assert!(text.contains("; thumbnail begin 16x16"));
    let file = super::bgcode::encode(&text);
    let blocks = super::bgcode::decode(&file).unwrap();
    // Metadata first, then the picture, then the G-code in order.
    let kinds: Vec<u16> = blocks.iter().map(|b| b.0).collect();
    assert_eq!(&kinds[..5], &[0, 3, 5, 4, 2]);
    assert!(kinds[5..].iter().all(|&k| k == 1) && kinds.len() > 6, "{kinds:?}");
    let printer = String::from_utf8(blocks[1].2.clone()).unwrap();
    assert!(printer.contains("printer_model=MK4S\n"), "{printer}");
    let picture = &blocks[2];
    assert_eq!(picture.1, [0, 0, 16, 0, 16, 0]);
    assert!(picture.2.starts_with(b"\x89PNG"));
    let body: Vec<u8> = blocks.iter().filter(|b| b.0 == 1).flat_map(|b| b.2.clone()).collect();
    let body = String::from_utf8(body).unwrap();
    assert!(!body.contains("thumbnail"));
    let moves = |s: &str| s.lines().filter(|l| l.starts_with("G1") || l.starts_with("G0")).map(String::from).collect::<Vec<_>>();
    assert_eq!(moves(&body), moves(&text));
    // Everything but the picture lines is kept, in order.
    let kept = |s: &str| s.lines().filter(|l| *l != ";").map(String::from).collect::<Vec<_>>();
    let without: String = text.lines().filter(|l| !l.starts_with("; ") || !l.trim_start_matches("; ").chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)) || l.len() < 10).filter(|l| !l.contains("thumbnail")).map(|l| format!("{l}\n")).collect();
    assert_eq!(kept(&body), kept(&without));
    // A damaged block is caught by its check.
    let mut bad = file.clone();
    let n = bad.len();
    bad[n - 10] ^= 1;
    assert!(super::bgcode::decode(&bad).is_err());
}

/// Two 20 × 20 × 10 mm blocks, one filament each, `gap` mm apart along x.
fn two_filament_blocks(gap: f32, tune: impl Fn(&mut FdmProcess)) -> FdmResult {
    let cat = Catalogue::builtin();
    let mut p = FdmProcess::default();
    tune(&mut p);
    let block = |x: f32| make_box(Vec3::new(20.0, 20.0, 10.0)).transformed(&Mat4::from_translation(Vec3::new(x, 60.0, 0.0)));
    let mut j = job(block(60.0), p);
    j.printer = cat.fdm_printers.iter().find(|p| p.extruders == 2).unwrap().clone();
    j.filaments = vec![cat.filaments[0].clone(), cat.filaments[1].clone()];
    j.objects.push(JobObject { name: "second".into(), mesh: block(80.0 + gap), extruder: 1, flow: 1.0, ..Default::default() });
    slice(&j, &Progress::default()).unwrap()
}

#[test]
fn purging_into_infill_and_support_takes_from_the_tower() {
    let plain = two_filament_blocks(10.0, |_| {});
    let into = two_filament_blocks(10.0, |p| p.purge_into_infill = true);
    let tower = |r: &FdmResult| r.filament_by_feature[Feature::PrimeTower as usize];
    let infill = |r: &FdmResult| r.filament_by_feature[Feature::SparseInfill as usize];
    assert_eq!(plain.purge_saved, 0.0);
    assert!(into.purge_saved > 0.0);
    // The tower gets less; the infill is the same plastic, only printed earlier.
    assert!(tower(&into) < tower(&plain) * 0.9, "{} against {}", tower(&into), tower(&plain));
    assert!((infill(&into) - infill(&plain)).abs() <= infill(&plain) * 0.01);
    // No change can give more than its purge, nor more than the infill printed after it.
    let flush = FdmProcess::default().purge_volume;
    assert!(into.purge_saved <= into.tool_changes as f32 * flush + 1e-3);
    // After each change, the new filament's first line is infill, before the tower.
    let mut checked = 0;
    let printed: Vec<_> = into.segs.iter().filter(|s| s.feature != Feature::Travel as u32).collect();
    for w in printed.windows(2) {
        if w[1].tool != w[0].tool && w[1].layer > 5 && w[1].layer < 40 {
            assert_eq!(w[1].feature, Feature::SparseInfill as u32, "layer {}", w[1].layer);
            checked += 1;
        }
    }
    assert!(checked > 5, "{checked}");
    // Off, nothing moves: the plain print is the same as before the option existed.
    let off = two_filament_blocks(10.0, |p| p.purge_into_support = false);
    assert_eq!(off.gcode, plain.gcode);
}

#[test]
fn a_tower_base_and_ribs_reach_past_the_tower() {
    let plain = two_filament_blocks(10.0, |_| {});
    let braced = two_filament_blocks(10.0, |p| {
        p.tower_brim = 3.0;
        p.tower_ribs = true;
    });
    let reach = |r: &FdmResult, layer: u32| -> (f32, f32) {
        let pts: Vec<[f32; 3]> = r.segs.iter().filter(|s| s.feature == Feature::PrimeTower as u32 && s.layer == layer).flat_map(|s| [s.a, s.b]).collect();
        let lo = pts.iter().fold(f32::MAX, |m, p| m.min(p[0]));
        let hi = pts.iter().fold(f32::MIN, |m, p| m.max(p[0]));
        (lo, hi)
    };
    let (p0, b0) = (reach(&plain, 0), reach(&braced, 0));
    let w0 = p0.1 - p0.0;
    // The base: about 3 mm more on each side of the first layer.
    assert!((b0.1 - b0.0) - w0 > 5.0, "{} against {}", b0.1 - b0.0, w0);
    // Higher up the base is gone but the fins stand out from the corners.
    let (p5, b5) = (reach(&plain, 10), reach(&braced, 10));
    assert!((b5.1 - b5.0) - (p5.1 - p5.0) > 2.0, "{:?} against {:?}", b5, p5);
}

#[test]
fn interlocking_beams_reach_across_the_meeting_line() {
    // Touching blocks: the first ends at x = 80 where the second starts.
    let across = |r: &FdmResult, tool: u32| -> f32 {
        r.segs.iter().filter(|s| s.tool == tool && s.layer > 5 && s.layer < 40 && s.feature != Feature::PrimeTower as u32 && s.feature != Feature::Skirt as u32 && s.feature != Feature::Travel as u32)
            .map(|s| if tool == 0 { s.a[0].max(s.b[0]) - 80.0 } else { 80.0 - s.a[0].min(s.b[0]) })
            .fold(f32::MIN, f32::max)
    };
    let plain = two_filament_blocks(0.0, |_| {});
    let locked = two_filament_blocks(0.0, |p| p.interlock = true);
    assert!(across(&plain, 0) < 0.3 && across(&plain, 1) < 0.3, "{} {}", across(&plain, 0), across(&plain, 1));
    assert!(across(&locked, 0) > 1.0 && across(&locked, 1) > 1.0, "{} {}", across(&locked, 0), across(&locked, 1));
}

/// A plugin that hands every block back unchanged leaves the G-code exactly as it was, and a
/// plugin that marks every block marks the start block, each layer and the end block once.
#[test]
fn gcode_plugins_see_every_layer_and_keep_the_file_otherwise() {
    use crate::plugins::testing::{manifest, module, ECHO};
    use crate::plugins::{Plugin, Step};
    let j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), FdmProcess::default());
    let plain = slice(&j, &Progress::default()).unwrap();
    let step = |body: &str| {
        let p = Plugin::from_bytes(&module(&manifest("org.test.g", "gcode", ""), body), Default::default()).unwrap();
        Step { plugin: std::sync::Arc::new(p), params: Default::default() }
    };
    let echoed = slice_with(&j, &[step(ECHO)], &Progress::default()).unwrap();
    assert_eq!(echoed.gcode, plain.gcode, "an echo plugin changes nothing");
    assert_eq!(echoed.segs.len(), plain.segs.len());

    // Writes ";PLUGIN\n" in front of its input.
    let mark = r#"(func (export "hs_run") (param $in i32) (param $len i32) (param i32 i32) (result i64)
        (local $out i32)
        (local.set $out (call 0 (i32.add (local.get $len) (i32.const 8))))
        (i64.store (local.get $out) (i64.const 0x0a4e4947554c503b))
        (memory.copy (i32.add (local.get $out) (i32.const 8)) (local.get $in) (local.get $len))
        (i64.or (i64.shl (i64.extend_i32_u (i32.add (local.get $len) (i32.const 8))) (i64.const 32)) (i64.extend_i32_u (local.get $out))))"#;
    let marked = slice_with(&j, &[step(mark)], &Progress::default()).unwrap();
    let layers = plain.gcode.matches(";LAYER_CHANGE\n").count();
    assert!(layers >= 15, "{layers} layers");
    assert_eq!(marked.gcode.matches(";PLUGIN\n").count(), layers + 2);
    assert_eq!(marked.gcode.replace(";PLUGIN\n", ""), plain.gcode);
    assert!(marked.gcode.starts_with(";PLUGIN\n"));
    // The plastic is the same: only comments were added.
    assert_eq!(replay(&marked.gcode).0, replay(&plain.gcode).0);
}

/// The Pause at height example plugin (`plugins/examples/pause-at-height`, built into
/// `tests/fixtures/plugins` by its `build.sh`) puts exactly one pause in front of the first layer
/// at or above the height, and leaves the rest of the file as it was.
#[test]
fn the_pause_at_height_plugin_pauses_once_at_the_right_layer() {
    use crate::plugins::{Plugin, Step};
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins/pause_at_height.wasm");
    let plugin = std::sync::Arc::new(Plugin::from_file(&file).unwrap());
    assert_eq!(plugin.id(), "org.example.pause-at-height");
    let params = plugin.manifest.resolve(serde_json::json!({"height": 2.0}).as_object().unwrap()).unwrap();
    let j = job(centered(make_box(Vec3::new(20.0, 20.0, 4.0))), FdmProcess::default());
    let plain = slice(&j, &Progress::default()).unwrap();
    let paused = slice_with(&j, &[Step { plugin, params }], &Progress::default()).unwrap();
    let lines: Vec<&str> = paused.gcode.lines().collect();
    let at: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| **l == "M600").map(|(i, _)| i).collect();
    assert_eq!(at.len(), 1, "one pause");
    assert_eq!(lines[at[0] + 1], ";LAYER_CHANGE");
    let z: f64 = lines[at[0] + 2].strip_prefix(";Z:").unwrap().parse().unwrap();
    assert!(z >= 2.0 && z < 2.0 + 0.3, "pauses at the first layer from 2 mm up, not at {z}");
    let before: f64 = plain.gcode.lines().filter_map(|l| l.strip_prefix(";Z:")).map(|v| v.parse::<f64>().unwrap()).filter(|&v| v < z).fold(0.0, f64::max);
    assert!(before < 2.0, "the layer below ends under 2 mm");
    let without: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| *i != at[0] && *i + 1 != at[0]).map(|(_, l)| *l).collect();
    assert_eq!(without.join("\n") + "\n", plain.gcode, "nothing else changes");
}

/// The plastic each kind of line gets, read from the G-code as a printer would (retractions and
/// their refills left out).
fn plastic_by_type(gcode: &str) -> std::collections::HashMap<String, f64> {
    let mut out = std::collections::HashMap::new();
    let (mut kind, mut relative, mut last) = (String::new(), false, 0.0f64);
    for line in gcode.lines() {
        if let Some(t) = line.strip_prefix(";TYPE:") {
            kind = t.to_string();
            continue;
        }
        let code = line.split(';').next().unwrap_or("").trim();
        match code.split_whitespace().next() {
            Some("M83") => relative = true,
            Some("M82") => relative = false,
            Some("G92") => last = 0.0,
            Some("G1") | Some("G2") | Some("G3") => {
                let moves = code.split_whitespace().any(|w| w.starts_with('X') || w.starts_with('Y'));
                if let Some(e) = code.split_whitespace().find_map(|w| w.strip_prefix('E')).and_then(|v| v.parse::<f64>().ok()) {
                    let d = if relative { e } else { e - last };
                    last = if relative { last } else { e };
                    if moves && d > 0.0 {
                        *out.entry(kind.clone()).or_insert(0.0) += d;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// A layer plugin that hands every layer back unchanged leaves the file exactly as it was; the
/// Flow for one kind of line example changes only the plastic of the lines it names, and only
/// from its height up.
#[test]
fn layer_plugins_change_only_what_they_name() {
    use crate::plugins::testing::{manifest, module, ECHO};
    use crate::plugins::{Plugin, Step};
    let j = job(centered(make_box(Vec3::new(20.0, 20.0, 6.0))), FdmProcess::default());
    let plain = slice(&j, &Progress::default()).unwrap();
    let echo = Plugin::from_bytes(&module(&manifest("org.test.l", "fdm-layers", ""), ECHO), Default::default()).unwrap();
    let echoed = slice_with(&j, &[Step { plugin: std::sync::Arc::new(echo), params: Default::default() }], &Progress::default()).unwrap();
    assert_eq!(echoed.gcode, plain.gcode, "an echo plugin changes nothing");

    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins/feature_flow.wasm");
    let plugin = std::sync::Arc::new(Plugin::from_file(&file).unwrap());
    let params = plugin.manifest.resolve(serde_json::json!({"feature": "sparse-infill", "flow": 0.5}).as_object().unwrap()).unwrap();
    let half = slice_with(&j, &[Step { plugin: plugin.clone(), params }], &Progress::default()).unwrap();
    let (a, b) = (plastic_by_type(&plain.gcode), plastic_by_type(&half.gcode));
    let infill = a["Sparse infill"];
    assert!(infill > 10.0, "the box has sparse infill ({infill} mm)");
    assert!((b["Sparse infill"] - infill * 0.5).abs() < infill * 0.01, "half the infill plastic: {} of {infill}", b["Sparse infill"]);
    for (k, v) in &a {
        if k != "Sparse infill" {
            assert!((b[k] - v).abs() < 1e-3, "{k} keeps its plastic: {} against {v}", b[k]);
        }
    }

    // From 3 mm up only: the lower half of the box keeps its infill.
    let params = plugin.manifest.resolve(serde_json::json!({"feature": "sparse-infill", "flow": 0.5, "from": 3.0}).as_object().unwrap()).unwrap();
    let upper = slice_with(&j, &[Step { plugin, params }], &Progress::default()).unwrap();
    let u = plastic_by_type(&upper.gcode)["Sparse infill"];
    assert!(u > b["Sparse infill"] * 1.1 && u < infill * 0.95, "only the upper layers change: {u} between {} and {infill}", b["Sparse infill"]);
}

/// The Support fins plugin with its real engine (V8 from upstream's release, so it needs the
/// network the first time: `cargo test -- --ignored live_support_fins`). Under a T the fins
/// stand below both arms and print as part of the model, its report counts them, the faces
/// they hold are marked, and a wall drawn by hand under one arm is built too.
#[test]
#[ignore]
fn live_support_fins_hold_up_a_tee() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/support-fins");
    let built = std::process::Command::new("python3").arg(root.join("build.py")).output().expect("python3");
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let file = std::fs::read_dir(root.join("target")).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "hsplugin")).unwrap();
    let plugin = std::sync::Arc::new(crate::plugins::Plugin::from_file(&file).unwrap());
    let params = plugin.manifest.resolve(&serde_json::Map::new()).unwrap();
    let step = crate::plugins::Step { plugin, params };
    let mut tee = make_box(Vec3::new(40.0, 10.0, 5.0)).transformed(&Mat4::from_translation(Vec3::new(0.0, 0.0, 20.0)));
    tee.append(&make_box(Vec3::new(10.0, 10.0, 20.0)).transformed(&Mat4::from_translation(Vec3::new(15.0, 0.0, 0.0))));
    let mut p = FdmProcess::default();
    p.support = SupportKind::Plugin;
    p.support_plugin = step.plugin.id().to_string();
    let mut j = job(centered(tee), p);
    let r = slice_with(&j, std::slice::from_ref(&step), &Progress::default()).unwrap();
    // The T spans x 90..130 at 20..25 mm on a stem at x 105..115.
    let walls_off_stem: Vec<_> = r.segs.iter().filter(|s| (s.feature == Feature::OuterWall as u32 || s.feature == Feature::InnerWall as u32) && s.a[2] < 19.5 && !(104.0..116.0).contains(&s.a[0])).collect();
    assert!(walls_off_stem.len() > 100, "no fins under the arms");
    assert!(walls_off_stem.iter().all(|s| (89.0..131.0).contains(&s.a[0]) && (89.0..101.0).contains(&s.a[1])), "a fin outside the arms");
    assert!(walls_off_stem.iter().any(|s| s.a[0] < 100.0) && walls_off_stem.iter().any(|s| s.a[0] > 120.0), "fins under one arm only");
    let a = plugin_support_answers(&j, &step, &Progress::default()).unwrap()[0].clone().unwrap();
    assert!(a.report[0].contains("wall"), "{:?}", a.report);
    assert!(a.marks.iter().any(|(faces, _)| !faces.is_empty()));

    // A wall drawn by hand along the right arm's underside.
    j.objects[0].plugin_data.insert(step.plugin.id().to_string(), serde_json::json!({"walls": [[[125.0, 92.0, 20.0], [125.0, 98.0, 20.0]]]}));
    let a = plugin_support_answers(&j, &step, &Progress::default()).unwrap()[0].clone().unwrap();
    crate::plugins::process::stop(&step.plugin.hash);
    assert!(a.report.iter().any(|l| l == "1 of 1 walls drawn by hand"), "{:?} {:?}", a.report, a.warnings);
}
