//! Acceptance tests of the physical body (docs/physics.md, layer 1).
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use thrum_core::def::CreatureDef;
use thrum_core::hash::StateHasher;
use thrum_core::math::Xf;
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_core::skeleton::{Bone, BoneRole, JointLimit, Side, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_gen::{CreatureDocument, GenSpec, Generator, MeshQuality};
use thrum_physics::{BuildOptions, PhysicalBody, PhysicalBodyDesc, SkinClass, TissueInput};

fn root_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load_def(name: &str) -> CreatureDef {
    let text = std::fs::read_to_string(root_dir().join("creatures").join(name)).expect("read creature definition");
    serde_json::from_str(&text).expect("parse creature definition")
}

/// A generated creature reduced to plain data, cached once per test binary.
struct Gen {
    mesh: SkinnedMesh,
    skeleton: Skeleton,
    /// Generator tissue index per vertex (empty when absent).
    tissue: Vec<u8>,
    zones: Vec<u16>,
    zone_names: Vec<String>,
    graph: thrum_gen_core::AnatomyGraph,
    bone_ids: Vec<String>,
}

/// Generate a creature at the lowest mesh quality and bridge it to Thrum's types.
fn generate(name: &str) -> Gen {
    let def = load_def(name);
    let g = def.generator.expect("generated creature");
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
    Gen {
        mesh: bridged.mesh,
        skeleton: bridged.skeleton,
        tissue: made.mesh.tissue.clone(),
        zones: made.mesh.zones.clone(),
        zone_names: made.mesh.zone_names.clone(),
        graph: made.graph.clone(),
        bone_ids: bridged.bone_ids,
    }
}

fn dog() -> &'static Gen {
    static C: OnceLock<Gen> = OnceLock::new();
    C.get_or_init(|| generate("tansy.json"))
}

fn serpent() -> &'static Gen {
    static C: OnceLock<Gen> = OnceLock::new();
    C.get_or_init(|| generate("serpent.json"))
}

fn generated_tissue(g: &Gen, body_skin: SkinClass) -> TissueInput {
    if g.tissue.len() == g.mesh.vertices.len() {
        TissueInput::from_generated(&g.tissue, &g.zones, &g.zone_names, body_skin)
    } else {
        TissueInput::uniform(1000.0, body_skin)
    }
}

/// Coarse enough for the dynamics tests: small bones merge into their neighbours.
fn coarse() -> BuildOptions {
    BuildOptions { cells_along_longest: 16, ..BuildOptions::default() }
}

fn parts_dog_desc() -> &'static PhysicalBodyDesc {
    static C: OnceLock<PhysicalBodyDesc> = OnceLock::new();
    C.get_or_init(|| {
        let (skel, mesh, tissue) = tansy_parts_assets();
        PhysicalBodyDesc::build_with(skel, mesh, tissue, &coarse()).expect("physical body")
    })
}

fn serpent_desc() -> &'static PhysicalBodyDesc {
    static C: OnceLock<PhysicalBodyDesc> = OnceLock::new();
    C.get_or_init(|| {
        let g = serpent();
        PhysicalBodyDesc::build_with(&g.skeleton, &g.mesh, &generated_tissue(g, SkinClass::Scales), &coarse()).expect("physical body")
    })
}

/// The generated dog at the default resolution (cell at most 1/40 of the longest extent).
fn dog_desc() -> &'static PhysicalBodyDesc {
    static C: OnceLock<PhysicalBodyDesc> = OnceLock::new();
    C.get_or_init(|| {
        let g = dog();
        PhysicalBodyDesc::build(&g.skeleton, &g.mesh, &generated_tissue(g, SkinClass::Fur)).expect("physical body")
    })
}

/// Root placing the body's lowest collider point `height` above the flat ground.
fn drop_root(desc: &PhysicalBodyDesc, height: f32) -> Xf {
    Xf::from_t(Vec3::new(0.0, height - desc.lowest_point_y(), 0.0))
}

// ------------------------------------------------------------------ voxeliser accuracy

/// A closed surface of revolution about Y from `(y, radius)` rings; the end rings have radius 0.
fn revolve(profile: &[(f32, f32)], around: usize, dy: f32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut pos = Vec::new();
    for &(y, r) in profile {
        for k in 0..around {
            let a = std::f32::consts::TAU * k as f32 / around as f32;
            pos.push([r * a.cos(), y + dy, r * a.sin()]);
        }
    }
    let mut idx = Vec::new();
    for i in 0..profile.len() - 1 {
        for k in 0..around {
            let k1 = (k + 1) % around;
            let (p00, p01) = ((i * around + k) as u32, (i * around + k1) as u32);
            let (p10, p11) = (((i + 1) * around + k) as u32, ((i + 1) * around + k1) as u32);
            idx.extend_from_slice(&[p00, p01, p11, p00, p11, p10]);
        }
    }
    (pos, idx)
}

