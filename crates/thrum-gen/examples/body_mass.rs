//! Diagnose a generated creature's physical body: which tissue path the body description takes,
//! the material zones and tissues of the mesh, and the mass and centre of mass per segment.
//!
//! `cargo run -p thrum-gen --example body_mass -- creatures/tansy.json`
use std::collections::BTreeMap;
use std::path::Path;
use thrum_core::def::CreatureDef;
use thrum_gen::{CreatureDocument, GenSpec, Generator};

fn main() {
    let path = std::env::args().nth(1).expect("usage: body_mass <creature.json>");
    let root = Path::new(".");
    let def: CreatureDef = serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
    let g = def.generator.clone().expect("a generated creature");
    let mut value = serde_json::to_value(&g).expect("generator");
    if let Some(obj) = value.as_object_mut() {
        obj.retain(|k, v| k != "document" && !v.is_null());
    }
    let mut spec: GenSpec = serde_json::from_value(value).expect("spec");
    if let Some(doc) = &g.document {
        spec.document = Some(Box::new(serde_json::from_str::<CreatureDocument>(&std::fs::read_to_string(root.join(doc)).expect("doc")).expect("parse doc")));
    }
    let made = Generator::new(root.to_path_buf()).generate(&spec).expect("generate");
    let bridged = thrum_gen_bridge::bridge(&made.graph, &made.mesh, &made.rig).expect("bridge");
    println!("mesh vertices {} tissue entries {} bridged vertices {}", made.mesh.positions.len(), made.mesh.tissue.len(), bridged.mesh.vertices.len());
    println!("tissue path: {}", if made.mesh.tissue.len() == bridged.mesh.vertices.len() { "from_generated" } else { "flesh() fallback" });
    println!("zones: {:?}", made.mesh.zone_names);
    let mut per_zone: BTreeMap<String, usize> = BTreeMap::new();
    for z in &made.mesh.zones {
        *per_zone.entry(made.mesh.zone_names.get(*z as usize).cloned().unwrap_or_default()).or_default() += 1;
    }
    println!("vertices per zone: {per_zone:?}");
    let mut per_tissue: BTreeMap<u8, usize> = BTreeMap::new();
    for t in &made.mesh.tissue {
        *per_tissue.entry(*t).or_default() += 1;
    }
    println!("vertices per tissue index: {per_tissue:?}");
    if let Some(d) = &made.physics {
        let total: f32 = d.segments.iter().map(|s| s.mass).sum();
        println!("total {total:.2} kg, cell {:.4} m, bounds {:?} .. {:?}", d.cell, d.bounds_lo, d.bounds_hi);
        for s in &d.segments {
            println!("  {:28} {:6.2} kg {:8.5} m3 density {:6.0} com {:?}", s.name, s.mass, s.volume, s.mass / s.volume.max(1e-9), s.rest.point(s.com));
        }
    }
}
