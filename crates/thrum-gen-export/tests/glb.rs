mod common;

use common::*;
use gltf::animation::util::ReadOutputs;
use serde_json::{json, Value};
use thrum_gen_export::*;

fn write(fx: &Fixture) -> Vec<u8> {
    write_glb(&GlbInput {
        name: "tube",
        mesh: &fx.mesh,
        rig: &fx.rig,
        clips: &fx.clips,
        textures: &fx.textures,
        material: &fx.material,
        extras: fx.extras.clone(),
    })
    .unwrap()
}

fn close(a: &[f32], b: &[f32], tol: f32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
}

#[test]
fn independent_gltf_loader_reads_back_the_input() {
    let fx = fixture();
    let glb = write(&fx);
    let g = gltf::Gltf::from_slice(&glb).expect("the gltf crate accepts the file");
    let blob = g.blob.clone().expect("GLB has a BIN chunk");
    let doc = &g.document;

    assert_eq!(doc.meshes().count(), 1);
    let mesh = doc.meshes().next().unwrap();
    assert_eq!(mesh.primitives().count(), 1);
    let prim = mesh.primitives().next().unwrap();
    let r = prim.reader(|_| Some(&blob[..]));
    assert_eq!(r.read_positions().unwrap().collect::<Vec<_>>(), fx.mesh.positions);
    assert_eq!(r.read_normals().unwrap().collect::<Vec<_>>(), fx.mesh.normals);
    assert_eq!(r.read_tangents().unwrap().collect::<Vec<_>>(), fx.mesh.tangents);
    assert_eq!(r.read_tex_coords(0).unwrap().into_f32().collect::<Vec<_>>(), fx.mesh.uvs);
    assert_eq!(r.read_joints(0).unwrap().into_u16().collect::<Vec<_>>(), fx.mesh.joints);
    assert_eq!(r.read_weights(0).unwrap().into_f32().collect::<Vec<_>>(), fx.mesh.weights);
    assert_eq!(r.read_indices().unwrap().into_u32().collect::<Vec<_>>(), fx.mesh.indices);

    // skin and hierarchy
    assert_eq!(doc.skins().count(), 1);
    let skin = doc.skins().next().unwrap();
    let joints: Vec<_> = skin.joints().collect();
    assert_eq!(joints.len(), fx.rig.bones.len());
    let ibm: Vec<Vec<f32>> = skin.reader(|_| Some(&blob[..])).read_inverse_bind_matrices().unwrap().map(|m| m.iter().flatten().copied().collect()).collect();
    for (i, bone) in fx.rig.bones.iter().enumerate() {
        assert_eq!(joints[i].name(), Some(bone.id.replace('/', "_").as_str()));
        assert_eq!(ibm[i], bone.inverse_bind.to_vec());
        if let Some(p) = bone.parent {
            assert!(joints[p as usize].children().any(|c| c.index() == joints[i].index()));
        }
    }

    // animations
    let anims: Vec<_> = doc.animations().collect();
    assert_eq!(anims.iter().map(|a| a.name().unwrap().to_string()).collect::<Vec<_>>(), ["wave", "still"]);
    let wave = &anims[0];
    let channels: Vec<_> = wave.channels().collect();
    assert_eq!(channels.len(), 1);
    let ch = &channels[0];
    assert_eq!(ch.target().node().index(), joints[1].index());
    assert_eq!(ch.target().property(), gltf::animation::Property::Rotation);
    let cr = ch.reader(|_| Some(&blob[..]));
    let times: Vec<f32> = cr.read_inputs().unwrap().collect();
    assert_eq!(times, (0..10).map(|f| f as f32 / 30.0).collect::<Vec<_>>());
    let ReadOutputs::Rotations(rot) = cr.read_outputs().unwrap() else { panic!("rotation output expected") };
    let rot: Vec<[f32; 4]> = rot.into_f32().collect();
    assert_eq!(rot.len(), 10);
    assert!(!close(&rot[0], &rot[9], 1e-3), "first and last key must differ");
    for (f, q) in rot.iter().enumerate() {
        assert!(close(q, &fx.clips[0].frames[f].locals[1].rotation, 1e-6), "key {f}");
    }

    // material and embedded textures
    let pbr = prim.material().pbr_metallic_roughness();
    for (info, expected) in
        [(pbr.base_color_texture().unwrap(), &fx.textures.base_color), (pbr.metallic_roughness_texture().unwrap(), &fx.textures.metallic_roughness)]
    {
        let gltf::image::Source::View { view, mime_type } = info.texture().source().source() else { panic!("embedded image expected") };
        assert_eq!(mime_type, "image/png");
        let bytes = &blob[view.offset()..view.offset() + view.length()];
        assert_eq!(&decode_png(bytes).unwrap(), expected);
    }

    // stable metadata
    let (json, _) = split(&glb);
    assert_eq!(json["asset"]["extras"]["ontogen"], fx.extras);
    assert_eq!(json["scenes"][0]["extras"]["ontogen"], fx.extras);
    assert!(json["asset"]["generator"].as_str().unwrap().starts_with("thrum-gen-export "));
    assert_eq!(json["nodes"][0]["name"], "tube");
    assert_eq!(json["nodes"][2]["extras"]["ontogen"]["bone"], "spine/0");
    assert_eq!(json["nodes"][2]["extras"]["ontogen"]["role"], "spine");
    assert_eq!(json["materials"][0]["name"], "tube-material");
}

