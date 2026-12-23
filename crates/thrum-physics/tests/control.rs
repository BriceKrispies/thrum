//! Acceptance tests of the control layer (docs/physics.md, layer 2): tracking, balance and
//! readback, on the generated dog and the part-based biped Quill.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use thrum_core::def::{CreatureDef, IntentKind, MotorDef};
use thrum_core::intent::{BodyFeedback, MotorIntent};
use thrum_core::math::Xf;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::{BoneRole, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::Vec3;
use thrum_gen::{CreatureDocument, GenSpec, Generator, MeshQuality};
use thrum_motor::{Motor, MotorCtx};
use thrum_physics::{BalanceLimit, BuildOptions, Controller, PhysicalBody, PhysicalBodyDesc, SkinClass, TissueInput};

fn root_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load_def(name: &str) -> CreatureDef {
    let text = std::fs::read_to_string(root_dir().join("creatures").join(name)).expect("read creature definition");
    serde_json::from_str(&text).expect("parse creature definition")
}

/// A creature ready for physics: its description, skeleton and motor definition.
struct Asset {
    desc: PhysicalBodyDesc,
    skeleton: Skeleton,
    motor: MotorDef,
    seed: u64,
}

fn coarse() -> BuildOptions {
    BuildOptions { cells_along_longest: 16, ..BuildOptions::default() }
}

fn generated_dog() -> Asset {
    let def = load_def("tansy.json");
    let g = def.generator.clone().expect("generated creature");
    let mut value = serde_json::to_value(&g).expect("generator definition");
    if let Some(obj) = value.as_object_mut() {
        obj.retain(|k, v| k != "document" && !v.is_null());
    }
    let mut spec: GenSpec = serde_json::from_value(value).expect("gen spec");
    if let Some(doc) = &g.document {
        let text = std::fs::read_to_string(root_dir().join(doc)).expect("read creature document");
        spec.document = Some(Box::new(serde_json::from_str::<CreatureDocument>(&text).expect("parse creature document")));
    }
    spec.quality = MeshQuality::Low;
    spec.texture_size = 16;
    let made = Generator::new(root_dir()).generate(&spec).expect("generate");
    let bridged = thrum_gen_bridge::bridge(&made.graph, &made.mesh, &made.rig).expect("bridge");
    let mesh: SkinnedMesh = bridged.mesh;
    let tissue = if made.mesh.tissue.len() == mesh.vertices.len() {
        TissueInput::from_generated(&made.mesh.tissue, &made.mesh.zones, &made.mesh.zone_names, SkinClass::Fur)
    } else {
        TissueInput::flesh()
    };
    let desc = PhysicalBodyDesc::build_with(&bridged.skeleton, &mesh, &tissue, &coarse()).expect("physical body");
    Asset { desc, skeleton: bridged.skeleton, motor: def.motor, seed: def.seed }
}

fn quill() -> Asset {
    let mut def = load_def("quill.json");
    let mut timings = BTreeMap::new();
    let original = def.morphology.cell_size;
    def.morphology.cell_size = 0.01;
    let assets = thrum_sim::CreatureAssets::build(&def, &mut timings).or_else(|_| {
        def.morphology.cell_size = original;
        thrum_sim::CreatureAssets::build(&def, &mut timings)
    });
    let assets = assets.expect("build quill");
    let tissue = TissueInput::for_creature(&def, &assets.mesh);
    let desc = PhysicalBodyDesc::build_with(&assets.skeleton, &assets.mesh, &tissue, &coarse()).expect("physical body");
    Asset { desc, skeleton: assets.skeleton, motor: def.motor, seed: def.seed }
}

fn dog() -> &'static Asset {
    static C: OnceLock<Asset> = OnceLock::new();
    C.get_or_init(generated_dog)
}

/// Quill with every leg joint's peak torque and power scaled by the smallest common factor that
/// puts each leg joint's static need at the rest pose at no more than half its peak torque (a
/// typical animal margin), from the body's own gravity feed-forward. Quill as designed is
/// under-muscled for its mass (see `quill_as_designed_reports_its_strength_deficit`); the
/// controller tests on Quill use this copy so that they measure the controller. Peak joint speed
/// is unchanged. Returns the asset, the factor and the needs it was computed from.
fn strong_biped() -> &'static (Asset, f32, String) {
    static C: OnceLock<(Asset, f32, String)> = OnceLock::new();
    C.get_or_init(|| {
        let asset = biped();
        let desc = &asset.desc;
        let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
        body.set_servos(true);
        let mut ctl = Controller::new(desc, &asset.skeleton);
        ctl.set_balance(false);
        let pose = asset.skeleton.rest_pose();
        let leg: Vec<usize> = (0..desc.joints.len()).filter(|ji| ctl.leg_of_segment(desc.joints[*ji].child).is_some()).collect();
        // The mean static need over the ticks just after landing, while the pose is still rest.
        let mut need = vec![0.0f32; desc.joints.len()];
        let mut samples = 0.0f32;
        for tick in 0..=12 {
            ctl.step(&mut body, &pose).expect("step");
            if tick >= 4 {
                for &ji in &leg {
                    need[ji] += body.static_holding_torque(ji).length();
                }
                samples += 1.0;
            }
        }
        let mut factor = 1.0f32;
        let mut report = String::new();
        for &ji in &leg {
            let j = &desc.joints[ji];
            let n = need[ji] / samples.max(1.0);
            factor = factor.max(n / (0.5 * j.muscle.tau_max.max(1e-9)));
            report.push_str(&format!(
                "{NL}    {:<24} needs {:.3} N m of tau_max {:.3} ({:.0}%)",
                j.name,
                n,
                j.muscle.tau_max,
                100.0 * n / j.muscle.tau_max.max(1e-9),
                NL = "\n"
            ));
        }
        let mut strong = desc.clone();
        for &ji in &leg {
            strong.joints[ji].muscle.tau_max *= factor;
            strong.joints[ji].muscle.p_max *= factor;
        }
        let a = Asset { desc: strong, skeleton: asset.skeleton.clone(), motor: asset.motor.clone(), seed: asset.seed };
        (a, factor, report)
    })
}

fn strong_quill() -> &'static Asset {
    &strong_biped().0
}

fn strength_line() -> String {
    let (_, factor, report) = strong_biped();
    format!("leg muscles scaled by {factor:.3} so every leg joint needs at most half its peak torque at rest; needs as designed:{report}")
}

fn biped() -> &'static Asset {
    static C: OnceLock<Asset> = OnceLock::new();
    C.get_or_init(quill)
}

fn standing_root(desc: &PhysicalBodyDesc) -> Xf {
    Xf::from_t(Vec3::new(0.0, 0.01 - desc.lowest_point_y(), 0.0))
}

/// Height of the centre of mass above the ground in the rest pose standing on the ground.
fn rest_com_height(desc: &PhysicalBodyDesc) -> f32 {
    let m: f32 = desc.total_mass();
    let y: f32 = desc.segments.iter().map(|s| s.mass * s.rest.point(s.com).y).sum::<f32>() / m;
    y - desc.lowest_point_y()
}

