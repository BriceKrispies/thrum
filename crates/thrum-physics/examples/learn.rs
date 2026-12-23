//! Learn a skill for a creature and a goal, and say what the body managed.
//!
//! ```text
//! cargo run --release -p thrum-physics --example learn -- creatures/serpent.json flip [--budget N] [--seed S]
//! ```
//!
//! Goals: `flip`, `stand`, `reach=<segment>@x,y,z`. Writes `out/physics/<creature>-<goal>.skill.json`
//! and adds the skill to `out/physics/skills.json` (the cache, by body hash and goal).
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thrum_core::def::CreatureDef;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::{ChainKind, Skeleton};
use thrum_gen::{CreatureDocument, GenSpec, Generator, MeshQuality};
use thrum_physics::{Goal, LearnConfig, PhysicalBodyDesc, SkillCache, SkillLearner, SkinClass, TissueInput};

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        usage();
    }
    let creature = PathBuf::from(&args[0]);
    let goal = Goal::parse(&args[1]).unwrap_or_else(|e| {
        eprintln!("{e}");
        usage()
    });
    let mut cfg = LearnConfig::default();
    let mut i = 2;
    while i < args.len() {
        let value = args.get(i + 1).unwrap_or_else(|| usage());
        match args[i].as_str() {
            "--budget" => cfg.budget = value.parse().unwrap_or_else(|_| usage()),
            "--seed" => cfg.seed = value.parse().unwrap_or_else(|_| usage()),
            "--keyframes" => cfg.keyframes = value.parse().unwrap_or_else(|_| usage()),
            "--duration" => cfg.duration = value.parse().unwrap_or_else(|_| usage()),
            _ => usage(),
        }
        i += 2;
    }
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (def, desc, skeleton) = build(&creature, &root).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    println!(
        "{}: {} segments, {} joints, {:.2} kg; learning `{}` with budget {} (seed {}, {} keyframes over {:.1} s)",
        def.id,
        desc.segments.len(),
        desc.joints.len(),
        desc.total_mass(),
        goal.name(),
        cfg.budget,
        cfg.seed,
        cfg.keyframes,
        cfg.duration
    );
    let mut learner = SkillLearner::new(&desc, &skeleton, &goal, &cfg).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    println!("{} search parameters", learner.dims());
    let skill = learner.learn().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    println!("score {:.4} after {} rollouts (lying still scores {:.4})", skill.score, skill.evaluations, skill.rest_score);
    println!("{}", skill.achievement.summary);

    let dir = root.join("out/physics");
    let file = dir.join(format!("{}-{}.skill.json", def.id, goal.name()));
    let write = std::fs::create_dir_all(&dir)
        .map_err(|e| e.to_string())
        .and_then(|_| serde_json::to_string_pretty(&skill).map_err(|e| e.to_string()))
        .and_then(|text| std::fs::write(&file, text).map_err(|e| e.to_string()));
    match write {
        Ok(()) => println!("wrote {}", file.display()),
        Err(e) => eprintln!("cannot write {}: {e}", file.display()),
    }
    let cache_path = dir.join("skills.json");
    let mut cache = SkillCache::load(&cache_path).unwrap_or_default();
    cache.insert(skill);
    if let Err(e) = cache.save(&cache_path) {
        eprintln!("{e}");
    }
}
