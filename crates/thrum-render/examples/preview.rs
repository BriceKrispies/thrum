//! Temporary preview: render a creature definition's rest pose to PNG files.
use thrum_core::camera::Camera;
use thrum_core::def::CreatureDef;
use thrum_core::Mat4;
use thrum_render::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let def: CreatureDef = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    if let Err(e) = def.validate() {
        panic!("invalid: {e:?}");
    }
    let out = args.get(2).cloned().unwrap_or_else(|| "out/preview".into());
    std::fs::create_dir_all(&out).unwrap();
    let t = std::time::Instant::now();
    let bp = thrum_morph::resolve(&def);
    for i in &bp.issues {
        println!("issue: {i:?}");
    }
    let (mut mesh, stats) = thrum_morph::build_surface(&bp, def.morphology.cell_size);
    thrum_rig::bind(&bp, &mut mesh, def.morphology.cell_size);
    thrum_morph::paint(&def, &bp, &mut mesh);
    let skel = thrum_rig::build_skeleton(&bp);
    println!(
        "built in {:?}: {stats:?} bones={} check={:?} bind={:?}",
        t.elapsed(),
        skel.bones.len(),
        thrum_morph::check_mesh(&mesh),
        thrum_rig::check_binding(&skel, &mesh)
    );
    let gpu = Gpu::headless().unwrap();
    println!("{}", serde_json::to_string_pretty(&gpu.report).unwrap());
    let mut r = Renderer::new(&gpu.device, &gpu.queue).unwrap();
    let lin = thrum_core::mesh::srgb_to_linear;
    let look = CreatureLook {
        sclera: lin(def.materials.eye.sclera),
        iris: lin(def.materials.eye.iris),
        pupil: lin(def.materials.eye.pupil),
        lid_color: {
            let c = lin(def.materials.surfaces["body"].color);
            [c[0], c[1], c[2], 0.8]
        },
        eyes: bp.eyes.iter().map(|e| [e.iris, e.pupil]).collect(),
        decals: thrum_morph::resolve_decals(&def, &bp).iter().map(|d| (d.a.to_array(), d.b.to_array(), d.radius, d.color)).collect(),
        style: None,
    };
    r.upload_creature("c", &mesh, look);
    let joints = vec![Mat4::IDENTITY; skel.bones.len()];
    let eyes: Vec<EyeState> = bp.eyes.iter().map(|e| EyeState { upper_lid: e.lid, ..Default::default() }).collect();
    let lighting = Lighting::preset("studio").unwrap();
    let (lo, hi) = mesh.bounds();
    for mode in [RenderMode::Lit, RenderMode::Parts, RenderMode::Weights, RenderMode::Normals] {
        for view in thrum_core::camera::VIEW_NAMES {
            if mode != RenderMode::Lit && view != "three_quarter" {
                continue;
            }
            let camera = Camera::named(view, lo, hi).unwrap();
            let scene = Scene {
                camera,
                lighting: &lighting,
                mode,
                creatures: vec![CreatureDraw { key: "c", joints: &joints, eyes: &eyes }],
                props: vec![],
                lines: None,
                time: 0.0,
                show_ground: true,
                reach: 1.0,
                focus: (lo + hi) * 0.5,
            };
            let img = r.render_image(&scene, 900, 900).unwrap();
            img.save(format!("{out}/{}_{view}.png", mode.name())).unwrap();
        }
    }
    println!("total {:?}", t.elapsed());
}