/// Each leg joint's muscle limit next to the static torque it needs to hold its share of the
/// weight, from the body's own gravity compensation.
fn leg_joint_report(asset: &Asset, body: &PhysicalBody) -> String {
    let desc = body.desc();
    let mut out = String::new();
    for (ji, j) in desc.joints.iter().enumerate() {
        let role = asset.skeleton.bones[desc.segments[j.child].bone].role;
        if !matches!(role, BoneRole::UpperLeg | BoneRole::LowerLeg | BoneRole::Foot | BoneRole::UpperArm | BoneRole::LowerArm | BoneRole::Hand) {
            continue;
        }
        let need = body.static_holding_torque(ji).length();
        out.push_str(&format!(
            "\n    {:<28} tau_max {:>7.3} N m, needs {:>7.3} N m ({:>5.1}%), belly {:.5} m2, joint {:.5} m2, segment {:.3} kg",
            j.name,
            j.muscle.tau_max,
            need,
            100.0 * need / j.muscle.tau_max.max(1e-9),
            j.muscle.area,
            j.muscle.joint_area,
            desc.segments[j.child].mass
        ));
    }
    out
}

/// Joints whose muscles cannot hold the static torque of their share of the weight (the gravity
/// feed-forward needs more than `tau_max`): a finding about the body, reported, not a pass.
fn strength_findings(body: &PhysicalBody) -> Vec<String> {
    let desc = body.desc();
    desc.joints
        .iter()
        .enumerate()
        .filter_map(|(ji, j)| {
            let need = body.static_holding_torque(ji).length();
            (need > j.muscle.tau_max)
                .then(|| format!("`{}` needs {:.3} N m, {:.0}% of tau_max {:.3}", j.name, need, 100.0 * need / j.muscle.tau_max.max(1e-9), j.muscle.tau_max))
        })
        .collect()
}

fn tilt_deg(body: &PhysicalBody) -> f32 {
    let up = body.root_transform().r * Vec3::Y;
    up.dot(Vec3::Y).clamp(-1.0, 1.0).acos().to_degrees()
}

fn quat_angle(q: thrum_core::Quat) -> f32 {
    2.0 * q.w.abs().min(1.0).acos()
}

/// One line of the balance trace: trunk tilt, centre of mass against the support centre and the
/// target, the virtual force asked and applied with the feasibility scale and what limited it,
/// the ground force achieved, the trunk term, the stance shares, the most saturated joints and the
/// largest balance torques. Muscle limits are the traced body's own (the direction test makes
/// them strong).
fn trace_line(_asset: &Asset, ctl: &Controller, body: &PhysicalBody, tick: usize) -> String {
    let desc = body.desc();
    let bs = ctl.balance_state();
    let com = body.center_of_mass();
    let diag = body.diagnostics();
    let stance: Vec<String> = bs.stance.iter().map(|(s, l, share)| format!("{}(leg {:?}) {:.2}", desc.segments[*s].name, l, share)).collect();
    let mut sat: Vec<(u32, f32, usize)> = (0..desc.joints.len())
        .filter(|j| diag.joint_saturated[*j] > 0)
        .map(|j| (diag.joint_saturated[j], diag.joint_torque_peak[j] / desc.joints[j].muscle.tau_max.max(1e-9), j))
        .collect();
    sat.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
    let sat: Vec<String> = sat.iter().take(3).map(|(n, r, j)| format!("{} {n}/4 {:.0}%", desc.joints[*j].name, 100.0 * r)).collect();
    // The balance torque alone can exceed tau_max when it cancels part of a larger opposite
    // servo torque; the total applied torque (after the muscle clamp) is what the limit bounds.
    let mut virt: Vec<(f32, usize)> = (0..desc.joints.len())
        .map(|j| (diag.joint_feedback_torque.get(j).map(|t| t.length()).unwrap_or(0.0) / desc.joints[j].muscle.tau_max.max(1e-9), j))
        .filter(|v| v.0 > 0.0)
        .collect();
    virt.sort_by(|a, b| b.0.total_cmp(&a.0));
    let virt: Vec<String> = virt
        .iter()
        .take(3)
        .map(|(r, j)| {
            format!("{} {:.0}%/{:.0}%", desc.joints[*j].name, 100.0 * r, 100.0 * diag.joint_torque[*j].length() / desc.joints[*j].muscle.tau_max.max(1e-9))
        })
        .collect();
    let name = |l: BalanceLimit| match l {
        BalanceLimit::None => "-".to_string(),
        BalanceLimit::Joint(j) => desc.joints[j].name.clone(),
        BalanceLimit::FootLoad(sg) => format!("load of {}", desc.segments[sg].name),
        BalanceLimit::FootPressure(sg) => format!("pressure centre of {}", desc.segments[sg].name),
    };
    let layers = format!(
        "lambda (last substep; smallest over the tick) trunk {:.2} ({:.2}) by {}, force {:.2} ({:.2}) by {}, stance servo {:.2} ({:.2}) by {}",
        diag.balance_lambda_trunk,
        diag.balance_lambda_min[0],
        name(diag.balance_limit_trunk),
        diag.balance_lambda,
        diag.balance_lambda_min[1],
        name(diag.balance_limit_force),
        diag.balance_lambda_servo,
        diag.balance_lambda_min[2],
        name(diag.balance_limit_servo)
    );
    let (fd, f, a) = (diag.balance_force_demand, diag.balance_force, bs.achieved_force);
    let (td, t) = (diag.balance_torque_demand, diag.balance_torque);
    format!(
        "\n    tick {tick}: tilt {:.1} deg, COM-support ({:+.3},{:+.3}) COM-target ({:+.3},{:+.3}) m, r_in {:.3}, h {:.3}/{:.3} m, w {:.2} (F_max {:.1} N), F asked ({:+.1},{:+.1},{:+.1}) applied ({:+.1},{:+.1},{:+.1}) N, ground ({:+.1},{:+.1},{:+.1}) N, trunk err {:.3} rad T asked ({:+.2},{:+.2}) applied ({:+.2},{:+.2}) N m, {layers}, {} legs, stance [{}], saturated (substeps, peak/tau_max) [{}], balance torque |lambda tau|/tau_max / total applied |tau|/tau_max, last substep [{}]",
        tilt_deg(body),
        com.x - bs.support_centre.x,
        com.z - bs.support_centre.z,
        bs.offset.x,
        bs.offset.z,
        bs.inradius,
        com.y - bs.support_centre.y,
        bs.com_target.y - bs.support_centre.y,
        bs.gains.omega,
        bs.gains.deliverable,
        fd.x,
        fd.y,
        fd.z,
        f.x,
        f.y,
        f.z,
        a.x,
        a.y,
        a.z,
        diag.balance_trunk_error.length(),
        td.x,
        td.z,
        t.x,
        t.z,
        bs.supporting_legs,
        stance.join(", "),
        sat.join(", "),
        virt.join(", ")
    )
}