fn one_bone_mesh(parts: &[(Vec<[f32; 3]>, Vec<u32>)]) -> SkinnedMesh {
    let mut mesh = SkinnedMesh { parts: vec!["m".into()], ..Default::default() };
    for (pos, idx) in parts {
        let base = mesh.vertices.len() as u32;
        for p in pos {
            mesh.vertices.push(Vertex { pos: *p, weights: [1.0, 0.0, 0.0, 0.0], ..Default::default() });
            mesh.vertex_part.push(0);
            mesh.vertex_u.push(0.0);
        }
        mesh.indices.extend(idx.iter().map(|i| i + base));
    }
    mesh
}

fn sphere_profile(r: f32, rings: usize) -> Vec<(f32, f32)> {
    (0..rings)
        .map(|i| {
            let t = std::f32::consts::PI * i as f32 / (rings - 1) as f32;
            (-r * t.cos(), if i == 0 || i == rings - 1 { 0.0 } else { r * t.sin() })
        })
        .collect()
}

fn voxel_volume(mesh: &SkinnedMesh) -> f32 {
    let v = thrum_physics::voxel::voxelise(mesh, &TissueInput::flesh(), 40).expect("voxelise");
    v.samples.len() as f32 * v.cell.powi(3)
}

fn assert_volume(label: &str, mesh: &SkinnedMesh, exact: f32) {
    let v = voxel_volume(mesh);
    let err = (v - exact) / exact;
    println!("{label}: voxel volume {v:.5} m3, exact {exact:.5} m3, error {:+.2}%", err * 100.0);
    assert!(err.abs() <= 0.03, "{label}: voxel volume {v:.5} is {:+.2}% from the exact {exact:.5}", err * 100.0);
}

#[test]
fn voxeliser_volume_is_exact_for_known_shapes() {
    use std::f32::consts::PI;
    let r = 0.5f32;
    let sphere = revolve(&sphere_profile(r, 48), 64, 0.0);
    assert_volume("sphere", &one_bone_mesh(&[sphere]), 4.0 / 3.0 * PI * r.powi(3));

    // Capsule: cylinder of half length h between two hemispheres.
    let (r, h) = (0.25f32, 0.5f32);
    let mut profile = Vec::new();
    for i in 0..=24 {
        let t = PI / 2.0 * i as f32 / 24.0;
        profile.push((-h - r * t.cos(), if i == 0 { 0.0 } else { r * t.sin() }));
    }
    for i in 0..=24 {
        let t = PI / 2.0 * i as f32 / 24.0;
        profile.push((h + r * t.sin(), if i == 24 { 0.0 } else { r * t.cos() }));
    }
    let capsule = revolve(&profile, 64, 0.0);
    assert_volume("capsule", &one_bone_mesh(&[capsule]), PI * r * r * 2.0 * h + 4.0 / 3.0 * PI * r.powi(3));

    // Two overlapping spheres in one mesh: the union counts the overlap once.
    let (r, d) = (0.5f32, 0.4f32);
    let a = revolve(&sphere_profile(r, 48), 64, 0.0);
    let b = revolve(&sphere_profile(r, 48), 64, d);
    let lens = PI * (4.0 * r + d) * (2.0 * r - d).powi(2) / 12.0;
    assert_volume("two overlapping spheres", &one_bone_mesh(&[a, b]), 2.0 * 4.0 / 3.0 * PI * r.powi(3) - lens);
}

// ------------------------------------------------------------------ generated dog mass

/// Volume enclosed by a closed mesh (divergence theorem); overlapping components count twice.
fn signed_volume(mesh: &SkinnedMesh) -> f32 {
    let mut v = 0.0f64;
    for t in mesh.indices.chunks_exact(3) {
        let p = |i: u32| {
            let q = mesh.vertices[i as usize].pos;
            [q[0] as f64, q[1] as f64, q[2] as f64]
        };
        let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
        v += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
    }
    (v / 6.0).abs() as f32
}

