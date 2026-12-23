//! Fixed views and a CPU rasteriser for them, so the evaluation's images are identical on every
//! machine and need no GPU.
//!
//! **Views** (docs/sculptural-anatomy.md 8.9). The head views are placed in the head frame
//! (forward, left, up) and centred on its origin (between the eye centres): `front`, `side` (from
//! the creature's left) and `top` (from above, forward up the image) orthographic over a square of
//! 1.6 head widths; `three_quarter` (35 degrees round towards the left, 10 above), `elevated`
//! (front, 30 above) and this harness's `three_quarter_right` perspective, 30 degree field of view,
//! 3.5 head widths away. The figure views frame the whole mesh along the model's axes (front,
//! three-quarter, side) so the bounding sphere fills a 30 degree field of view with 5 % margin.
//!
//! **Passes.** One z-buffered raster per view (2x2 supersampled, box filtered) gives every pass:
//! `clay` (neutral grey, smooth normals, a key, fill and rim light fixed to the camera), `planes`
//! (the same light per triangle), `curvature` (mean curvature of the skin's welded vertices times
//! the head width: convex warm, concave cool, saturating at 25), `depth` (near white to far black
//! over a sphere round the target), `silhouette` (the head's parts black on white, the neck and
//! body left out) and `reflection` (zebra stripes of the reflected view direction, which kink where
//! normals are not continuous).

use super::{add, cross, dot, norm, r4, scale, sub, unit, Ctx, EvalInput};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_core::TextureImage;

/// Vertical field of view of every view, degrees.
pub const FOV_DEG: f64 = 30.0;
/// Background of the clay and planes passes.
pub const BACKGROUND: [u8; 3] = [126, 126, 141];

/// A perspective camera, model space, metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub position: [f64; 3],
    pub target: [f64; 3],
    pub up: [f64; 3],
    pub fov_y_deg: f64,
    /// Full visible height in metres for an orthographic camera; `None` for perspective.
    pub ortho_height: Option<f64>,
}

impl Camera {
    pub fn axes(&self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        let f = unit(sub(self.target, self.position)).unwrap_or([0.0, 0.0, -1.0]);
        let r = unit(cross(f, self.up)).unwrap_or([1.0, 0.0, 0.0]);
        let u = cross(r, f);
        (f, r, u)
    }

    /// Pixel `(x right, y down)` and depth along the view direction of a model point in a
    /// `w` x `h` image; `None` behind the camera.
    pub fn project(&self, p: [f64; 3], w: u32, h: u32) -> Option<([f64; 2], f64)> {
        let (f, r, u) = self.axes();
        let d = sub(p, self.position);
        let z = dot(d, f);
        if z <= 1e-6 {
            return None;
        }
        let aspect = f64::from(w) / f64::from(h);
        let (x, y) = match self.ortho_height {
            Some(oh) => (dot(d, r) / (0.5 * oh * aspect), dot(d, u) / (0.5 * oh)),
            None => {
                let t = (self.fov_y_deg.to_radians() / 2.0).tan();
                (dot(d, r) / (z * t * aspect), dot(d, u) / (z * t))
            }
        };
        Some(([(x * 0.5 + 0.5) * f64::from(w), (0.5 - y * 0.5) * f64::from(h)], z))
    }

    /// Unit direction towards the camera from the target.
    pub fn to_camera(&self) -> [f64; 3] {
        unit(sub(self.position, self.target)).unwrap_or([0.0, 0.0, 1.0])
    }

    /// Pixels per metre at the target's depth in an image `h` pixels tall.
    pub fn px_per_m(&self, h: u32) -> f64 {
        match self.ortho_height {
            Some(oh) => f64::from(h) / oh,
            None => {
                let z = norm(sub(self.target, self.position));
                f64::from(h) / (2.0 * z * (self.fov_y_deg.to_radians() / 2.0).tan())
            }
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "position": self.position.map(|v| (v * 1e6).round() / 1e6), "target": self.target.map(|v| (v * 1e6).round() / 1e6), "up": self.up.map(r4), "fov_y_deg": self.fov_y_deg, "ortho_height": self.ortho_height.map(|v| (v * 1e6).round() / 1e6) })
    }

    pub fn from_json(v: &Value) -> Option<Camera> {
        let a = |k: &str| -> Option<[f64; 3]> {
            let x = v.get(k)?.as_array()?;
            Some([x.first()?.as_f64()?, x.get(1)?.as_f64()?, x.get(2)?.as_f64()?])
        };
        Some(Camera {
            position: a("position")?,
            target: a("target")?,
            up: a("up")?,
            fov_y_deg: v.get("fov_y_deg")?.as_f64()?,
            ortho_height: v.get("ortho_height").and_then(Value::as_f64),
        })
    }
}