struct Stand {
    report: String,
    strength: String,
    findings: Vec<String>,
    max_tilt_deg: f32,
    min_height_ratio: f32,
    max_height_ratio: f32,
    late_exertion: f32,
    external: u32,
    legs: usize,
    max_supporting: usize,
    max_force: f32,
    min_lambda: f32,
    ratio_trace: Vec<f32>,
    trace: String,
    rest_margin: String,
    gains: String,
}

/// Track the rest pose for `ticks` ticks.
fn stand(asset: &Asset, balance: bool, ticks: usize) -> Stand {
    let desc = &asset.desc;
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
    body.set_servos(true);
    let mut ctl = Controller::new(desc, &asset.skeleton);
    ctl.set_balance(balance);
    let pose = asset.skeleton.rest_pose();
    let rest_h = rest_com_height(desc);
    let g = ctl.gains();
    let mut s = Stand {
        report: String::new(),
        strength: String::new(),
        findings: Vec::new(),
        max_tilt_deg: 0.0,
        min_height_ratio: f32::INFINITY,
        max_height_ratio: 0.0,
        late_exertion: 0.0,
        external: 0,
        legs: ctl.leg_count(),
        max_supporting: 0,
        max_force: 0.0,
        min_lambda: 1.0,
        ratio_trace: Vec::new(),
        trace: String::new(),
        rest_margin: match ctl.rest_margin() {
            Some((m, d)) => format!("rest pose COM margin {m:+.4} m inside its feet, offset from the feet's centre ({:+.4}, {:+.4}) m", d.x, d.z),
            None => "no legs".to_string(),
        },
        gains: format!("mass {:.2} kg, rest COM height {:.3} m, omega0 {:.2} rad/s", g.mass, g.height, g.omega0),
    };
    for tick in 0..ticks {
        ctl.step(&mut body, &pose).expect("step");
        assert!(body.is_finite(), "state is not finite at tick {tick}");
        s.max_tilt_deg = s.max_tilt_deg.max(tilt_deg(&body));
        let ratio = body.center_of_mass().y / rest_h;
        // The body is released 1 cm above the ground; the first second is the settle.
        if tick >= 60 {
            s.min_height_ratio = s.min_height_ratio.min(ratio);
            s.max_height_ratio = s.max_height_ratio.max(ratio);
        }
        if tick % 30 == 0 {
            s.ratio_trace.push((ratio * 1000.0).round() / 1000.0);
        }
        if tick < 120 && tick % 10 == 0 {
            s.trace.push_str(&format!("{} ratio {ratio:.3}", trace_line(asset, &ctl, &body, tick)));
        }
        if tick == 20 {
            s.report = leg_joint_report(asset, &body);
            let findings = strength_findings(&body);
            s.strength =
                if findings.is_empty() { "every joint can hold its static share".to_string() } else { format!("STRENGTH DEFICIT: {}", findings.join("; ")) };
            s.findings = findings;
        }
        s.external += ctl.external_forces(&body);
        let bs = ctl.balance_state();
        s.max_supporting = s.max_supporting.max(bs.supporting_legs);
        if tick >= 60 {
            s.max_force = s.max_force.max(horizontal(body.diagnostics().balance_force).length());
            s.min_lambda = s.min_lambda.min(body.diagnostics().balance_lambda_min[1]);
        }
        if tick + 1 == ticks {
            let g = bs.gains;
            s.gains.push_str(&format!(", final omega {:.2} rad/s (F_max {:.1} N), kp {:.1} N/m, kd {:.1} N s/m", g.omega, g.deliverable, g.kp, g.kd));
        }
        if tick + 60 >= ticks {
            s.late_exertion = s.late_exertion.max(ctl.exertion(&body));
        }
    }
    s
}

fn horizontal(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

fn stand_report(label: &str, s: &Stand) -> String {
    format!(
        "{label}: tilt {:.1} deg, COM height ratio {:.3}..{:.3} after 1 s, late exertion {:.4}, {} legs ({} supporting at most), largest horizontal applied virtual force after 1 s {:.2} N, smallest feasibility scale after 1 s {:.2}\n  strength at tick 20: {}\n  gains: {}\n  {}\n  leg and arm joints at tick 20:{}\n  COM height ratio every 0.5 s: {:?}\n  first 2 s:{}",
        s.max_tilt_deg,
        s.min_height_ratio,
        s.max_height_ratio,
        s.late_exertion,
        s.legs,
        s.max_supporting,
        s.max_force,
        s.min_lambda,
        s.strength,
        s.gains,
        s.rest_margin,
        s.report,
        s.ratio_trace,
        s.trace
    )
}

/// (a) and (e): upright within 25 deg, COM height within 20% of rest after the 1 s settle, no
/// external force, and at rest the muscles are nearly idle.
fn assert_upright(label: &str, s: &Stand) {
    let report = stand_report(label, s);
    assert!(s.max_tilt_deg <= 25.0, "{label}: trunk tilted {:.1} deg\n{report}", s.max_tilt_deg);
    assert!(
        s.min_height_ratio >= 0.8 && s.max_height_ratio <= 1.2,
        "{label}: COM height ratio to rest went from {:.3} to {:.3}\n{report}",
        s.min_height_ratio,
        s.max_height_ratio
    );
    assert_eq!(s.external, 0, "{label}: external forces were applied\n{report}");
    assert!(s.late_exertion <= 0.05, "{label}: exertion at rest is {:.3}\n{report}", s.late_exertion);
}

#[test]
fn generated_dog_stands_for_ten_seconds_at_rest_effort() {
    let s = stand(dog(), true, 360);
    println!("{}", stand_report("dog", &s));
    assert_upright("dog", &s);
}

/// Quill as designed either stands or names the joints whose muscles cannot hold its weight at
/// its settled posture: it never falls without a reason. (By the body-derived muscle model its
/// knees can only hold it nearly straight: a finding for generation, WG-4772.)
#[test]
fn quill_as_designed_reports_its_strength_deficit() {
    let s = stand(biped(), true, 180);
    let report = stand_report("quill as designed", &s);
    println!("{report}");
    let upright = s.max_tilt_deg <= 25.0 && s.min_height_ratio >= 0.8 && s.external == 0;
    assert!(upright || !s.findings.is_empty(), "Quill fell without a strength deficit to explain it.{NL}{report}", NL = "\n");
}

#[test]
#[ignore = "WG-4783: biped balance and physics-based walking"]
fn quill_stands_on_its_feet() {
    let s = stand(strong_quill(), true, 360);
    let report = format!("{}{NL}  {}", stand_report("quill (strengthened)", &s), strength_line(), NL = "\n");
    println!("{report}");
    assert!(s.legs >= 2, "quill should have two leg chains, found {}{NL}{report}", s.legs, NL = "\n");
    assert!(s.max_supporting >= 1, "balance never found a supporting leg{NL}{report}", NL = "\n");
    assert_upright("quill (strengthened)", &s);
}

/// The size of a fair shove for Quill: the speed at which a rigid inverted pendulum of its
/// centre-of-mass height would just reach the edge of its stance sideways is `w sqrt(g / h)`
/// (`w` the half width of the support polygon); the shove is 1.4 times that, so a body that only
/// stood there would tip over. By the capture-point argument the same bound applies to a body
/// that balances only by moving its centre of pressure inside its feet, so recovering needs
/// more than the ankle strategy (hip motion, crouching); the test reports what happens.
struct Shove {
    speed: f32,
    half_width: f32,
    com_height: f32,
}

fn shove() -> &'static Shove {
    static C: OnceLock<Shove> = OnceLock::new();
    C.get_or_init(|| {
        let asset = strong_quill();
        let desc = &asset.desc;
        let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
        body.set_servos(true);
        let mut ctl = Controller::new(desc, &asset.skeleton);
        let pose = asset.skeleton.rest_pose();
        for _ in 0..60 {
            ctl.step(&mut body, &pose).expect("step");
        }
        let poly = &ctl.balance_state().support_polygon;
        let xs: Vec<f32> = poly.iter().map(|p| p[0]).collect();
        let half_width = if xs.is_empty() { 0.05 } else { (xs.iter().cloned().fold(f32::MIN, f32::max) - xs.iter().cloned().fold(f32::MAX, f32::min)) / 2.0 };
        let com_height = (body.center_of_mass().y - ctl.balance_state().support_centre.y).max(0.1);
        Shove { speed: 1.4 * half_width.max(0.02) * (9.81 / com_height).sqrt(), half_width, com_height }
    })
}