/// Voxel mass per segment next to the metrics' mass of the nodes whose first bone it holds.
fn mass_report(g: &Gen, desc: &PhysicalBodyDesc) -> String {
    use std::fmt::Write;
    let mut per_seg_metrics = vec![0.0f32; desc.segments.len()];
    let mut unmapped = 0.0f32;
    let mut rows = String::new();
    for node in &g.graph.nodes {
        let mut single = g.graph.clone();
        single.nodes = vec![node.clone()];
        let m = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thrum_gen_anatomy::body_metrics(&single).mass_kg)).unwrap_or(f32::NAN);
        let seg = node.segments.first().and_then(|s| g.bone_ids.iter().position(|b| *b == s.id)).map(|b| desc.bone_segment[b]);
        match seg {
            Some(s) => per_seg_metrics[s] += m,
            None => unmapped += m,
        }
        let _ = writeln!(
            rows,
            "    node {:<22} metrics {:>8.3} kg  blobs {:>2} parts {:>2} tissue {:?}",
            node.id,
            m,
            node.blobs.len(),
            node.parts.len(),
            node.tissue
        );
    }
    let mut out = String::from("\n  segment (voxel kg | metrics kg of nodes it drives)\n");
    for (i, s) in desc.segments.iter().enumerate() {
        let _ = writeln!(out, "    {:<28} {:>8.3} | {:>8.3}", s.name, s.mass, per_seg_metrics[i]);
    }
    let _ = writeln!(out, "    (nodes with no matching bone: {unmapped:.3} kg)");
    out.push_str(&rows);
    let mut counts = BTreeMap::new();
    for t in &g.tissue {
        *counts.entry(*t).or_insert(0usize) += 1;
    }
    let tissue = generated_tissue(g, SkinClass::Fur);
    let mean = if tissue.density.is_empty() { tissue.default_density } else { tissue.density.iter().sum::<f32>() / tissue.density.len() as f32 };
    let _ = writeln!(out, "  vertex tissue counts (Tissue::index -> n): {counts:?}; mean vertex density {mean:.1} kg/m3");
    let _ = writeln!(out, "  mesh parts: {:?}", g.mesh.parts);
    out
}

#[test]
fn generated_dog_mass_matches_body_metrics() {
    let g = dog();
    let desc = dog_desc();
    let expected = thrum_gen_anatomy::body_metrics(&g.graph).mass_kg;
    let mass = desc.total_mass();
    let voxel_volume: f32 = desc.segments.iter().map(|s| s.volume).sum();
    let enclosed = signed_volume(&g.mesh);
    let report = mass_report(g, desc);
    println!(
        "voxel mass {mass:.3} kg, metrics {expected:.3} kg (ratio {:.3}); voxel volume {voxel_volume:.5} m3, mesh signed volume {enclosed:.5} m3{report}",
        mass / expected
    );

    // The voxeliser is exact on known shapes (see above); on the real mesh it must agree with the
    // volume the mesh encloses (an upper bound: overlapping components count twice there).
    assert!(
        voxel_volume <= enclosed * 1.1 && voxel_volume >= enclosed * 0.5,
        "voxel volume {voxel_volume:.5} m3 disagrees with the mesh's enclosed volume {enclosed:.5} m3{report}"
    );
    // BodyMetrics is an estimate from ellipsoids and frusta with an embedded-volume fudge factor;
    // only a gross disagreement is an error. It does not discount sculpted coat (ruff, plume,
    // feathering, pendant ear lobes: `Tissue::Fur`, a tenth the density of flesh), so it reads
    // high for a long-coated dog; the voxel mass is the measured one.
    let ratio = mass / expected;
    assert!((0.4..=2.0).contains(&ratio), "voxel mass {mass:.3} kg vs BodyMetrics {expected:.3} kg (ratio {ratio:.3}){report}");
    assert!(desc.segments.len() >= 2, "a dog is more than one segment");
    for s in &desc.segments {
        assert!(s.mass > 0.0 && s.mass.is_finite(), "segment `{}` has mass {}", s.name, s.mass);
        assert!(s.inertia_positive_definite(), "segment `{}` inertia {:?} is not positive definite", s.name, s.inertia);
        assert!(s.hull.len() >= 4 && s.hull.len() <= 48, "segment `{}` has {} collider points", s.name, s.hull.len());
    }
    assert_eq!(desc.joints.len() + 1, desc.segments.len());
    for j in &desc.joints {
        let m = j.muscle;
        assert!(m.tau_max > 0.0 && m.omega_max > 0.0 && m.p_max > 0.0, "joint `{}` has degenerate muscles {m:?}", j.name);
        assert!(m.tau_max.is_finite() && m.omega_max.is_finite() && m.p_max.is_finite());
    }
}

// ------------------------------------------------------------------ dynamics

