use serde_json::{json, Value};
use thrum_core::glam::{Quat, Vec3};
use thrum_core::math::Xf;
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_core::skeleton::{Bone, BoneRole, Chain, ChainKind, JointLimit, Pose, Side, Skeleton};
use thrum_core::FORMAT_VERSION;
use thrum_gltf::*;

const RINGS: usize = 20;
const SEGS: usize = 10;

fn skeleton() -> Skeleton {
    let mk = |name: &str, parent: Option<u16>, t: Vec3, r: Quat, role: BoneRole| Bone {
        name: name.into(),
        parent,
        rest: Xf::new(t, r),
        length: 0.25,
        role,
        side: Side::Center,
        limit: JointLimit::deg(40.0, 20.0),
        part: "body".into(),
    };
    let mut s = Skeleton {
        bones: vec![
            mk("root", None, Vec3::new(0.0, 0.05, 0.0), Quat::from_rotation_x(0.1), BoneRole::Root),
            mk("a", Some(0), Vec3::new(0.0, 0.25, 0.0), Quat::from_rotation_z(0.2), BoneRole::Spine),
            mk("b", Some(1), Vec3::new(0.0, 0.25, 0.0), Quat::from_rotation_x(-0.3) * Quat::from_rotation_z(0.1), BoneRole::Tail),
            mk("c", Some(2), Vec3::new(0.0, 0.25, 0.0), Quat::from_rotation_y(0.4), BoneRole::Tail),
        ],
        chains: vec![Chain {
            id: "tail".into(),
            kind: ChainKind::Tail,
            side: Side::Center,
            bones: vec![2, 3],
            contact: Vec3::ZERO,
            end_radius: 0.0,
            bend: 1.0,
        }],
        ..Skeleton::default()
    };
    s.refresh_rest_world();
    s
}

