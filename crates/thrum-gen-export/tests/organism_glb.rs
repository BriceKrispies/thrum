mod common;

use common::*;
use gltf::accessor::{DataType, Dimensions, Iter};
use serde_json::{json, Value};
use thrum_gen_core::{MeshPart, TextureImage, Tissue};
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

fn normal_map() -> TextureImage {
    TextureImage { width: 4, height: 4, rgba: (0..4 * 4 * 4).map(|i| ((i * 29 + 7) % 256) as u8).collect() }
}

/// The tube fixture with tissue, zones, two parts and a normal map.
fn organism() -> Fixture {
    let mut fx = fixture();
    let n = fx.mesh.positions.len();
    fx.mesh.tissue = (0..n).map(|v| Tissue::ALL[v % Tissue::ALL.len()].index()).collect();
    fx.mesh.zones = (0..n).map(|v| (v % 3) as u16).collect();
    fx.mesh.zone_names = vec!["back".into(), "belly".into(), "face".into()];
    // The first two rings are the surface; the caps (indices 48..72) are parts.
    fx.mesh.parts = vec![
        MeshPart { name: "tube:cap.low".into(), bone: "root".into(), first_vertex: 12, vertex_count: 1, first_index: 48, index_count: 12 },
        MeshPart { name: "tube:cap.high".into(), bone: "spine/1".into(), first_vertex: 13, vertex_count: 1, first_index: 60, index_count: 12 },
    ];
    fx.textures.normal = normal_map();
    fx
}

#[test]
fn organism_mesh_round_trips_through_the_independent_loader_and_the_importer() {
    let fx = organism();
    let glb = write(&fx);

    let report = validate_glb(&glb);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let g = gltf::Gltf::from_slice(&glb).expect("the gltf crate accepts the file");
    let blob = g.blob.clone().expect("GLB has a BIN chunk");
    let doc = &g.document;

    // normal texture present and decodable
    let material = doc.materials().next().unwrap();
    let normal = material.normal_texture().expect("normalTexture is set");
    match normal.texture().source().source() {
        gltf::image::Source::View { view, mime_type } => {
            assert_eq!(mime_type, "image/png");
            let bytes = &blob[view.offset()..view.offset() + view.length()];
            assert_eq!(decode_png(bytes).unwrap(), fx.textures.normal);
        }
        gltf::image::Source::Uri { .. } => panic!("the normal map must be embedded"),
    }

    // custom attributes are readable accessors
    let (json, _) = split(&glb);
    let attr = |name: &str| doc.accessors().nth(json["meshes"][0]["primitives"][0]["attributes"][name].as_u64().expect(name) as usize).unwrap();
    let tissue = attr("_TISSUE");
    assert_eq!((tissue.data_type(), tissue.dimensions(), tissue.count()), (DataType::U8, Dimensions::Scalar, fx.mesh.positions.len()));
    let got: Vec<u8> = Iter::<u8>::new(tissue, |_| Some(&blob[..])).unwrap().collect();
    assert_eq!(got, fx.mesh.tissue);
    let zone = attr("_ZONE");
    assert_eq!((zone.data_type(), zone.dimensions()), (DataType::U16, Dimensions::Scalar));
    let got: Vec<u16> = Iter::<u16>::new(zone, |_| Some(&blob[..])).unwrap().collect();
    assert_eq!(got, fx.mesh.zones);

    // the mesh stays one primitive; parts are index ranges described in the extras
    assert_eq!(doc.meshes().count(), 1);
    assert_eq!(doc.meshes().next().unwrap().primitives().count(), 1);
    let want_parts: Vec<Value> =
        fx.mesh.parts.iter().map(|p| json!({ "name": p.name, "bone": p.bone, "first_index": p.first_index, "index_count": p.index_count })).collect();
    assert_eq!(json["meshes"][0]["extras"]["ontogen"]["parts"], Value::Array(want_parts));
    assert_eq!(json["meshes"][0]["extras"]["ontogen"]["zones"], json!(["back", "belly", "face"]));

    // import: normal map back, geometry identical, custom attributes ignored
    let imported = import_glb(&glb).unwrap();
    let tex = imported.textures.as_ref().unwrap();
    assert_eq!(tex.normal, fx.textures.normal);
    assert_eq!(tex.base_color, fx.textures.base_color);
    let m = &imported.meshes[0];
    assert_eq!(m.positions, fx.mesh.positions);
    assert_eq!(m.normals, fx.mesh.normals);
    assert_eq!(m.tangents, fx.mesh.tangents);
    assert_eq!(m.uvs, fx.mesh.uvs);
    assert_eq!(m.indices, fx.mesh.indices);
    assert_eq!(m.joints, fx.mesh.joints);
    assert_eq!(m.weights, fx.mesh.weights);
}