fn drop_and_settle(desc: &PhysicalBodyDesc, label: &str, ticks: usize) {
    let ticks_total = ticks;
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, drop_root(desc, 0.2));
    body.set_servos(false);
    let mut pen = Vec::new();
    let mut speed = Vec::new();
    for tick in 0..ticks_total {
        body.step_tick();
        assert!(body.is_finite(), "{label}: state is not finite at tick {tick}");
        pen.push(body.penetration_depth());
        speed.push(body.max_segment_speed());
    }
    let transient = pen[..90].iter().copied().fold(0.0, f32::max);
    let resting = pen[ticks_total - 60..].iter().copied().fold(0.0, f32::max);
    // The fastest segment at the end, split into its linear and angular parts.
    let fastest = (0..desc.segments.len()).max_by(|a, b| body.segment_linvel(*a).length().total_cmp(&body.segment_linvel(*b).length())).unwrap_or(0);
    let (lin, ang) = (body.segment_linvel(fastest), body.segment_angvel(fastest));
    let seg = &desc.segments[fastest];
    let in_contact = body.contacts().iter().any(|c| c.segment == fastest && c.impulse > 0.0);
    let joint = desc.joints.iter().position(|j| j.child == fastest);
    let angles = body.joint_angles();
    let joint_info = match joint {
        Some(ji) => {
            let j = &desc.joints[ji];
            let parent_mass = desc.segments[j.parent].mass;
            format!(
                "joint swing {:.1} deg of {:.1}, twist {:.1} deg of {:.1}; limit torque peak {:.4} N m; mass {:.4} kg vs parent `{}` {:.3} kg (ratio {:.4})",
                angles[ji].0.to_degrees(),
                j.swing.to_degrees(),
                angles[ji].1.to_degrees(),
                j.twist.to_degrees(),
                body.diagnostics().joint_limit_torque_peak[ji],
                seg.mass,
                desc.segments[j.parent].name,
                parent_mass,
                seg.mass / parent_mass
            )
        }
        None => "root segment".to_string(),
    };
    // Peak speed per half-second window over the last two seconds.
    let windows: Vec<f32> = speed[ticks_total - 120..].chunks(30).map(|w| w.iter().copied().fold(0.0, f32::max)).collect();
    let summary = format!(
        "{label}: penetration (mm) impact peak {:.2}, resting {:.2}; max segment speed (mm/s) every 15 ticks: {:?}; last-2s window peaks (mm/s) {:?}; fastest segment `{}` (mass {:.4} kg, ground contact {in_contact}, {joint_info}): linear {:.2} mm/s ({lin:?}), angular {:.3} rad/s ({ang:?})",
        transient * 1000.0,
        resting * 1000.0,
        speed.iter().step_by(15).map(|v| (v * 10000.0).round() / 10.0).collect::<Vec<_>>(),
        windows.iter().map(|v| (v * 10000.0).round() / 10.0).collect::<Vec<_>>(),
        seg.name,
        seg.mass,
        lin.length() * 1000.0,
        ang.length(),
    );
    let tails: Vec<String> = desc.segments.iter().filter(|s| s.name.contains("tail")).map(|s| format!("{} {:.4} kg", s.name, s.mass)).collect();
    let summary = format!("{summary}; tail segments: {tails:?}");
    println!("{summary}");
    assert!(resting <= 0.002, "resting penetration too deep. {summary}");
    assert!(transient <= 0.010, "impact penetration too deep. {summary}");
    assert!(*speed.last().unwrap_or(&0.0) < 0.01, "{label}: still moving at {:.4} m/s after {} s. {summary}", speed[ticks_total - 1], ticks_total / 60);
    // A genuine settle decays overall: the last half second's peak is below the peak two seconds
    // earlier, unless both are negligible. A late twitch of a light part (an ear coming off its
    // limit) is allowed; a steady jitter floor is not.
    let (first, last) = (windows[0], *windows.last().unwrap());
    assert!(last < first * 0.8 || last < 0.001, "{label}: speed is not decaying over the last 2 s. {summary}");
}

#[test]
#[ignore = "WG-4784: part-based dog light-part jitter"]
fn part_based_dog_drops_and_settles() {
    drop_and_settle(parts_dog_desc(), "tansy_parts", 300);
}

#[test]
fn serpent_drops_and_settles() {
    drop_and_settle(serpent_desc(), "serpent", 180);
}

fn wiggle(tick: u64, joint: usize) -> Quat {
    let a = 0.15 * ((tick as f32) * 0.07 + joint as f32).sin();
    Quat::from_rotation_x(a) * Quat::from_rotation_z(0.5 * a)
}

fn run(body: &mut PhysicalBody, ticks: u64) {
    for _ in 0..ticks {
        let t = body.tick();
        let targets: Vec<Quat> = (0..body.desc().joints.len()).map(|j| wiggle(t, j)).collect();
        body.set_targets(&targets).expect("targets");
        body.step_tick();
    }
}