struct Pushed {
    max_tilt_deg: f32,
    end_tilt_deg: f32,
    tilt_before_deg: f32,
    max_force: f32,
    trace: String,
}

/// Stand for 1 s, then give every segment the same sideways velocity and watch 3 s.
fn push(balance: bool) -> Pushed {
    let asset = strong_quill();
    let desc = &asset.desc;
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
    body.set_servos(true);
    let mut ctl = Controller::new(desc, &asset.skeleton);
    ctl.set_balance(balance);
    let pose = asset.skeleton.rest_pose();
    let mut p = Pushed { max_tilt_deg: 0.0, end_tilt_deg: 0.0, tilt_before_deg: 0.0, max_force: 0.0, trace: String::new() };
    for tick in 0..240 {
        if tick == 60 {
            p.tilt_before_deg = tilt_deg(&body);
            for s in 0..desc.segments.len() {
                let lin = body.segment_linvel(s) + Vec3::new(shove().speed, 0.0, 0.0);
                let ang = body.segment_angvel(s);
                body.set_segment_velocity(s, lin, ang);
            }
        }
        ctl.step(&mut body, &pose).expect("step");
        assert!(body.is_finite(), "state is not finite at tick {tick}");
        let t = tilt_deg(&body);
        if tick >= 60 {
            p.max_tilt_deg = p.max_tilt_deg.max(t);
            p.max_force = p.max_force.max(horizontal(body.diagnostics().balance_force).length());
        }
        if tick < 180 && tick % 10 == 0 {
            p.trace.push_str(&trace_line(asset, &ctl, &body, tick));
        }
        p.end_tilt_deg = t;
    }
    p
}

/// (b) A sideways shove of 1.4 times the rigid-pendulum tipping speed, after 1 s of standing:
/// without balance Quill tips past 45 deg within 3 s; with it Quill stays within 25 deg and ends
/// upright.
#[test]
#[ignore = "WG-4783: biped balance and physics-based walking"]
fn balance_recovers_quill_from_a_shove_that_topples_it_without() {
    let sh = shove();
    assert!(sh.half_width > 0.02, "the support polygon is only {:.3} m wide: the stance was not found, so the shove is meaningless", sh.half_width);
    let off = push(false);
    let on = push(true);
    let report = format!(
        "shove {:.3} m/s sideways (support half width {:.3} m, COM height {:.3} m, so the capture-point limit is {:.3} m/s): balance off tilt before {:.1} max {:.1} end {:.1} deg; balance on tilt before {:.1} max {:.1} end {:.1} deg, largest horizontal applied virtual force {:.1} N\n  balance on, ticks 0..180 (shove at 60):{}\n  balance off:{}",
        sh.speed,
        sh.half_width,
        sh.com_height,
        sh.speed / 1.4,
        off.tilt_before_deg,
        off.max_tilt_deg,
        off.end_tilt_deg,
        on.tilt_before_deg,
        on.max_tilt_deg,
        on.end_tilt_deg,
        on.max_force,
        on.trace,
        off.trace
    );
    let report = format!("{report}{NL}  {}", strength_line(), NL = "\n");
    println!("{report}");
    assert!(off.max_tilt_deg > 45.0, "without balance the shove should topple Quill. {report}");
    assert!(on.max_tilt_deg <= 25.0, "with balance Quill should stay within 25 deg. {report}");
    assert!(on.end_tilt_deg <= 25.0, "with balance Quill should end upright. {report}");
}

// ------------------------------------------------------------------ walk diagnostics

#[derive(Default, Clone)]
struct GroupStat {
    n: f32,
    err: f32,
    target: f32,
    actual: f32,
    saturated: f32,
    substeps: f32,
}

struct LegProbe {
    foot: usize,
    foot_bone: usize,
    ticks: u32,
    stance: u32,
    slip_sum: f32,
    slip_n: u32,
    clearance_peak: f32,
    bone_min: f32,
    bone_max: f32,
}