/// The head views in sheet order (docs/sculptural-anatomy.md 8.9): `(name, yaw towards the
/// creature's left, pitch above, orthographic)`, degrees. `three_quarter_right` is this harness's
/// mirror of the three-quarter view, to see asymmetry.
pub const HEAD_VIEWS: [(&str, f64, f64, bool); 6] = [
    ("front", 0.0, 0.0, true),
    ("three_quarter", 35.0, 10.0, false),
    ("side", 90.0, 0.0, true),
    ("elevated", 0.0, 30.0, false),
    ("top", 0.0, 90.0, true),
    ("three_quarter_right", -35.0, 10.0, false),
];
/// Side of the square the orthographic views cover, head widths.
pub const ORTHO_SPAN_HW: f64 = 1.6;
/// Distance of the perspective views from the head frame's origin, head widths.
pub const PERSPECTIVE_DISTANCE_HW: f64 = 3.5;

/// Places a camera round `target` at `distance` from the frame axes.
fn place(target: [f64; 3], fwd: [f64; 3], lat: [f64; 3], up: [f64; 3], yaw: f64, pitch: f64, distance: f64) -> Camera {
    let (y, p) = (yaw.to_radians(), pitch.to_radians());
    let dir = add(add(scale(fwd, p.cos() * y.cos()), scale(lat, p.cos() * y.sin())), scale(up, p.sin()));
    let cam_up = if pitch.abs() > 80.0 { fwd } else { up };
    Camera { position: add(target, scale(dir, distance)), target, up: cam_up, fov_y_deg: FOV_DEG, ortho_height: None }
}

/// The head views (a baseline's cameras replace them by name): centred on the head frame's origin
/// (between the eye centres), orthographic over 1.6 head widths or perspective at 3.5 head widths
/// with a 30 degree field of view, so a view is fixed in head widths whatever the head's size.
pub(crate) fn head_views(ctx: &Ctx, given: &BTreeMap<String, Camera>) -> Vec<(String, Camera)> {
    let f = &ctx.frame;
    let distance = PERSPECTIVE_DISTANCE_HW * f.unit;
    HEAD_VIEWS
        .iter()
        .map(|(name, yaw, pitch, ortho)| {
            let cam = given.get(*name).copied().unwrap_or_else(|| {
                let mut c = place(f.origin, f.fwd, f.lat, f.up, *yaw, *pitch, distance);
                if *ortho {
                    c.ortho_height = Some(ORTHO_SPAN_HW * f.unit);
                }
                c
            });
            (name.to_string(), cam)
        })
        .collect()
}

/// The figure views: the whole mesh along the model's axes (+Z forward, +X left, +Y up).
pub fn figure_views(input: &EvalInput) -> Vec<(String, Camera)> {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    let all = input.skin.iter().chain(input.body.iter()).chain(input.other.iter()).chain(input.ears.iter().flat_map(|e| e.1.iter()));
    for t in all {
        for &v in t {
            let p = input.positions[v as usize];
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    if lo[0] > hi[0] {
        return Vec::new();
    }
    let centre = scale(add(lo, hi), 0.5);
    let radius = 0.5 * norm(sub(hi, lo));
    let distance = radius * 1.05 / (FOV_DEG.to_radians() / 2.0).sin();
    [("figure_front", 0.0, 5.0), ("figure_three_quarter", 40.0, 12.0), ("figure_side", 90.0, 5.0)]
        .iter()
        .map(|(n, y, p)| (n.to_string(), place(centre, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], *y, *p, distance)))
        .collect()
}

/// What a triangle is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Skin,
    Neck,
    Eye,
    Ear,
    Other,
    Body,
}

impl Tag {
    pub fn is_head(self) -> bool {
        matches!(self, Tag::Skin | Tag::Eye | Tag::Ear | Tag::Other)
    }
}