fn hash_of(body: &PhysicalBody) -> u64 {
    let mut h = StateHasher::new();
    body.hash(&mut h);
    h.finish()
}

/// A chain of five blocks lying on the ground, articulated with limited spherical joints: a
/// small body for the engine-level determinism test.
fn chain_body() -> &'static PhysicalBodyDesc {
    static C: OnceLock<PhysicalBodyDesc> = OnceLock::new();
    C.get_or_init(|| {
        let mut mesh = SkinnedMesh { parts: vec!["m".into()], ..Default::default() };
        let mut bones = Vec::new();
        for i in 0..5u16 {
            cuboid(&mut mesh, Vec3::new(0.0, 0.3 * i as f32 + 0.15, 0.0), Vec3::new(0.08, 0.15, 0.08), i);
            bones.push(Bone {
                name: format!("link{i}"),
                parent: if i == 0 { None } else { Some(i - 1) },
                rest: Xf::from_t(if i == 0 { Vec3::ZERO } else { Vec3::new(0.0, 0.3, 0.0) }),
                length: 0.3,
                role: if i == 0 { BoneRole::Hips } else { BoneRole::Other },
                side: Side::Center,
                limit: JointLimit::deg(40.0, 30.0),
                part: "m".into(),
            });
        }
        let mut skel = Skeleton { bones, ..Default::default() };
        skel.refresh_rest_world();
        let opts = BuildOptions { cells_along_longest: 60, ..BuildOptions::default() };
        PhysicalBodyDesc::build_with(&skel, &mesh, &TissueInput::flesh(), &opts).expect("chain body")
    })
}

#[test]
fn runs_are_deterministic_and_snapshots_resume_exactly() {
    let desc = chain_body();
    assert_eq!(desc.segments.len(), 5, "the chain should have a segment per link");
    // Lie the chain along +X on the ground.
    let rot = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
    let lowest = desc.segments.iter().flat_map(|s| s.hull.iter().map(|p| (rot * s.rest.point(*p)).y)).fold(f32::INFINITY, f32::min);
    let root = Xf::new(Vec3::new(0.0, 0.05 - lowest, 0.0), rot);
    let make = || {
        let mut b = PhysicalBody::new(desc, &Terrain::Flat, root);
        b.set_servos(true);
        b
    };
    // Run A: 600 ticks straight.
    let mut a = make();
    run(&mut a, 600);
    let final_hash = hash_of(&a);

    // Run B: identical, with a snapshot taken at tick 300.
    let mut b = make();
    run(&mut b, 300);
    let snap = b.snapshot();
    assert!(!snap.is_empty(), "snapshot failed");
    let mid_hash = hash_of(&b);
    run(&mut b, 300);
    assert_eq!(final_hash, hash_of(&b), "two identical runs diverged");

    // Run C: a fresh body restored from the tick-300 snapshot.
    let mut c = make();
    c.restore(&snap).expect("restore");
    assert_eq!(hash_of(&c), mid_hash, "restored state differs from the snapshot");
    run(&mut c, 300);
    assert_eq!(hash_of(&c), final_hash, "restored run did not reproduce the tick-600 hash");
}

/// A single closed box of one bone whose long axis is the bone's +Y axis.
fn box_body(skin: SkinClass) -> PhysicalBodyDesc {
    let (hx, hy, hz) = (0.15f32, 0.5f32, 0.1f32);
    let corners: Vec<[f32; 3]> =
        (0..8).map(|i| [if i & 1 == 0 { -hx } else { hx }, if i & 2 == 0 { -hy } else { hy }, if i & 4 == 0 { -hz } else { hz }]).collect();
    let vertices: Vec<Vertex> = corners.iter().map(|p| Vertex { pos: *p, weights: [1.0, 0.0, 0.0, 0.0], ..Default::default() }).collect();
    // Faces as quads with outward counter-clockwise winding.
    let quads: [[u32; 4]; 6] = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
    let mut indices = Vec::new();
    for q in quads {
        indices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
    }
    let mesh = SkinnedMesh { vertices, indices, parts: vec!["box".into()], vertex_part: vec![0; 8], vertex_u: vec![0.0; 8] };
    let mut skel = Skeleton {
        bones: vec![Bone {
            name: "box".into(),
            parent: None,
            rest: Xf::IDENTITY,
            length: 1.0,
            role: BoneRole::Hips,
            side: Side::Center,
            limit: JointLimit::FREE,
            part: "box".into(),
        }],
        ..Default::default()
    };
    skel.refresh_rest_world();
    PhysicalBodyDesc::build(&skel, &mesh, &TissueInput::uniform(1000.0, skin)).expect("box body")
}

