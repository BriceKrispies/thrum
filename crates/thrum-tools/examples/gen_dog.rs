//! Spike: generate a creature through the vendored generation pipeline, bridge it to
//! Thrum's types and render its rest pose with textures and fur.
//!
//! `cargo run -p thrum-tools --example gen_dog -- [creature-document.json] [out.png]`
use thrum_core::camera::Camera;
use thrum_core::skeleton::EyePose;
use thrum_core::Mat4;
use thrum_render::{CreatureDraw, CreatureLook, CreatureTextures, Gpu, Lighting, RenderMode, Renderer, Scene, TextureData};

fn tex(t: &thrum_gen_core::TextureImage) -> TextureData {
    TextureData { width: t.width, height: t.height, rgba: t.rgba.clone() }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let doc_path = args.get(1).cloned().unwrap_or_else(|| "crates/thrum-gen/tests/fixtures/dog-42.creature.json".into());
    let out = args.get(2).cloned().unwrap_or_else(|| "out/gen/dog.png".into());
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&doc_path).expect("read creature document")).expect("parse creature document");
    let spec: thrum_gen::GenSpec =
        serde_json::from_value(serde_json::json!({"species": "assets/gen/species/quadruped.json", "seed": 42, "document": document})).expect("build spec");
    let t = std::time::Instant::now();
    let mut generator = thrum_gen::Generator::new(".");
    let made = generator.generate(&spec).expect("generate");
    println!("generated in {:?}: {} vertices, {} bones, timings {:?}", t.elapsed(), made.mesh.positions.len(), made.rig.bones.len(), made.timings);
    for d in &made.diagnostics {
        println!("diagnostic: {d:?}");
    }
    let bridged = thrum_gen_bridge::bridge(&made.graph, &made.mesh, &made.rig).expect("bridge");
    for n in &bridged.notes {
        println!("bridge note: {n}");
    }
    let rig = thrum_motor::MotorRig::new(&bridged.skeleton).expect("motor rig");
    println!(
        "motor rig: {} legs, {} ears, {} tail bones, {} spines, {} necks, {} face entries",
        rig.legs.len(),
        rig.ears.len(),
        rig.tail.len(),
        rig.spines.len(),
        rig.necks.len(),
        rig.face.len()
    );

    let gpu = Gpu::headless().expect("vulkan");
    let mut r = Renderer::new(&gpu.device, &gpu.queue).expect("renderer");
    r.upload_creature("dog", &bridged.mesh, CreatureLook::default());
    let b = &made.textures;
    let textures = CreatureTextures {
        base_color: tex(&b.base_color),
        metallic_roughness: tex(&b.metallic_roughness),
        normal: tex(&b.normal),
        fur: tex(&b.fur),
        fur_max_length: b.fur_params.max_length,
        fur_strand_spacing: b.fur_params.strand_spacing,
        fur_uv_metres: b.fur_params.uv_metres,
        fur_tip_lighten: b.fur_params.tip_lighten,
    };
    r.set_textures("dog", Some(&textures));
    let joints = vec![Mat4::IDENTITY; bridged.skeleton.bones.len()];
    let eyes: Vec<EyePose> = Vec::new();
    let lighting = Lighting::preset("studio").expect("preset");
    let (lo, hi) = bridged.mesh.bounds();
    println!("bounds {lo:?} .. {hi:?}");
    std::fs::create_dir_all(std::path::Path::new(&out).parent().expect("out dir")).expect("mkdir");
    for (name, mode) in [("", RenderMode::Lit), ("_albedo", RenderMode::Albedo)] {
        let mut camera = Camera { yaw: 0.75, pitch: 0.15, ..Default::default() };
        camera.frame(lo, hi);
        let scene = Scene {
            camera,
            lighting: &lighting,
            mode,
            creatures: vec![CreatureDraw { key: "dog", joints: &joints, eyes: &eyes }],
            props: vec![],
            lines: None,
            time: 0.0,
            show_ground: true,
            reach: 1.0,
            focus: (lo + hi) * 0.5,
        };
        let img = r.render_image(&scene, 1000, 900).expect("render");
        let path = out.replace(".png", &format!("{name}.png"));
        img.save(&path).expect("save");
        println!("wrote {path}");
    }
}