/// (d) and (e): tracking the kinematic walk for 5 s, with the motor's root velocity as the stance
/// legs' velocity target and the pose's trunk tilt as the trunk target, moves the dog forward at
/// least half the kinematic distance with its trunk within 35 deg and no external force.
///
/// Exertion is total positive joint power over the sum of every joint's peak power. Walking is
/// a small fraction of an animal's peak muscle power: at a walk the mechanical work is about a
/// joule per kilogram per metre, while the summed peak power of every joint muscle (250 W/kg of
/// muscle, every joint at once) is what a full-effort sprint or jump would approach. A walk at
/// 0.3 of that sum would be an all-out effort, so the walk is required to rise above 0.1 at its
/// push-offs, and standing to stay at or below 0.05.
#[test]
#[ignore = "WG-4783: biped balance and physics-based walking"]
fn dog_tracks_the_kinematic_walk() {
    let asset = dog();
    let desc = &asset.desc;
    let target = Vec3::new(0.0, 0.0, 3.0);
    let intent = MotorIntent {
        kind: IntentKind::Approach,
        intent_id: "approach".into(),
        focus: Some(target),
        move_target: Some(target),
        speed: 0.8,
        standoff: 0.3,
        ..Default::default()
    };
    let mut motor = Motor::new(&asset.skeleton, &asset.motor, asset.seed, Vec3::ZERO, 0.0).expect("motor");
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
    body.set_servos(true);
    let mut ctl = Controller::new(desc, &asset.skeleton);
    let start = ctl.root_transform(&body).t;
    let rest_h = rest_com_height(desc);

    let mut legs: Vec<LegProbe> = asset
        .skeleton
        .chains_of(thrum_core::skeleton::ChainKind::Leg)
        .map(|c| {
            let foot_bone = *c.bones.last().expect("leg bones") as usize;
            LegProbe {
                foot: desc.bone_segment[foot_bone],
                foot_bone,
                ticks: 0,
                stance: 0,
                slip_sum: 0.0,
                slip_n: 0,
                clearance_peak: 0.0,
                bone_min: f32::MAX,
                bone_max: f32::MIN,
            }
        })
        .collect();
    let leg_names: Vec<String> = asset.skeleton.chains_of(thrum_core::skeleton::ChainKind::Leg).map(|c| c.id.clone()).collect();
    let group_of = |ji: usize| match asset.skeleton.bones[desc.segments[desc.joints[ji].child].bone].role {
        BoneRole::UpperLeg | BoneRole::UpperArm => 0,
        BoneRole::LowerLeg | BoneRole::LowerArm => 1,
        BoneRole::Foot | BoneRole::Hand => 2,
        _ => 3,
    };
    let group_names = ["hip/shoulder", "knee", "ankle", "other"];
    let mut groups = vec![GroupStat::default(); 4];

    let mut kinematic_end = Vec3::ZERO;
    let mut prev_root = Vec3::ZERO;
    let mut max_exertion = 0.0f32;
    let mut base = BodyFeedback::default();
    let (mut min_ratio, mut max_ratio, mut max_tilt) = (f32::INFINITY, 0.0f32, 0.0f32);
    let mut max_tilt_tick = 0;
    let mut path = String::new();
    let mut early = String::new();
    for tick in 0..300 {
        let out = motor.tick(&asset.skeleton, &MotorCtx { dt: 1.0 / 60.0, intent: &intent, terrain: &Terrain::Flat, obstacles: &[], light: 1.0 });
        kinematic_end = out.root.t;
        base = out.feedback;
        let v_kin = if tick == 0 { Vec3::ZERO } else { (out.root.t - prev_root) * 60.0 };
        prev_root = out.root.t;
        ctl.set_desired_velocity(v_kin);
        ctl.step(&mut body, &out.pose).expect("step");
        assert!(body.is_finite(), "state is not finite at tick {tick}");
        assert_eq!(ctl.external_forces(&body), 0, "external force applied at tick {tick}");
        max_exertion = max_exertion.max(ctl.exertion(&body));

        let ratio = body.center_of_mass().y / rest_h;
        min_ratio = min_ratio.min(ratio);
        max_ratio = max_ratio.max(ratio);
        let tilt = tilt_deg(&body);
        if tilt > max_tilt {
            max_tilt = tilt;
            max_tilt_tick = tick;
        }
        if tick % 30 == 29 {
            let p = ctl.root_transform(&body).t;
            let v = body.center_of_mass_velocity();
            path.push_str(&format!(
                "\n    t{:.1}: kin ({:.2},{:.2}) v_kin ({:+.2},{:+.2}) phys ({:.2},{:.2}) v_com ({:+.2},{:+.2}) tilt {tilt:.1} exertion {:.3}",
                (tick + 1) as f32 / 60.0,
                out.root.t.x,
                out.root.t.z,
                v_kin.x,
                v_kin.z,
                p.x - start.x,
                p.z - start.z,
                v.x,
                v.z,
                ctl.exertion(&body)
            ));
        }

        for l in legs.iter_mut() {
            l.ticks += 1;
            let touching: Vec<_> = body.contacts().iter().filter(|c| c.segment == l.foot && c.other.is_none() && c.impulse > 0.0).collect();
            if touching.is_empty() {
                let w = body.segment_world(l.foot);
                let low = desc.segments[l.foot].hull.iter().map(|p| w.point(*p).y).fold(f32::MAX, f32::min);
                l.clearance_peak = l.clearance_peak.max(low);
            } else {
                l.stance += 1;
                for c in &touching {
                    let v = body.segment_point_velocity(l.foot, c.point);
                    l.slip_sum += (v.x * v.x + v.z * v.z).sqrt();
                    l.slip_n += 1;
                }
            }
            let y = body.bone_world(l.foot_bone).t.y;
            l.bone_min = l.bone_min.min(y);
            l.bone_max = l.bone_max.max(y);
        }
        let deltas = body.joint_deltas();
        let diag = body.diagnostics();
        if tick % 10 == 0 {
            let (mut worst, mut worst_err) = ("-", 0.0f32);
            for (ji, j) in desc.joints.iter().enumerate() {
                let e = quat_angle(deltas[ji].inverse() * body.targets()[ji]);
                if e > worst_err {
                    worst_err = e;
                    worst = &j.name;
                }
            }
            early.push_str(&format!(
                "{} | walk, ratio {ratio:.3}, v_kin ({:+.2},{:+.2}), worst joint `{worst}` off by {worst_err:.3} rad, exertion {:.3}",
                trace_line(asset, &ctl, &body, tick),
                v_kin.x,
                v_kin.z,
                ctl.exertion(&body)
            ));
        }
        for ji in 0..desc.joints.len() {
            let g = &mut groups[group_of(ji)];
            g.n += 1.0;
            g.err += quat_angle(deltas[ji].inverse() * body.targets()[ji]);
            g.target += quat_angle(body.targets()[ji]);
            g.actual += quat_angle(deltas[ji]);
            g.saturated += diag.joint_saturated[ji] as f32;
            g.substeps += diag.substeps as f32;
        }
    }
    let kinematic = horizontal(kinematic_end).length();
    let physical = horizontal(ctl.root_transform(&body).t - start).length();
    let forward = (ctl.root_transform(&body).t - start).z;
    let fb = ctl.feedback(&body, &base);

    let mut report = format!(
        "walk: kinematic {kinematic:.3} m, physical {physical:.3} m (forward {forward:.3}), max exertion {max_exertion:.3}, COM height ratio {min_ratio:.3}..{max_ratio:.3}, max trunk tilt {max_tilt:.1} deg at tick {max_tilt_tick}\n  path:{path}\n  trace every 10 ticks:{early}"
    );
    for (l, name) in legs.iter().zip(&leg_names) {
        report.push_str(&format!(
            "\n  leg `{name}` foot segment `{}` skin {:?}: stance fraction {:.2}, mean slip speed {:.3} m/s over {} contacts, peak clearance in swing {:.4} m, foot bone height range {:.4} m",
            desc.segments[l.foot].name,
            desc.segments[l.foot].skin,
            l.stance as f32 / l.ticks.max(1) as f32,
            l.slip_sum / l.slip_n.max(1) as f32,
            l.slip_n,
            l.clearance_peak,
            l.bone_max - l.bone_min
        ));
    }
    for (g, name) in groups.iter().zip(group_names) {
        report.push_str(&format!(
            "\n  joints `{name}` ({} samples): mean |target| {:.3} rad, mean |actual| {:.3} rad, mean |target-actual| {:.3} rad, saturated {:.1}% of substeps",
            g.n as u32,
            g.target / g.n.max(1.0),
            g.actual / g.n.max(1.0),
            g.err / g.n.max(1.0),
            100.0 * g.saturated / g.substeps.max(1.0)
        ));
    }
    println!("walk trace every 10 ticks:{early}");
    println!("{report}");
    assert!(kinematic > 0.5, "the kinematic walk should cover ground ({kinematic:.3} m). {report}");
    assert!(forward >= 0.5 * kinematic, "physical body moved {forward:.3} m forward of the kinematic {kinematic:.3} m.\n{report}");
    assert!(max_tilt <= 35.0, "the trunk tilted {max_tilt:.1} deg while walking.\n{report}");
    assert!(max_exertion > 0.1, "walking should take effort (max exertion {max_exertion:.3}).\n{report}");
    assert!(!fb.flipping && fb.pos.is_finite() && fb.yaw.is_finite());
}