/// Speed left after pushing the box at 1 m/s along `axis` (a model-space direction) for 0.4 s.
fn pushed_speed(desc: &PhysicalBodyDesc, axis: Vec3) -> f32 {
    // Lay the box down so its +Y axis runs along world +Z and its thin side points up.
    let rot = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let mut lowest = f32::INFINITY;
    for p in &desc.segments[0].hull {
        lowest = lowest.min((rot * *p).y);
    }
    let root = Xf::new(Vec3::new(0.0, 0.0005 - lowest, 0.0), rot);
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, root);
    let dir = rot * axis;
    body.set_segment_velocity(0, dir, Vec3::ZERO);
    for _ in 0..24 {
        body.step_tick();
    }
    assert!(body.is_finite());
    body.segment_linvel(0).length()
}

#[test]
fn scales_resist_sideways_slides_more_than_forward_slides() {
    let desc = box_body(SkinClass::Scales);
    assert_eq!(desc.segments.len(), 1);
    let forward = pushed_speed(&desc, Vec3::Y);
    let sideways = pushed_speed(&desc, Vec3::X);
    assert!(forward < 1.0 && sideways < 1.0, "the box should slow down (forward {forward}, sideways {sideways})");
    assert!(sideways < forward - 0.05, "sideways {sideways:.3} m/s should be slower than forward {forward:.3} m/s");

    // An isotropic skin does not care about the direction.
    let fur = box_body(SkinClass::Fur);
    let (f, s) = (pushed_speed(&fur, Vec3::Y), pushed_speed(&fur, Vec3::X));
    assert!((f - s).abs() < 0.05, "fur should slide alike in both directions ({f:.3} vs {s:.3})");
}

#[test]
fn servos_holding_rest_stay_inside_the_muscle_limits() {
    let desc = parts_dog_desc();
    let mut body = PhysicalBody::new(desc, &Terrain::Flat, drop_root(desc, 0.01));
    body.set_servos(true);
    let mut any_torque = false;
    for tick in 0..120 {
        body.step_tick();
        assert!(body.is_finite(), "state is not finite at tick {tick}");
        let d = body.diagnostics();
        assert_eq!(d.servo_external_forces, 0, "servos must not apply external forces");
        assert_eq!(d.servo_torque_pairs as usize, desc.joints.len() * d.substeps as usize);
        assert!(d.servo_net_torque <= 1e-3, "servo torques must cancel (net {})", d.servo_net_torque);
        for (i, j) in desc.joints.iter().enumerate() {
            let m = j.muscle;
            assert!(d.joint_torque_peak[i] <= m.tau_max * 1.0001 + 1e-6, "joint `{}` torque {} exceeds tau_max {}", j.name, d.joint_torque_peak[i], m.tau_max);
            assert!(d.joint_power_peak[i] <= m.p_max * 1.001 + 1e-6, "joint `{}` power {} exceeds p_max {}", j.name, d.joint_power_peak[i], m.p_max);
            any_torque |= d.joint_torque_peak[i] > 0.0;
        }
    }
    assert!(any_torque, "holding the rest pose against gravity should take some torque");
}

/// A closed, subdivided cuboid (so interior voxels find surface vertices of the right bone).
fn cuboid(mesh: &mut SkinnedMesh, centre: Vec3, half: Vec3, bone: u16) {
    let div = |h: f32| ((2.0 * h / 0.08).ceil() as usize).max(1);
    // (axis u, axis v, axis n) for the six faces, normal sign.
    for (n_axis, sign) in [(0usize, 1.0f32), (0, -1.0), (1, 1.0), (1, -1.0), (2, 1.0), (2, -1.0)] {
        let (u_axis, v_axis) = ((n_axis + 1) % 3, (n_axis + 2) % 3);
        let (nu, nv) = (div(half[u_axis]), div(half[v_axis]));
        let base = mesh.vertices.len() as u32;
        for iu in 0..=nu {
            for iv in 0..=nv {
                let mut p = centre;
                p[n_axis] += sign * half[n_axis];
                p[u_axis] += (iu as f32 / nu as f32 * 2.0 - 1.0) * half[u_axis];
                p[v_axis] += (iv as f32 / nv as f32 * 2.0 - 1.0) * half[v_axis];
                mesh.vertices.push(Vertex { pos: p.to_array(), joints: [bone, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0], ..Default::default() });
                mesh.vertex_part.push(0);
                mesh.vertex_u.push(0.0);
            }
        }
        for iu in 0..nu {
            for iv in 0..nv {
                let at = |a: usize, b: usize| base + (a * (nv + 1) + b) as u32;
                // The winding is fixed up by the voxeliser from the signed volume only globally,
                // so order each face's triangles to face outwards.
                let (a, b, c, d) = (at(iu, iv), at(iu + 1, iv), at(iu + 1, iv + 1), at(iu, iv + 1));
                let cyclic = (u_axis, v_axis) == ((n_axis + 1) % 3, (n_axis + 2) % 3);
                let flip = (sign > 0.0) != cyclic;
                if flip {
                    mesh.indices.extend_from_slice(&[a, c, b, a, d, c]);
                } else {
                    mesh.indices.extend_from_slice(&[a, b, c, a, c, d]);
                }
            }
        }
    }
}