#[test]
fn write_glb_is_deterministic() {
    let fx = fixture();
    assert_eq!(write(&fx), write(&fx));
}

#[test]
fn validate_glb_reports_the_specific_code_for_each_corruption() {
    let fx = fixture();
    let glb = write(&fx);
    let (json, bin) = split(&glb);
    let attr = |name: &str| json["meshes"][0]["primitives"][0]["attributes"][name].as_u64().unwrap() as usize;

    let mut cases: Vec<(&str, &str, Vec<u8>)> = Vec::new();
    cases.push(("truncated file", "glb.header", glb[..glb.len() - 10].to_vec()));

    let mut bad_magic = glb.clone();
    bad_magic[0] = b'X';
    cases.push(("wrong magic", "glb.header", bad_magic));

    let mut long_chunk = glb.clone();
    long_chunk[12..16].copy_from_slice(&(glb.len() as u32).to_le_bytes());
    cases.push(("JSON chunk length past the end", "glb.chunk", long_chunk));

    let mut j = json.clone();
    let index_acc = j["meshes"][0]["primitives"][0]["indices"].as_u64().unwrap() as usize;
    j["accessors"][index_acc]["count"] = json!(1_000_000);
    cases.push(("index accessor past the buffer", "glb.accessor_bounds", container(&j, &bin)));

    let mut b = bin.clone();
    let off = accessor_offset(&json, attr("WEIGHTS_0"));
    for k in 0..4 {
        b[off + k * 4..off + k * 4 + 4].copy_from_slice(&0.5f32.to_le_bytes());
    }
    cases.push(("weights not normalised", "glb.skin_weights", container(&json, &b)));

    let mut b = bin.clone();
    let off = accessor_offset(&json, attr("JOINTS_0"));
    b[off..off + 2].copy_from_slice(&99u16.to_le_bytes());
    cases.push(("joint index out of range", "glb.joint_range", container(&json, &b)));

    let mut b = bin.clone();
    let time_acc = json["animations"][0]["samplers"][0]["input"].as_u64().unwrap() as usize;
    let off = accessor_offset(&json, time_acc);
    b[off + 4..off + 8].copy_from_slice(&0.0f32.to_le_bytes());
    cases.push(("animation input not increasing", "glb.animation", container(&json, &b)));

    let mut j = json.clone();
    j["nodes"][1]["children"] = json!([2, 0]);
    cases.push(("node cycle", "glb.node_graph", container(&j, &bin)));

    for (label, code, bytes) in cases {
        let report = validate_glb(&bytes);
        assert!(!report.valid, "{label}: should be invalid");
        assert!(report.errors.iter().any(|d| d.code == code), "{label}: expected {code}, got {:?}", report.errors);
    }
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Triangle with `JOINTS_0/WEIGHTS_0` and `JOINTS_1/WEIGHTS_1`, bound to nothing.
fn two_set_json_and_bin(w1: [f32; 4]) -> (Value, Vec<u8>) {
    let mut bin = f32_bytes(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    bin.extend([0u8, 1, 0, 0].repeat(3));
    bin.extend(f32_bytes(&[0.5, 0.0, 0.0, 0.0].repeat(3)));
    bin.extend([0u8, 1, 0, 0].repeat(3));
    bin.extend(f32_bytes(&w1.repeat(3)));
    let acc = |view: usize, ct: u32| json!({ "bufferView": view, "componentType": ct, "count": 3, "type": "VEC4" });
    let doc = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "tri", "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": {
            "POSITION": 0, "JOINTS_0": 1, "WEIGHTS_0": 2, "JOINTS_1": 3, "WEIGHTS_1": 4 } }] }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
            acc(1, 5121), acc(2, 5126), acc(3, 5121), acc(4, 5126),
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": 12 },
            { "buffer": 0, "byteOffset": 48, "byteLength": 48 },
            { "buffer": 0, "byteOffset": 96, "byteLength": 12 },
            { "buffer": 0, "byteOffset": 108, "byteLength": 48 },
        ],
        "buffers": [{ "byteLength": 156 }],
    });
    (doc, bin)
}

#[test]
fn weights_must_sum_to_one_across_all_weight_sets_together() {
    let (doc, bin) = two_set_json_and_bin([0.5, 0.0, 0.0, 0.0]);
    let report = validate_glb(&container(&doc, &bin));
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let (doc, bin) = two_set_json_and_bin([0.25, 0.0, 0.0, 0.0]);
    let report = validate_glb(&container(&doc, &bin));
    assert!(report.errors.iter().any(|d| d.code == "glb.skin_weights"), "{:?}", report.errors);
}