#[test]
fn readback_pose_reproduces_the_physical_bones() {
    let asset = dog();
    let desc = &asset.desc;
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
    body.set_servos(true);
    let mut ctl = Controller::new(desc, &asset.skeleton);
    let pose = asset.skeleton.rest_pose();
    for _ in 0..60 {
        ctl.step(&mut body, &pose).expect("step");
    }
    let root = ctl.root_transform(&body);
    let world = ctl.pose(&body).world(&asset.skeleton);
    for (b, w) in body.bone_transforms().iter().enumerate() {
        let rebuilt = root.mul(&world[b]);
        assert!((rebuilt.t - w.t).length() < 1e-3, "bone {b} position differs by {}", (rebuilt.t - w.t).length());
        assert!(rebuilt.r.dot(w.r).abs() > 0.9999, "bone {b} rotation differs");
    }
}

/// (c) The balance law's direction: after 1 s of standing, a commanded centre-of-mass offset of
/// `sign * r_in / 2` along x (`r_in` the support polygon's inradius) moves Quill's centre of mass
/// that way over the next second, compared with the same body given no command (standing drifts
/// a little by itself). Quill's legs are strengthened to a normal animal margin (see
/// `strong_biped`).
#[test]
#[ignore = "WG-4783: biped balance and physics-based walking"]
fn balance_com_offset_command_moves_the_com_the_commanded_way() {
    let asset = strong_quill();
    let desc = &asset.desc;
    // Returns the COM x change over the commanded second, the inradius at the command and a trace.
    let run = |command: Option<f32>| {
        let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
        body.set_servos(true);
        let mut ctl = Controller::new(desc, &asset.skeleton);
        let pose = asset.skeleton.rest_pose();
        let mut trace = String::new();
        for tick in 0..60 {
            ctl.step(&mut body, &pose).expect("step");
            if tick % 10 == 0 {
                trace.push_str(&trace_line(asset, &ctl, &body, tick));
            }
        }
        let r_in = ctl.balance_state().inradius;
        let supporting = ctl.balance_state().supporting_legs;
        let before = body.center_of_mass();
        if let Some(d) = command {
            ctl.set_com_offset(Vec3::new(d, 0.0, 0.0));
        }
        for tick in 60..120 {
            ctl.step(&mut body, &pose).expect("step");
            assert!(body.is_finite(), "state is not finite at tick {tick}");
            if tick % 10 == 0 {
                trace.push_str(&trace_line(asset, &ctl, &body, tick));
            }
        }
        (body.center_of_mass().x - before.x, r_in, supporting, trace)
    };
    let (drift, r_in, supporting, base_trace) = run(None);
    assert!(supporting > 0, "no supporting leg after 1 s of standing, nothing to command.\n  baseline:{base_trace}");
    let d = 0.5 * r_in;
    for sign in [1.0f32, -1.0] {
        let (moved, _, _, trace) = run(Some(sign * d));
        let effect = moved - drift;
        let report = format!(
            "command {:+.4} m x (inradius {r_in:.4} m): COM moved {moved:+.4} m, standing drift {drift:+.4} m, effect {effect:+.4} m\n  commanded:{trace}\n  baseline:{base_trace}",
            sign * d
        );
        println!("{report}");
        assert!(effect * sign > 0.3 * d, "the COM should move at least 30% of the commanded offset the commanded way. {report}");
    }
}

/// With gravity compensation the servos hold the rest pose more closely than without.
#[test]
fn gravity_compensation_reduces_the_standing_joint_error() {
    let asset = dog();
    let desc = &asset.desc;
    let error = |gain: f32| {
        let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
        body.set_servos(true);
        let mut ctl = Controller::new(desc, &asset.skeleton);
        ctl.set_balance(false);
        ctl.set_gravity_compensation(gain);
        let pose = asset.skeleton.rest_pose();
        let mut total = 0.0f32;
        for tick in 0..120 {
            ctl.step(&mut body, &pose).expect("step");
            if tick >= 100 {
                let deltas = body.joint_deltas();
                total += (0..deltas.len()).map(|j| quat_angle(deltas[j].inverse() * body.targets()[j])).sum::<f32>() / deltas.len() as f32;
            }
        }
        total / 20.0
    };
    let (off, on) = (error(0.0), error(1.0));
    assert!(off.is_finite() && on.is_finite() && off > 1e-5, "nothing was measured (without {off}, with {on})");
    println!("mean joint error standing: without compensation {off:.4} rad, with {on:.4} rad");
    assert!(on <= off, "gravity compensation should reduce the joint error ({on:.4} with, {off:.4} without)");
}

// ------------------------------------------------------------------ pose -> target mapping

fn tansy_parts() -> &'static Asset {
    static C: OnceLock<Asset> = OnceLock::new();
    C.get_or_init(|| {
        let mut def = load_def("tansy_parts.json");
        let mut timings = BTreeMap::new();
        let original = def.morphology.cell_size;
        def.morphology.cell_size = 0.01;
        let assets = thrum_sim::CreatureAssets::build(&def, &mut timings).or_else(|_| {
            def.morphology.cell_size = original;
            thrum_sim::CreatureAssets::build(&def, &mut timings)
        });
        let assets = assets.expect("build tansy_parts");
        let tissue = TissueInput::for_creature(&def, &assets.mesh);
        let desc = PhysicalBodyDesc::build_with(&assets.skeleton, &assets.mesh, &tissue, &coarse()).expect("physical body");
        Asset { desc, skeleton: assets.skeleton, motor: def.motor, seed: def.seed }
    })
}

fn mirror_quat(q: thrum_core::Quat) -> thrum_core::Quat {
    // Reflection through the x = 0 plane: R -> M R M.
    thrum_core::Quat::from_xyzw(q.x, -q.y, -q.z, q.w)
}