fn mesh() -> SkinnedMesh {
    let mut m = SkinnedMesh { parts: vec!["body".into(), "tip".into()], ..SkinnedMesh::default() };
    for r in 0..RINGS {
        let y = r as f32 / (RINGS - 1) as f32;
        let radius = 0.1 * (std::f32::consts::PI * y).sin().max(0.1);
        for s in 0..SEGS {
            let a = s as f32 / SEGS as f32 * std::f32::consts::TAU;
            let (sa, ca) = a.sin_cos();
            // blend adjacent bones along the tube
            let f = y * 3.0;
            let lo = (f.floor() as usize).min(2);
            let t = f - lo as f32;
            m.vertices.push(Vertex {
                pos: [radius * ca, y, radius * sa],
                normal: [ca, 0.0, sa],
                color: [y, 0.5, 1.0 - y, 0.6],
                weights: [1.0 - t, t, 0.0, 0.0],
                aux: [0.0; 4],
                joints: [lo as u16, lo as u16 + 1, 0, 0],
                kind: u32::from(s == 0),
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
            m.vertex_part.push(u16::from(r > RINGS * 3 / 4));
            m.vertex_u.push(y);
        }
    }
    for r in 0..RINGS - 1 {
        for s in 0..SEGS {
            let a = (r * SEGS + s) as u32;
            let b = (r * SEGS + (s + 1) % SEGS) as u32;
            let c = a + SEGS as u32;
            let d = b + SEGS as u32;
            m.indices.extend_from_slice(&[a, b, c, b, d, c]);
        }
    }
    m
}

fn clip(skel: &Skeleton) -> Clip {
    let poses = (0..30)
        .map(|f| {
            let t = f as f32 / 29.0;
            let mut local: Vec<Xf> = skel.bones.iter().map(|b| b.rest).collect();
            local[0].t += Vec3::new(0.0, 0.0, 0.3 * t);
            local[1].r = skel.bones[1].rest.r * Quat::from_rotation_x(0.5 * (t * std::f32::consts::TAU).sin());
            local[2].r = skel.bones[2].rest.r * Quat::from_rotation_z(0.7 * (t * std::f32::consts::PI).sin());
            Pose { local }
        })
        .collect();
    Clip { name: "wave".into(), dt: 1.0 / 30.0, poses }
}

fn morph(m: &SkinnedMesh) -> MorphTarget {
    MorphTarget { name: "puff".into(), position_deltas: m.vertices.iter().map(|v| [v.normal[0] * 0.02, 0.0, v.normal[2] * 0.02]).collect() }
}

struct Fixture {
    mesh: SkinnedMesh,
    skel: Skeleton,
    clips: Vec<Clip>,
    morphs: Vec<MorphTarget>,
}

fn fixture() -> Fixture {
    let mesh = mesh();
    let skel = skeleton();
    let clips = vec![clip(&skel)];
    let morphs = vec![morph(&mesh)];
    Fixture { mesh, skel, clips, morphs }
}

fn input(f: &Fixture) -> ExportInput<'_> {
    ExportInput { name: "tube", asset_id: "thrum:test:1", mesh: &f.mesh, skeleton: &f.skel, clips: &f.clips, morphs: &f.morphs, extras: json!({"seed": 7}) }
}

fn u32_at(b: &[u8], o: usize) -> usize {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
}

#[test]
fn glb_container_is_well_formed() {
    let f = fixture();
    let glb = export_glb(&input(&f)).unwrap();
    assert_eq!(&glb[0..4], b"glTF");
    assert_eq!(u32_at(&glb, 4), 2);
    assert_eq!(u32_at(&glb, 8), glb.len());
    let jl = u32_at(&glb, 12);
    assert_eq!(jl % 4, 0);
    assert_eq!(&glb[16..20], b"JSON");
    let bl_off = 20 + jl;
    let bl = u32_at(&glb, bl_off);
    assert_eq!(bl % 4, 0);
    assert_eq!(&glb[bl_off + 4..bl_off + 8], b"BIN\0");
    assert_eq!(bl_off + 8 + bl, glb.len());
    let json: Value = serde_json::from_slice(&glb[20..20 + jl]).unwrap();
    let pos = json["meshes"][0]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize;
    let acc = &json["accessors"][pos];
    assert_eq!(acc["min"].as_array().unwrap().len(), 3);
    assert_eq!(acc["max"].as_array().unwrap().len(), 3);
    for v in json["bufferViews"].as_array().unwrap() {
        assert_eq!(v["byteOffset"].as_u64().unwrap() % 4, 0);
    }
    assert_eq!(json["asset"]["generator"], "Thrum");
    assert_eq!(json["materials"][0]["name"], "thrum_surface");
    assert_eq!(json["meshes"][0]["extras"]["targetNames"][0], "puff");
}

#[test]
fn round_trip_is_within_tolerance() {
    let f = fixture();
    let glb = export_glb(&input(&f)).unwrap();
    let imp = import_glb(&glb).unwrap();
    let rep = compare(&f.mesh, &f.skel, &f.clips, &imp, &Tolerance::default());
    assert!(rep.ok, "{rep:#?}");
    assert!(rep.bones_extra.is_empty());

    let isk = imp.skeleton.as_ref().unwrap();
    let names: Vec<_> = isk.bones.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["root", "a", "b", "c"]);
    for (a, b) in f.skel.bones.iter().zip(&isk.bones) {
        assert_eq!(a.parent, b.parent);
        assert_eq!(a.role, b.role);
    }
    assert_eq!(imp.clips.len(), 1);
    assert_eq!(imp.clips[0].name, "wave");
    assert_eq!(imp.clips[0].poses.len(), 30);
    assert_eq!(imp.morphs.len(), 1);
    assert_eq!(imp.morphs[0].name, "puff");
    assert_eq!(imp.morphs[0].position_deltas.len(), f.mesh.vertices.len());
    assert_eq!(imp.asset_id.as_deref(), Some("thrum:test:1"));
    assert_eq!(imp.name, "tube");
    assert_eq!(imp.extras["seed"], 7);
    assert_eq!(imp.mesh.parts, f.mesh.parts);
    assert_eq!(imp.mesh.vertex_part, f.mesh.vertex_part);
    assert_eq!(imp.report.vertices, f.mesh.vertices.len());
    assert_eq!(imp.report.triangles, f.mesh.triangle_count());
    assert_eq!(imp.report.bones, 4);
    assert_eq!(imp.report.clips, 1);
    assert_eq!(imp.report.morph_targets, 1);
    assert_eq!(imp.mesh.vertices[0].kind, f.mesh.vertices[0].kind);
    assert!((imp.mesh.vertices[5].color[3] - 0.6).abs() < 1e-5);
}