/// A light rod hanging off a heavy block against a swing limit: the joint's limit spring must
/// stay stable (finite) and the rod must come to rest at the limit.
#[test]
fn light_segment_against_a_limit_stays_stable_and_rests() {
    let mut mesh = SkinnedMesh { parts: vec!["m".into()], ..Default::default() };
    cuboid(&mut mesh, Vec3::ZERO, Vec3::splat(0.5), 0);
    cuboid(&mut mesh, Vec3::new(0.0, 1.1, 0.0), Vec3::new(0.04, 0.5, 0.04), 1);
    let bone = |name: &str, parent: Option<u16>, t: Vec3, role: BoneRole, limit: JointLimit| Bone {
        name: name.into(),
        parent,
        rest: Xf::from_t(t),
        length: 1.0,
        role,
        side: Side::Center,
        limit,
        part: "m".into(),
    };
    let mut skel = Skeleton {
        bones: vec![
            bone("block", None, Vec3::ZERO, BoneRole::Hips, JointLimit::FREE),
            bone("rod", Some(0), Vec3::new(0.0, 0.55, 0.0), BoneRole::Spine, JointLimit::deg(20.0, 20.0)),
        ],
        ..Default::default()
    };
    skel.refresh_rest_world();
    let opts = BuildOptions { cells_along_longest: 80, ..BuildOptions::default() };
    let desc = PhysicalBodyDesc::build_with(&skel, &mesh, &TissueInput::flesh(), &opts).expect("two-segment body");
    assert_eq!(desc.segments.len(), 2, "block and rod should be separate segments");
    let ratio = desc.segments[0].mass / desc.segments[1].mass;
    assert!(ratio > 20.0, "the block should be much heavier than the rod (ratio {ratio})");

    // Lay the rod out horizontally (+Y to +X) so gravity swings it down onto its limit.
    let rot = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
    let root = Xf::new(Vec3::new(0.0, 1.0, 0.0), rot);
    let mut body = PhysicalBody::new(&desc, &Terrain::Flat, root);
    for tick in 0..600 {
        body.step_tick();
        assert!(body.is_finite(), "state is not finite at tick {tick}");
    }
    let limit = desc.joints[0].swing;
    let angle = body.joint_angles()[0].0;
    assert!(angle <= limit + 0.05, "rod swung {angle:.3} rad past its {limit:.3} rad limit");
    assert!(angle >= limit - 0.15, "rod should hang on its limit ({angle:.3} vs {limit:.3} rad)");
    assert!(body.max_segment_speed() < 0.01, "rod is still moving at {:.4} m/s", body.max_segment_speed());
}

fn build_part_assets(file: &str) -> (Skeleton, SkinnedMesh, TissueInput) {
    let mut def = load_def(file);
    let mut timings = BTreeMap::new();
    let original = def.morphology.cell_size;
    def.morphology.cell_size = 0.01;
    let assets = thrum_sim::CreatureAssets::build(&def, &mut timings).or_else(|_| {
        def.morphology.cell_size = original;
        thrum_sim::CreatureAssets::build(&def, &mut timings)
    });
    let assets = assets.expect("build part-based creature");
    let tissue = TissueInput::for_creature(&def, &assets.mesh);
    (assets.skeleton, assets.mesh, tissue)
}

fn tansy_parts_assets() -> &'static (Skeleton, SkinnedMesh, TissueInput) {
    static C: OnceLock<(Skeleton, SkinnedMesh, TissueInput)> = OnceLock::new();
    C.get_or_init(|| build_part_assets("tansy_parts.json"))
}

fn quill_assets() -> &'static (Skeleton, SkinnedMesh, TissueInput) {
    static C: OnceLock<(Skeleton, SkinnedMesh, TissueInput)> = OnceLock::new();
    C.get_or_init(|| build_part_assets("quill.json"))
}