/// The name with left and right swapped (tokens `left`/`right`/`l`/`r` between separators).
fn mirror_name(name: &str) -> String {
    let mut out = String::new();
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        out.push_str(match token.as_str() {
            "left" => "right",
            "right" => "left",
            "l" => "r",
            "r" => "l",
            other => other,
        });
        token.clear();
    };
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            token.push(ch);
        } else {
            flush(&mut token, &mut out);
            out.push(ch);
        }
    }
    flush(&mut token, &mut out);
    out
}

/// Joints of the legs whose child bone hangs directly from the parent segment's primary bone.
fn leg_joints(asset: &Asset) -> Vec<usize> {
    let desc = &asset.desc;
    let in_leg: Vec<bool> = {
        let mut v = vec![false; asset.skeleton.bones.len()];
        for c in asset.skeleton.chains_of(thrum_core::skeleton::ChainKind::Leg) {
            for b in &c.bones {
                v[*b as usize] = true;
            }
        }
        v
    };
    desc.joints
        .iter()
        .enumerate()
        .filter(|(_, j)| {
            let cb = desc.segments[j.child].bone;
            in_leg[cb] && asset.skeleton.bones[cb].parent.map(|p| p as usize) == Some(desc.segments[j.parent].bone)
        })
        .map(|(ji, _)| ji)
        .collect()
}

fn max_angle(targets: &[thrum_core::Quat]) -> f32 {
    targets.iter().map(|q| quat_angle(*q)).fold(0.0, f32::max)
}

/// (a) Tracking the rest pose gives identity targets, (b) a delta on one bone gives exactly that
/// delta on that joint and nothing on the others.
#[test]
fn tracking_maps_the_rest_pose_to_identity_and_a_bone_delta_to_its_joint() {
    for (label, asset) in [("dog", dog()), ("quill", biped()), ("tansy_parts", tansy_parts())] {
        let desc = &asset.desc;
        let ctl = Controller::new(desc, &asset.skeleton);
        let rest = asset.skeleton.rest_pose();
        let targets = ctl.track_pose(&rest).expect("targets");
        assert!(max_angle(&targets) < 1e-4, "{label}: the rest pose should track to identity, worst angle {}", max_angle(&targets));

        let legs = leg_joints(asset);
        assert!(!legs.is_empty(), "{label}: no leg joints found");
        for ji in legs {
            let j = &desc.joints[ji];
            let bone = desc.segments[j.child].bone;
            let mut pose = rest.clone();
            pose.local[bone].r = (thrum_core::Quat::from_rotation_x(0.2) * pose.local[bone].r).normalize();
            let t = ctl.track_pose(&pose).expect("targets");
            for (k, q) in t.iter().enumerate() {
                let a = quat_angle(*q);
                if k == ji {
                    assert!((a - 0.2).abs() < 1e-3, "{label}: joint `{}` should track 0.2 rad, got {a}", j.name);
                } else {
                    assert!(a < 1e-3, "{label}: rotating `{}` moved joint `{}` by {a} rad", j.name, desc.joints[k].name);
                }
            }
        }
    }
}

/// (b, c) On Quill with gravity off: a rotation of one leg bone about the model X axis bends the
/// physical joint exactly as the pose's forward kinematics does, and the left and right
/// counterparts move as mirror images.
#[test]
fn tracked_leg_deltas_bend_the_physical_joints_like_the_pose_and_mirror() {
    let asset = biped();
    let desc = &asset.desc;
    let skel = &asset.skeleton;
    let rest = skel.rest_pose();
    let rest_world = rest.world(skel);
    let legs = leg_joints(asset);
    let bone_of = |ji: usize| desc.segments[desc.joints[ji].child].bone;

    // The rig itself must be mirror symmetric for the mirror comparison to mean anything.
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for &a in &legs {
        let mirrored = mirror_name(&desc.joints[a].name);
        if let Some(&b) = legs.iter().find(|b| desc.joints[**b].name == mirrored && **b != a) {
            if a < b {
                pairs.push((a, b));
            }
        }
    }
    assert!(!pairs.is_empty(), "no left/right leg joint pairs found among {:?}", legs.iter().map(|j| &desc.joints[*j].name).collect::<Vec<_>>());

    let settle = |pose: &thrum_core::skeleton::Pose| -> (Vec<thrum_core::Quat>, thrum_core::Quat) {
        let ctl = Controller::new(desc, skel);
        let mut body = PhysicalBody::new(desc, &Terrain::Flat, Xf::from_t(Vec3::new(0.0, 1.0, 0.0)));
        body.set_gravity_scale(0.0);
        body.set_servos(true);
        body.set_targets(&ctl.track_pose(pose).expect("targets")).expect("set targets");
        for _ in 0..60 {
            body.step_tick();
        }
        assert!(body.is_finite());
        let model = body.root_transform().r;
        (desc.segments.iter().map(|s| model.inverse() * body.segment_world(desc.bone_segment[s.bone]).r).collect(), model)
    };

    for (a, b) in pairs {
        let (ba, bb) = (bone_of(a), bone_of(b));
        let sym = quat_angle(mirror_quat(rest_world[ba].r) * rest_world[bb].r.inverse());
        assert!(sym < 1e-3, "the rig is not mirror symmetric at `{}` / `{}` (rest orientations differ by {sym} rad)", desc.joints[a].name, desc.joints[b].name);
        let mut results = Vec::new();
        for bone in [ba, bb] {
            let mut pose = rest.clone();
            let parent = skel.bones[bone].parent.expect("leg bone has a parent") as usize;
            let wp = rest_world[parent].r;
            // A rotation of 0.2 rad about the model X axis, expressed in the parent's frame.
            pose.local[bone].r = (wp.inverse() * thrum_core::Quat::from_rotation_x(0.2) * wp * pose.local[bone].r).normalize();
            let expected = pose.world(skel)[bone].r;
            let (physical, _) = settle(&pose);
            let seg = desc.bone_segment[bone];
            let got = physical[seg];
            let err = quat_angle(got.inverse() * expected);
            assert!(err < 0.08, "bone `{}`: the physical orientation differs from the pose's by {err} rad", skel.bones[bone].name);
            results.push(got);
        }
        let mirror_err = quat_angle(mirror_quat(results[0]) * results[1].inverse());
        assert!(mirror_err < 0.1, "`{}` and `{}` did not move as mirror images ({mirror_err} rad apart)", desc.joints[a].name, desc.joints[b].name);
    }
}

