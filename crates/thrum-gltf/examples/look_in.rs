//! What the importer makes of GLB files: `cargo run -p thrum-gltf --example look_in -- a.glb b.glb`
fn main() {
    for path in std::env::args().skip(1) {
        match thrum_gltf::read_glb(std::path::Path::new(&path)) {
            Ok(a) => {
                let (lo, hi) = a.mesh.bounds();
                let clips: Vec<String> = a.clips.iter().map(|c| format!("{} {}x{:.3}", c.name, c.poses.len(), c.dt)).collect();
                let bones = a.skeleton.map_or(0, |s| s.bones.len());
                println!("{path}: {} vertices, {bones} bones, {lo:.2}..{hi:.2}\n   {clips:?}", a.mesh.vertices.len());
                println!("   {:?}", a.report.issues.iter().map(|i| &i.code).collect::<Vec<_>>());
            }
            Err(e) => println!("{path}: {e}"),
        }
    }
}