/// The scene a view rasterises: every triangle with its tag, smooth normals and skin curvature.
pub struct Scene {
    pub positions: Vec<[f64; 3]>,
    pub tris: Vec<([u32; 3], Tag)>,
    pub normals: Vec<[f64; 3]>,
    /// Mean curvature times the head width at each vertex (0 off the skin).
    pub curvature: Vec<f64>,
    /// Metres per head width.
    pub unit: f64,
}

/// Welded smooth normals of a triangle set, and the umbrella-operator mean curvature.
fn normals_and_curvature(positions: &[[f64; 3]], tris: &[[u32; 3]]) -> (Vec<[f64; 3]>, Vec<f64>, Vec<u32>) {
    let topo = thrum_gen_mesh::analysis::Topology::new(positions, tris);
    let mut wn = vec![[0.0f64; 3]; topo.points.len()];
    let mut nb: Vec<Vec<u32>> = vec![Vec::new(); topo.points.len()];
    for (f, face) in topo.faces.iter().enumerate() {
        let n = scale(topo.normal(f), topo.area(f));
        for (i, &v) in face.iter().enumerate() {
            wn[v as usize] = add(wn[v as usize], n);
            for &u in &[face[(i + 1) % 3], face[(i + 2) % 3]] {
                if !nb[v as usize].contains(&u) {
                    nb[v as usize].push(u);
                }
            }
        }
    }
    // Orient outward: the area-weighted normals should point away from the centroid on the whole.
    let c = {
        let n = topo.points.len().max(1) as f64;
        topo.points.iter().fold([0.0; 3], |m, p| add(m, scale(*p, 1.0 / n)))
    };
    let outward: f64 = topo.points.iter().zip(&wn).map(|(p, n)| dot(*n, sub(*p, c))).sum();
    let sign = if outward < 0.0 { -1.0 } else { 1.0 };
    let wn: Vec<[f64; 3]> = wn.iter().map(|n| unit(scale(*n, sign)).unwrap_or([0.0, 1.0, 0.0])).collect();
    let curv: Vec<f64> = (0..topo.points.len())
        .map(|v| {
            let ns = &nb[v];
            if ns.len() < 3 {
                return 0.0;
            }
            let p = topo.points[v];
            let mut m = [0.0; 3];
            let mut l2 = 0.0;
            for &u in ns {
                let q = topo.points[u as usize];
                m = add(m, scale(q, 1.0 / ns.len() as f64));
                l2 += dot(sub(q, p), sub(q, p)) / ns.len() as f64;
            }
            // For a sphere of radius R the umbrella offset is about l^2 / (2R) inward: H = 2 off / l^2.
            -2.0 * dot(sub(m, p), wn[v]) / l2.max(1e-300)
        })
        .collect();
    (wn, curv, topo.weld)
}

impl Scene {
    /// `measured` is the skin the measures read; the rest of the skin is drawn as neck.
    pub fn new(input: &EvalInput, unit_m: f64, measured: &[[u32; 3]]) -> Scene {
        let measured: std::collections::BTreeSet<[u32; 3]> = measured.iter().copied().collect();
        let mut tris: Vec<([u32; 3], Tag)> = Vec::new();
        for t in &input.skin {
            let tag = if measured.contains(t) { Tag::Skin } else { Tag::Neck };
            tris.push((*t, tag));
        }
        for e in &input.eyes {
            tris.extend(e.triangles.iter().map(|t| (*t, Tag::Eye)));
        }
        for (_, t) in &input.ears {
            tris.extend(t.iter().map(|t| (*t, Tag::Ear)));
        }
        tris.extend(input.other.iter().map(|t| (*t, Tag::Other)));
        tris.extend(input.body.iter().map(|t| (*t, Tag::Body)));
        // Normals per kind of surface, so the skin's welds do not reach into an eyeball's.
        let mut normals = vec![[0.0, 1.0, 0.0]; input.positions.len()];
        let mut curvature = vec![0.0; input.positions.len()];
        let (sn, sc, sw) = normals_and_curvature(&input.positions, &input.skin);
        let rest: Vec<[u32; 3]> = tris.iter().filter(|t| !matches!(t.1, Tag::Skin | Tag::Neck)).map(|t| t.0).collect();
        let (rn, _, rw) = normals_and_curvature(&input.positions, &rest);
        for (v, &w) in rw.iter().enumerate() {
            if w != u32::MAX {
                normals[v] = rn[w as usize];
            }
        }
        for (v, &w) in sw.iter().enumerate() {
            if w != u32::MAX {
                normals[v] = sn[w as usize];
                curvature[v] = sc[w as usize] * unit_m;
            }
        }
        Scene { positions: input.positions.clone(), tris, normals, curvature, unit: unit_m }
    }
}