/// Articulation never depends on voxel resolution: every bone of a leg, arm, spine, neck or tail
/// chain has a segment of its own, at the coarse and at the default resolution.
#[test]
fn chain_bones_always_keep_their_own_segment() {
    use thrum_core::skeleton::ChainKind;
    let g = dog();
    let dog_tissue = generated_tissue(g, SkinClass::Fur);
    let (tp_skel, tp_mesh, tp_tissue) = tansy_parts_assets();
    let (q_skel, q_mesh, q_tissue) = quill_assets();
    let creatures: [(&str, &Skeleton, &SkinnedMesh, &TissueInput); 3] =
        [("generated dog", &g.skeleton, &g.mesh, &dog_tissue), ("tansy_parts", tp_skel, tp_mesh, tp_tissue), ("quill", q_skel, q_mesh, q_tissue)];
    for (label, skel, mesh, tissue) in creatures {
        for (res, opts) in [("coarse", coarse()), ("default", BuildOptions::default())] {
            let desc = PhysicalBodyDesc::build_with(skel, mesh, tissue, &opts).unwrap_or_else(|e| panic!("{label} ({res}): {e}"));
            let mut legs = 0;
            for chain in &skel.chains {
                if !matches!(chain.kind, ChainKind::Leg | ChainKind::Arm | ChainKind::Spine | ChainKind::Neck | ChainKind::Tail) {
                    continue;
                }
                if chain.kind == ChainKind::Leg {
                    legs += 1;
                }
                let mut segs: Vec<usize> = chain.bones.iter().map(|b| desc.bone_segment[*b as usize]).collect();
                segs.sort_unstable();
                segs.dedup();
                assert_eq!(segs.len(), chain.bones.len(), "{label} ({res}): chain `{}` has {} bones but {} segments", chain.id, chain.bones.len(), segs.len());
            }
            assert!(legs >= 2, "{label} ({res}): expected leg chains, found {legs}");
            assert!(desc.fallbacks.is_empty(), "{label} ({res}): capsule fallbacks were needed for {:?}", desc.fallbacks);
            for s in &desc.segments {
                assert!(s.mass > 0.0 && s.inertia_positive_definite() && s.hull.len() >= 4, "{label} ({res}): segment `{}` is degenerate", s.name);
            }
        }
    }
}

/// The muscle moment arm comes from the limb's real thickness at the joint: for every chain
/// joint of the generated dog, tansy_parts and Quill, the radius `r_m` is taken from is within a
/// factor of 3 of the smaller adjoining segment's median radius (a slab cut at the joint itself
/// once caught almost no voxels and made Quill's knees 15 times too thin).
#[test]
fn joint_radius_follows_the_limb_thickness() {
    let g = dog();
    let dog_tissue = generated_tissue(g, SkinClass::Fur);
    let (tp_skel, tp_mesh, tp_tissue) = tansy_parts_assets();
    let (q_skel, q_mesh, q_tissue) = quill_assets();
    let creatures: [(&str, &Skeleton, &SkinnedMesh, &TissueInput); 3] =
        [("generated dog", &g.skeleton, &g.mesh, &dog_tissue), ("tansy_parts", tp_skel, tp_mesh, tp_tissue), ("quill", q_skel, q_mesh, q_tissue)];
    for (label, skel, mesh, tissue) in creatures {
        let desc = PhysicalBodyDesc::build_with(skel, mesh, tissue, &coarse()).unwrap_or_else(|e| panic!("{label}: {e}"));
        let in_chain: Vec<bool> = {
            let mut v = vec![false; skel.bones.len()];
            for c in &skel.chains {
                for b in &c.bones {
                    v[*b as usize] = true;
                }
            }
            v
        };
        let mut report = String::new();
        let mut bad = Vec::new();
        for j in &desc.joints {
            if !in_chain[desc.segments[j.child].bone] {
                continue;
            }
            let neighbour = desc.segments[j.parent].median_section.min(desc.segments[j.child].median_section);
            let r_n = (neighbour / std::f32::consts::PI).sqrt();
            let ratio = j.muscle.radius / r_n.max(1e-9);
            report.push_str(&format!(
                "\n  {:<28} radius {:.4} m, smaller neighbour median radius {:.4} m (ratio {ratio:.2}), moment arm {:.4} m, tau_max {:.3} N m",
                j.name, j.muscle.radius, r_n, j.muscle.moment_arm, j.muscle.tau_max
            ));
            if !(1.0 / 3.0..=3.0).contains(&ratio) || (j.muscle.moment_arm - thrum_physics::desc::MOMENT_ARM_FRACTION * j.muscle.radius).abs() > 1e-6 {
                bad.push(j.name.clone());
            }
        }
        println!("{label}:{report}");
        assert!(bad.is_empty(), "{label}: joints {bad:?} take their moment arm from a radius unlike the limb's{report}");
    }
}