#[test]
fn export_is_deterministic() {
    let f = fixture();
    assert_eq!(export_glb(&input(&f)).unwrap(), export_glb(&input(&f)).unwrap());
}

#[test]
fn sidecar_round_trips_and_restores_rig_metadata() {
    let f = fixture();
    let inp = input(&f);
    let sc = sidecar_for(&inp, "tube.glb", None);
    assert_eq!(sc.format_version, FORMAT_VERSION);
    assert!(sc.not_in_glb.iter().any(|s| s.contains("joint limits")));
    assert_eq!(sc.clips[0].frames, 30);

    let dir = std::env::temp_dir().join(format!("thrum-gltf-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tube.thrum.json");
    write_sidecar(&path, &sc).unwrap();
    assert_eq!(read_sidecar(&path).unwrap(), sc);

    let mut newer = serde_json::to_value(&sc).unwrap();
    newer["format_version"] = json!(999);
    let bad = dir.join("newer.thrum.json");
    std::fs::write(&bad, serde_json::to_string(&newer).unwrap()).unwrap();
    assert!(matches!(read_sidecar(&bad), Err(GltfError::Version { found: 999, .. })));
    std::fs::remove_dir_all(&dir).ok();

    let mut imp = import_glb(&export_glb(&inp).unwrap()).unwrap();
    let unmatched = apply_sidecar(&mut imp, &sc);
    assert!(unmatched.is_empty());
    let sk = imp.skeleton.as_ref().unwrap();
    assert_eq!(sk.bones[3].role, BoneRole::Tail);
    assert_eq!(sk.bones[0].role, BoneRole::Root);
    assert_eq!(sk.chains.len(), 1);
    assert_eq!(sk.chains[0].bones, vec![2, 3]);
}

#[test]
fn imported_weights_are_normalised() {
    let f = fixture();
    let imp = import_glb(&export_glb(&input(&f)).unwrap()).unwrap();
    for v in &imp.mesh.vertices {
        let s: f32 = v.weights.iter().sum();
        assert!((s - 1.0).abs() < 1e-4, "weights sum to {s}");
    }
}

/// Assemble a GLB by hand from JSON and a BIN payload.
fn glb(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut j = serde_json::to_vec(json).unwrap();
    while !j.len().is_multiple_of(4) {
        j.push(b' ');
    }
    let mut b = bin.to_vec();
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
    let total = 12 + 8 + j.len() + 8 + b.len();
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&j);
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&b);
    out
}

#[test]
fn unsupported_features_are_reported_not_dropped() {
    let mut bin = Vec::new();
    for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    let doc = json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [{"mesh": 0, "name": "points"}, {"camera": 0, "name": "cam"}],
        "cameras": [{"type": "perspective", "perspective": {"yfov": 1.0, "znear": 0.1}}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "mode": 0}]}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0]}],
        "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 36}],
        "buffers": [{"byteLength": 36}],
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensionsRequired": ["KHR_made_up"],
        "extensions": {"KHR_lights_punctual": {"lights": [{"type": "point"}]}},
    });
    let imp = import_glb(&glb(&doc, &bin)).unwrap();
    let find = |code: &str| imp.report.issues.iter().find(|i| i.code == code);
    for code in ["camera", "primitive.mode", "light", "extension.required"] {
        let i = find(code).unwrap_or_else(|| panic!("missing issue {code}: {:?}", imp.report.issues));
        assert_eq!(i.severity, Severity::Unsupported);
    }
    assert!(imp.skeleton.is_none());
    assert_eq!(imp.report.vertices, 0);
}
