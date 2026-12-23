//! Where the time goes when a creature is made anew: `RAYON_NUM_THREADS=1 cargo run --release -p thrum-sim --example grow_cost`
use std::collections::BTreeMap;
fn main() {
    for file in ["creatures/quill.json", "creatures/tansy_parts.json"] {
        for cell in [0.005f32, 0.007] {
            let mut def: thrum_core::def::CreatureDef = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
            def.morphology.cell_size = cell;
            let mut best: BTreeMap<String, f32> = BTreeMap::new();
            let mut hash = 0u64;
            for _ in 0..5 {
                let mut t = BTreeMap::new();
                match thrum_sim::CreatureAssets::build(&def, &mut t) {
                    Ok(a) => {
                        let bytes: Vec<u32> = a
                            .mesh
                            .vertices
                            .iter()
                            .flat_map(|v| v.pos.iter().chain(&v.normal).chain(&v.weights).map(|x| x.to_bits()))
                            .chain(a.mesh.indices.iter().copied())
                            .collect();
                        hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
                        t.insert("vertices".into(), a.mesh.vertices.len() as f32);
                        t.insert("field".into(), a.stats.field_ms);
                        t.insert("mesh".into(), a.stats.mesh_ms);
                    }
                    Err(e) => println!("{file} at {cell}: {:?}", e.errors),
                }
                for (k, v) in t {
                    let b = best.entry(k).or_insert(v);
                    *b = b.min(v);
                }
            }
            println!("{file} {cell}: shape {hash:016x} {best:.1?}");
        }
    }
}
