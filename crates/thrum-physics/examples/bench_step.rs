//! Times `PhysicalBody::step_tick` for a creature with servos holding rest.
#[allow(unused_imports)]
use std::collections::BTreeMap;
use std::path::Path;
#[allow(unused_imports)]
use std::path::PathBuf;
use thrum_core::def::CreatureDef;
use thrum_core::math::Xf;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::{ChainKind, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_gen::{CreatureDocument, GenSpec, Generator, MeshQuality};
use thrum_physics::{PhysicalBody, PhysicalBodyDesc, SkinClass, TissueInput};
#[allow(dead_code)]
fn usage() -> ! {
    eprintln!("usage: learn <creature.json> <flip|stand|reach=<segment>@x,y,z> [--budget N] [--seed S] [--keyframes K] [--duration T]");
    std::process::exit(2)
}
fn build(path: &Path, root: &Path) -> Result<(CreatureDef, PhysicalBodyDesc, Skeleton), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let def: CreatureDef = serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
    let (skeleton, mesh, tissue): (Skeleton, SkinnedMesh, TissueInput) = if let Some(g) = def.generator.clone() {
        let mut value = serde_json::to_value(&g).map_err(|e| e.to_string())?;
        if let Some(obj) = value.as_object_mut() {
            obj.retain(|k, v| k != "document" && !v.is_null());
        }
        let mut spec: GenSpec = serde_json::from_value(value).map_err(|e| e.to_string())?;
        if let Some(doc) = &g.document {
            let text = std::fs::read_to_string(root.join(doc)).map_err(|e| format!("cannot read document {doc}: {e}"))?;
            spec.document = Some(Box::new(serde_json::from_str::<CreatureDocument>(&text).map_err(|e| e.to_string())?));
        }
        spec.quality = MeshQuality::Low;
        spec.texture_size = 16;
        let made = Generator::new(root.to_path_buf()).generate(&spec).map_err(|e| format!("generate: {e}"))?;
        let bridged = thrum_gen_bridge::bridge(&made.graph, &made.mesh, &made.rig).map_err(|e| format!("bridge: {e}"))?;
        // A legless body is scaled; anything with legs is furred.
        let skin = if bridged.skeleton.chains_of(ChainKind::Leg).next().is_none() { SkinClass::Scales } else { SkinClass::Fur };
        let tissue = if made.mesh.tissue.len() == bridged.mesh.vertices.len() {
            TissueInput::from_generated(&made.mesh.tissue, &made.mesh.zones, &made.mesh.zone_names, skin)
        } else {
            TissueInput::uniform(1000.0, skin)
        };
        (bridged.skeleton, bridged.mesh, tissue)
    } else {
        let mut timings = BTreeMap::new();
        let assets = thrum_sim::CreatureAssets::build(&def, &mut timings).map_err(|e| format!("build: {e:?}"))?;
        let tissue = TissueInput::for_creature(&def, &assets.mesh);
        (assets.skeleton, assets.mesh, tissue)
    };
    let desc = PhysicalBodyDesc::build(&skeleton, &mesh, &tissue)?;
    Ok((def, desc, skeleton))
}
fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "creatures/serpent.json".into());
    let (_, desc, _) = build(Path::new(&path), Path::new(".")).expect("build");
    let lift = if std::env::var("AIR").is_ok() { 50.0 } else { 0.01 };
    let root = Xf::from_t(Vec3::new(0.0, lift - desc.lowest_point_y(), 0.0));
    let mut body = PhysicalBody::new(&desc, &Terrain::Flat, root);
    body.set_servos(true);
    let id = vec![Quat::IDENTITY; desc.joints.len()];
    body.set_targets(&id).unwrap();
    let t = std::time::Instant::now();
    let mut nc = 0usize;
    for _ in 0..300 {
        body.step_tick();
        nc += body.contacts().len();
    }
    println!("mean contacts per tick {:.1}", nc as f64 / 300.0);
    let e = t.elapsed();
    println!("{} segments, {} joints: 300 ticks in {:?} ({:.2} ms/tick)", desc.segments.len(), desc.joints.len(), e, e.as_secs_f64() * 1000.0 / 300.0);
}
