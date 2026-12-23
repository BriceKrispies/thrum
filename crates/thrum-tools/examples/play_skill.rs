//! Play a learnt physics skill through the creature's physical body and record it to MP4.
//!
//! `cargo run --release -p thrum-tools --example play_skill -- creatures/serpent.json out/physics/serpent-flip.skill.json out/physics/serpent-flip.mp4`
//!
//! The body is rebuilt exactly as `thrum-physics`'s `learn` example builds it (low mesh quality),
//! so the skill's body hash matches; textures are baked at a viewable size, which does not change
//! the geometry. Needs ffmpeg on PATH (or THRUM_FFMPEG).
use std::io::Write;
use std::path::Path;
use thrum_core::camera::Camera;
use thrum_core::def::CreatureDef;
use thrum_core::skeleton::{ChainKind, EyePose};
use thrum_core::Mat4;
use thrum_gen::{CreatureDocument, GenSpec, Generator, MeshQuality};
use thrum_physics::{settled_body, PhysicalBodyDesc, Skill, SkinClass, TissueInput};
use thrum_render::{CreatureDraw, CreatureLook, CreatureTextures, Gpu, Lighting, RenderMode, Renderer, Scene, TextureData};

fn tex(t: &thrum_gen_core::TextureImage) -> TextureData {
    TextureData { width: t.width, height: t.height, rgba: t.rgba.clone() }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: play_skill <creature.json> <skill.json> <out.mp4> [width height]");
        std::process::exit(2);
    }
    let (w, h) = (args.get(4).and_then(|v| v.parse().ok()).unwrap_or(960u32), args.get(5).and_then(|v| v.parse().ok()).unwrap_or(540u32));
    let root = Path::new(".");
    let def: CreatureDef = serde_json::from_str(&std::fs::read_to_string(&args[1]).expect("read creature")).expect("parse creature");
    let g = def.generator.clone().expect("play_skill supports generated creatures");
    let mut value = serde_json::to_value(&g).expect("generator");
    if let Some(obj) = value.as_object_mut() {
        obj.retain(|k, v| k != "document" && !v.is_null());
    }
    let mut spec: GenSpec = serde_json::from_value(value).expect("spec");
    if let Some(doc) = &g.document {
        spec.document =
            Some(Box::new(serde_json::from_str::<CreatureDocument>(&std::fs::read_to_string(root.join(doc)).expect("read document")).expect("parse document")));
    }
    spec.quality = MeshQuality::Low;
    spec.texture_size = 512;
    let made = Generator::new(root.to_path_buf()).generate(&spec).expect("generate");
    let bridged = thrum_gen_bridge::bridge(&made.graph, &made.mesh, &made.rig).expect("bridge");
    let skin = if bridged.skeleton.chains_of(ChainKind::Leg).next().is_none() { SkinClass::Scales } else { SkinClass::Fur };
    let tissue = if made.mesh.tissue.len() == bridged.mesh.vertices.len() {
        TissueInput::from_generated(&made.mesh.tissue, &made.mesh.zones, &made.mesh.zone_names, skin)
    } else {
        TissueInput::uniform(1000.0, skin)
    };
    let desc = PhysicalBodyDesc::build(&bridged.skeleton, &bridged.mesh, &tissue).expect("physical body");
    let skill: Skill = serde_json::from_str(&std::fs::read_to_string(&args[2]).expect("read skill")).expect("parse skill");
    if !skill.fits(&desc) {
        eprintln!("warning: the skill was learnt for a different body description; playing it anyway");
    }
    println!("{}", skill.achievement.summary);

    let gpu = Gpu::headless().expect("vulkan");
    let mut r = Renderer::new(&gpu.device, &gpu.queue).expect("renderer");
    r.upload_creature("c", &bridged.mesh, CreatureLook::default());
    let b = &made.textures;
    r.set_textures(
        "c",
        Some(&CreatureTextures {
            base_color: tex(&b.base_color),
            metallic_roughness: tex(&b.metallic_roughness),
            normal: tex(&b.normal),
            fur: tex(&b.fur),
            fur_max_length: b.fur_params.max_length,
            fur_strand_spacing: b.fur_params.strand_spacing,
            fur_uv_metres: b.fur_params.uv_metres,
            fur_tip_lighten: b.fur_params.tip_lighten,
        }),
    );
    let lighting = Lighting::preset("studio").expect("preset");
    let eyes: Vec<EyePose> = Vec::new();
    let skel = &bridged.skeleton;
    let (lo, hi) = bridged.mesh.bounds();
    let mut camera = Camera { yaw: 0.55, pitch: 0.42, ..Default::default() };
    camera.frame(lo - thrum_core::Vec3::splat(0.02), hi + thrum_core::Vec3::new(0.02, 0.12, 0.02));

    let exe = std::env::var("THRUM_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
    let mut child = std::process::Command::new(&exe)
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-r", "30", "-i", "-"])
        .args(["-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart", &args[3]])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("start ffmpeg");
    let mut stdin = child.stdin.take().expect("ffmpeg stdin");

    // Half a second of the settled pose, the skill, then a second of whatever follows.
    let mut body = settled_body(&desc, skill.settle);
    let lead = 30usize;
    let total = lead + skill.ticks() + 60;
    for tick in 0..total {
        let t = tick.saturating_sub(lead) as f32 / 60.0;
        body.set_targets(&skill.targets_at(if tick < lead { 0.0 } else { t })).expect("targets");
        body.step_tick();
        if tick % 2 == 0 {
            let world = body.bone_transforms();
            let joints: Vec<Mat4> = world.iter().zip(&skel.rest_world).map(|(wb, rest)| wb.to_mat4() * rest.inverse().to_mat4()).collect();
            let com = body.center_of_mass();
            let scene = Scene {
                camera,
                lighting: &lighting,
                mode: RenderMode::Lit,
                creatures: vec![CreatureDraw { key: "c", joints: &joints, eyes: &eyes }],
                props: vec![],
                lines: None,
                time: tick as f32 / 60.0,
                show_ground: true,
                reach: 1.0,
                focus: com,
            };
            let img = r.render_image(&scene, w, h).expect("render");
            stdin.write_all(img.as_raw()).expect("write frame");
        }
    }
    drop(stdin);
    let status = child.wait().expect("ffmpeg");
    assert!(status.success(), "ffmpeg failed");
    println!("wrote {}", args[3]);
}