/// Images of one view.
pub struct ViewImages {
    pub clay: TextureImage,
    pub planes: TextureImage,
    pub curvature: TextureImage,
    pub depth: TextureImage,
    pub silhouette: TextureImage,
    /// Zebra stripes of the view direction reflected in the smooth normal: they kink where the
    /// surface's normals are not continuous.
    pub reflection: TextureImage,
    /// Depth along the view direction per output pixel (`INFINITY` where empty), for occlusion
    /// tests of markers.
    pub zbuf: Vec<f32>,
}

fn shade(n: [f64; 3], cam: &Camera) -> f64 {
    let (f, r, u) = cam.axes();
    let to_cam = scale(f, -1.0);
    let key = unit(add(add(scale(r, -0.5), scale(u, 0.7)), scale(to_cam, 0.6))).unwrap();
    let fill = unit(add(add(scale(r, 0.7), scale(u, -0.1)), scale(to_cam, 0.6))).unwrap();
    let n = if dot(n, to_cam) < 0.0 { scale(n, -1.0) } else { n };
    let rim = (1.0 - dot(n, to_cam).clamp(0.0, 1.0)).powi(3);
    0.22 + 0.62 * dot(n, key).max(0.0) + 0.22 * dot(n, fill).max(0.0) + 0.12 * rim
}

fn curvature_colour(c: f64) -> [u8; 3] {
    let t = (c / 25.0).clamp(-1.0, 1.0);
    let mid = [200.0, 200.0, 200.0];
    let hot = [225.0, 95.0, 40.0];
    let cold = [50.0, 110.0, 225.0];
    let (a, k) = if t >= 0.0 { (hot, t) } else { (cold, -t) };
    [0, 1, 2].map(|i| (mid[i] + (a[i] - mid[i]) * k).round() as u8)
}