/// Finding: the motor's own first pose against the rest pose, joint by joint, and its left/right
/// symmetry.
#[test]
fn motor_start_pose_is_near_rest_and_symmetric() {
    let asset = dog();
    let desc = &asset.desc;
    let ctl = Controller::new(desc, &asset.skeleton);
    let mut motor = Motor::new(&asset.skeleton, &asset.motor, asset.seed, Vec3::ZERO, 0.0).expect("motor");
    let intent = MotorIntent {
        kind: IntentKind::Approach,
        intent_id: "approach".into(),
        focus: Some(Vec3::new(0.0, 0.0, 3.0)),
        move_target: Some(Vec3::new(0.0, 0.0, 3.0)),
        speed: 0.8,
        standoff: 0.3,
        ..Default::default()
    };
    let out = motor.tick(&asset.skeleton, &MotorCtx { dt: 1.0 / 60.0, intent: &intent, terrain: &Terrain::Flat, obstacles: &[], light: 1.0 });
    let targets = ctl.track_pose(&out.pose).expect("targets");
    let mut report = String::new();
    let mut worst: Vec<(f32, String)> = Vec::new();
    for (ji, j) in desc.joints.iter().enumerate() {
        let a = quat_angle(targets[ji]);
        report.push_str(&format!("{NL}    {:<32} {a:.3} rad", j.name, NL = "\n"));
        worst.push((a, j.name.clone()));
    }
    println!("motor pose at tick 0, angle of every joint's target from rest:{report}");
    worst.sort_by(|a, b| b.0.total_cmp(&a.0));
    assert!(worst[0].0 < 1.0, "the motor's first pose has {} {:.3} rad away from rest.{report}", worst[0].1, worst[0].0);
    for (ji, j) in desc.joints.iter().enumerate() {
        let mirrored = mirror_name(&j.name);
        if let Some(k) = desc.joints.iter().position(|o| o.name == mirrored) {
            let diff = (quat_angle(targets[ji]) - quat_angle(targets[k])).abs();
            assert!(
                diff < 0.3,
                "`{}` ({:.3} rad) and `{}` ({:.3} rad) start asymmetrically.{report}",
                j.name,
                quat_angle(targets[ji]),
                mirrored,
                quat_angle(targets[k])
            );
        }
    }
}

fn trunk_pitch(body: &PhysicalBody) -> f32 {
    let up = body.root_transform().r * Vec3::Y;
    up.z.atan2(up.y)
}

/// The trunk term's direction: after 1 s of standing, a commanded trunk pitch of `sign * 0.1`
/// rad (about X, nose down for +) turns the root segment that way over the next 0.75 s, compared
/// with the same body given no command. On the strengthened Quill and the generated dog.
#[test]
#[ignore = "WG-4783: biped balance and physics-based walking"]
fn balance_trunk_tilt_command_turns_the_trunk_the_commanded_way() {
    for (label, asset) in [("quill (strengthened)", strong_quill()), ("dog", dog())] {
        let desc = &asset.desc;
        let run = |command: f32| {
            let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
            body.set_servos(true);
            let mut ctl = Controller::new(desc, &asset.skeleton);
            let pose = asset.skeleton.rest_pose();
            let mut trace = String::new();
            for tick in 0..60 {
                ctl.step(&mut body, &pose).expect("step");
                if tick % 10 == 0 {
                    trace.push_str(&trace_line(asset, &ctl, &body, tick));
                }
            }
            let before = trunk_pitch(&body);
            ctl.set_trunk_tilt(Vec3::new(command, 0.0, 0.0));
            for tick in 60..105 {
                ctl.step(&mut body, &pose).expect("step");
                assert!(body.is_finite(), "state is not finite at tick {tick}");
                if tick % 10 == 0 {
                    trace.push_str(&trace_line(asset, &ctl, &body, tick));
                }
            }
            (trunk_pitch(&body) - before, trace)
        };
        let (drift, base_trace) = run(0.0);
        for sign in [1.0f32, -1.0] {
            let (turned, trace) = run(sign * 0.1);
            let effect = turned - drift;
            let report = format!(
                "{label}: trunk pitch command {:+.2} rad: the trunk turned {turned:+.4} rad, standing drift {drift:+.4}, effect {effect:+.4} rad\n  commanded:{trace}\n  baseline:{base_trace}",
                sign * 0.1
            );
            println!("{report}");
            assert!(effect * sign > 0.03, "the trunk should turn at least 30% of the commanded pitch the commanded way. {report}");
        }
    }
}

/// The stance-hip mechanism: the balance torques of each stance chain's top joint act on the
/// trunk, and together with the stance forces carried to the hips they give the trunk exactly the
/// applied trunk torque about the centre of mass (the centre-of-mass force is distributed with no
/// moment about it). Checked on the strengthened Quill and the dog after half a second of standing,
/// from the body's own task and diagnostics.
#[test]
fn balance_trunk_torque_reaches_the_trunk_through_the_hips() {
    for (label, asset) in [("quill (strengthened)", strong_quill()), ("dog", dog())] {
        let desc = &asset.desc;
        let mut body = PhysicalBody::new(desc, &Terrain::Flat, standing_root(desc));
        body.set_servos(true);
        let mut ctl = Controller::new(desc, &asset.skeleton);
        let pose = asset.skeleton.rest_pose();
        let mut trace = String::new();
        for tick in 0..30 {
            ctl.update(&mut body, &pose).expect("update");
            // Evaluate at the state the body's last substep saw: compare before stepping on.
            body.step_tick();
            if tick % 10 == 0 {
                trace.push_str(&trace_line(asset, &ctl, &body, tick));
            }
        }
        let task = body.balance_task().expect("a balance task after standing").clone();
        let d = body.diagnostics().clone();
        let com = body.center_of_mass();
        let (lt, lf) = (d.balance_lambda_trunk, d.balance_lambda);
        let (f, t) = (d.balance_force_demand, d.balance_torque_demand);
        let mut on_trunk = Vec3::ZERO;
        let mut hips: Vec<usize> = Vec::new();
        let mut levers = Vec3::ZERO;
        for leg in &task.legs {
            let c = [f.x * lf, f.y * lf, f.z * lf, t.x * lt, t.z * lt];
            let force: Vec3 = (0..5).map(|k| leg.unit[k].0 * c[k]).sum();
            let &(hip, seg_side_is_child) = leg.joints.last().expect("a chain");
            let a = body.segment_world(desc.joints[hip].child).t;
            levers += (a - com).cross(force);
            if !hips.contains(&hip) {
                hips.push(hip);
                // The trunk is the hip's other side.
                on_trunk += if seg_side_is_child { -d.joint_feedback_torque[hip] } else { d.joint_feedback_torque[hip] };
            }
        }
        let total = on_trunk + levers;
        let applied = d.balance_torque;
        let err = Vec3::new(total.x - applied.x, 0.0, total.z - applied.z).length();
        let report = format!(
            "{label}: hips on the trunk ({:+.3},{:+.3},{:+.3}) N m + stance forces at the hips ({:+.3},{:+.3},{:+.3}) = ({:+.3},{:+.3}) about the COM; applied trunk torque ({:+.3},{:+.3}) N m (lambda T {lt:.2}, lambda F {lf:.2}), {} stance segments\n  first half second:{trace}",
            on_trunk.x, on_trunk.y, on_trunk.z, levers.x, levers.y, levers.z, total.x, total.z, applied.x, applied.z, task.legs.len()
        );
        println!("{report}");
        assert!(!task.legs.is_empty(), "no stance. {report}");
        assert!(err <= 0.1 * applied.length() + 0.05 * (f.length() * lf * 0.01 + 1.0), "the trunk does not feel the trunk torque. {report}");
    }
}