/// Rasterises a scene from `cam` into `size` x `size` images; depth is shaded over `depth_range`.
pub fn render(scene: &Scene, cam: &Camera, size: u32, depth_range: (f64, f64)) -> ViewImages {
    const SS: u32 = 2;
    let s = size * SS;
    let n = (s * s) as usize;
    let ortho = cam.ortho_height.is_some();
    let mut z = vec![f32::INFINITY; n];
    let mut id = vec![u32::MAX; n];
    let mut bary = vec![[0.0f32; 2]; n];
    let proj: Vec<Option<([f64; 2], f64)>> = scene.positions.iter().map(|p| cam.project(*p, s, s)).collect();
    for (ti, (t, _)) in scene.tris.iter().enumerate() {
        let (Some(a), Some(b), Some(c)) = (proj[t[0] as usize], proj[t[1] as usize], proj[t[2] as usize]) else { continue };
        let area = (b.0[0] - a.0[0]) * (c.0[1] - a.0[1]) - (b.0[1] - a.0[1]) * (c.0[0] - a.0[0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let x0 = a.0[0].min(b.0[0]).min(c.0[0]).floor().max(0.0) as i64;
        let x1 = a.0[0].max(b.0[0]).max(c.0[0]).ceil().min(f64::from(s) - 1.0) as i64;
        let y0 = a.0[1].min(b.0[1]).min(c.0[1]).floor().max(0.0) as i64;
        let y1 = a.0[1].max(b.0[1]).max(c.0[1]).ceil().min(f64::from(s) - 1.0) as i64;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let e = |u: [f64; 2], v: [f64; 2]| ((v[0] - u[0]) * (p[1] - u[1]) - (v[1] - u[1]) * (p[0] - u[0])) / area;
                let (w0, w1, w2) = (e(b.0, c.0), e(c.0, a.0), e(a.0, b.0));
                if w0 < -1e-9 || w1 < -1e-9 || w2 < -1e-9 {
                    continue;
                }
                // Perspective-correct depth: interpolate 1/z.
                // Perspective-correct: interpolate 1/z; orthographic: z itself.
                let (iz, depth) = if ortho {
                    (1.0, w0 * a.1 + w1 * b.1 + w2 * c.1)
                } else {
                    let iz = w0 / a.1 + w1 / b.1 + w2 / c.1;
                    (iz, 1.0 / iz)
                };
                let depth = depth as f32;
                let i = (y as u32 * s + x as u32) as usize;
                if depth < z[i] {
                    z[i] = depth;
                    id[i] = ti as u32;
                    let (pa, pb) = if ortho { (w0, w1) } else { ((w0 / a.1) / iz, (w1 / b.1) / iz) };
                    bary[i] = [pa as f32, pb as f32];
                }
            }
        }
    }
    let bg = [BACKGROUND[0] as f64, BACKGROUND[1] as f64, BACKGROUND[2] as f64];
    let mut acc = vec![[[0.0f64; 3]; 6]; (size * size) as usize];
    let (view_f, _, view_u) = cam.axes();
    let mut zmin = vec![f32::INFINITY; (size * size) as usize];
    for y in 0..s {
        for x in 0..s {
            let i = (y * s + x) as usize;
            let o = ((y / SS) * size + x / SS) as usize;
            let mut px = [bg, bg, [0.0; 3], [0.0; 3], [255.0; 3], [0.0; 3]];
            if id[i] != u32::MAX {
                let (t, tag) = scene.tris[id[i] as usize];
                let [wa, wb] = bary[i].map(f64::from);
                let wc = 1.0 - wa - wb;
                let nn = add(add(scale(scene.normals[t[0] as usize], wa), scale(scene.normals[t[1] as usize], wb)), scale(scene.normals[t[2] as usize], wc));
                let ns = unit(nn).unwrap_or([0.0, 1.0, 0.0]);
                let [pa, pb, pc] = t.map(|v| scene.positions[v as usize]);
                let flat = unit(cross(sub(pb, pa), sub(pc, pa))).unwrap_or(ns);
                let albedo = match tag {
                    Tag::Eye => 0.86,
                    Tag::Body | Tag::Neck => 0.70,
                    _ => 0.80,
                };
                let c = (shade(ns, cam) * albedo * 255.0).min(255.0);
                let pl = (shade(flat, cam) * 0.8 * 255.0).min(255.0);
                let cv = curvature_colour(scene.curvature[t[0] as usize] * wa + scene.curvature[t[1] as usize] * wb + scene.curvature[t[2] as usize] * wc);
                let cv = if matches!(tag, Tag::Skin | Tag::Neck) { cv.map(f64::from) } else { [120.0; 3] };
                let dn = 1.0 - ((f64::from(z[i]) - depth_range.0) / (depth_range.1 - depth_range.0).max(1e-9)).clamp(0.0, 1.0);
                let sil = if tag.is_head() { 0.0 } else { 255.0 };
                // Reflection (zebra): stripes of the view direction reflected in the smooth normal.
                let nf = if dot(ns, view_f) > 0.0 { scale(ns, -1.0) } else { ns };
                let refl = sub(view_f, scale(nf, 2.0 * dot(view_f, nf)));
                let zebra = if ((dot(refl, view_u) * 10.0).floor() as i64).rem_euclid(2) == 0 { 235.0 } else { 20.0 };
                px = [[c * 1.0, c * 0.985, c * 0.96], [pl; 3], cv, [dn * 255.0; 3], [sil; 3], [zebra; 3]];
                zmin[o] = zmin[o].min(z[i]);
            }
            for (k, v) in px.iter().enumerate() {
                for ch in 0..3 {
                    acc[o][k][ch] += v[ch] / f64::from(SS * SS);
                }
            }
        }
    }
    let mk = |k: usize| {
        let mut img = TextureImage::new(size, size);
        for (o, a) in acc.iter().enumerate() {
            img.rgba[o * 4..o * 4 + 4].copy_from_slice(&[a[k][0].round() as u8, a[k][1].round() as u8, a[k][2].round() as u8, 255]);
        }
        img
    };
    ViewImages { clay: mk(0), planes: mk(1), curvature: mk(2), depth: mk(3), silhouette: mk(4), reflection: mk(5), zbuf: zmin }
}

/// Depth range covering a sphere round the camera's target.
pub fn depth_range(cam: &Camera, radius: f64) -> (f64, f64) {
    let d = norm(sub(cam.target, cam.position));
    ((d - radius).max(1e-6), d + radius)
}
