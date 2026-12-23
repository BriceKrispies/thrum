//! What a scene has that no file does: the look of its ground, the fence round it, its trees.
use thrum_core::glam::Vec2;
use thrum_core::math::{smoothstep, Xf};
use thrum_core::mesh::{SkinnedMesh, Vertex};
use thrum_core::rng::noise3;
use thrum_core::{Quat, Vec3};
use thrum_render::{Lighting, Look, Renderer};
use thrum_stage::{Description, Land};

/// The light a look is seen in, out of doors.
pub fn daylight(look: Look) -> Option<Lighting> {
    let day = Lighting {
        look,
        light_intensity: 2.7,
        ground_color: [0.17, 0.2, 0.085],
        bg_bottom: [0.5, 0.64, 0.76],
        bg_top: [0.16, 0.36, 0.72],
        ..Lighting::preset("sunny")?
    };
    Some(match look {
        Look::Plain => day,
        Look::Painted => Lighting {
            light_dir: [0.5, 0.62, -0.45],
            light_color: [1.0, 0.89, 0.7],
            light_intensity: 2.4,
            sky: [0.34, 0.42, 0.72],
            ground_bounce: [0.26, 0.2, 0.16],
            ground_color: [0.15, 0.22, 0.06],
            bg_bottom: [0.5, 0.66, 0.74],
            bg_top: [0.07, 0.27, 0.68],
            vignette: 0.6,
            ..day
        },
        Look::Storybook => Lighting {
            light_color: [1.0, 0.93, 0.8],
            light_intensity: 1.55,
            sky: [0.36, 0.38, 0.54],
            ground_bounce: [0.24, 0.21, 0.18],
            ground_color: [0.19, 0.25, 0.09],
            bg_bottom: [0.72, 0.68, 0.56],
            bg_top: [0.2, 0.44, 0.6],
            vignette: 0.0,
            ..day
        },
        Look::Cartoon => Lighting {
            light_color: [1.0, 0.97, 0.88],
            light_intensity: 1.15,
            sky: [0.36, 0.42, 0.62],
            ground_bounce: [0.26, 0.24, 0.26],
            ground_color: [0.2, 0.34, 0.08],
            bg_bottom: [0.5, 0.78, 0.94],
            bg_top: [0.1, 0.42, 0.86],
            exposure: 1.0,
            vignette: 0.0,
            ..day
        },
        Look::Ps1 => Lighting {
            light_dir: [0.5, 0.7, -0.5],
            light_color: [1.0, 0.9, 0.74],
            light_intensity: 1.15,
            sky: [0.36, 0.38, 0.46],
            ground_bounce: [0.2, 0.18, 0.17],
            ground_color: [0.17, 0.23, 0.08],
            bg_bottom: [0.3, 0.36, 0.42],
            bg_top: [0.16, 0.22, 0.34],
            exposure: 1.0,
            vignette: 0.0,
            ..day
        },
        Look::Ink => Lighting { light_dir: [0.55, 0.62, -0.5], exposure: 1.0, vignette: 0.0, bg_bottom: [0.8, 0.73, 0.59], ..day },
        Look::Moebius => Lighting { light_dir: [0.55, 0.62, -0.5], exposure: 1.0, vignette: 0.0, ..day },
        Look::Paper => Lighting { light_dir: [0.55, 0.62, -0.5], exposure: 1.0, vignette: 0.0, ..day },
        Look::Glass => Lighting { light_dir: [0.55, 0.62, -0.5], exposure: 1.0, vignette: 0.0, ..day },
        Look::Woodcut => Lighting { light_dir: [0.55, 0.62, -0.5], exposure: 1.0, vignette: 0.0, shadow_strength: 1.0, ..day },
        Look::Clay => Lighting {
            light_dir: [0.6, 0.66, -0.35],
            light_color: [1.0, 0.88, 0.7],
            light_intensity: 2.1,
            sky: [0.32, 0.36, 0.46],
            ground_bounce: [0.26, 0.2, 0.16],
            bg_bottom: [0.6, 0.66, 0.68],
            bg_top: [0.2, 0.42, 0.62],
            exposure: 0.95,
            vignette: 0.0,
            ..day
        },
        Look::Tapestry => Lighting { light_dir: [0.55, 0.62, -0.5], exposure: 1.0, vignette: 0.0, ..day },
        Look::GameBoy => Lighting { light_dir: [0.55, 0.62, -0.5], exposure: 1.0, vignette: 0.0, ..day },
        Look::Noir => Lighting {
            light_dir: [-0.75, 0.42, -0.6],
            light_color: [1.0, 1.0, 1.0],
            light_intensity: 3.0,
            sky: [0.035, 0.035, 0.035],
            ground_bounce: [0.012, 0.012, 0.012],
            bg_bottom: [0.085, 0.085, 0.085],
            bg_top: [0.02, 0.02, 0.02],
            shadow_strength: 0.97,
            exposure: 1.2,
            vignette: 0.0,
            ..day
        },
        Look::Voxel => Lighting {
            light_dir: [0.52, 0.7, -0.42],
            light_color: [1.0, 0.9, 0.72],
            light_intensity: 2.5,
            sky: [0.3, 0.38, 0.54],
            ground_bounce: [0.2, 0.17, 0.14],
            bg_bottom: [0.56, 0.72, 0.84],
            bg_top: [0.13, 0.36, 0.74],
            exposure: 0.95,
            vignette: 0.0,
            ..day
        },
        Look::Grim => Lighting {
            light_dir: [0.62, 0.34, -0.55],
            light_color: [1.0, 0.72, 0.46],
            light_intensity: 1.7,
            sky: [0.13, 0.17, 0.22],
            ground_bounce: [0.06, 0.06, 0.06],
            ground_color: [0.12, 0.13, 0.08],
            bg_bottom: [0.3, 0.29, 0.26],
            bg_top: [0.1, 0.13, 0.17],
            shadow_strength: 0.92,
            vignette: 0.9,
            ..day
        },
    })
}

/// The ground goes on this far past the fence (m).
pub const BEYOND: f32 = 30.0;

/// Lay the ground of a scene.
pub fn lay(renderer: &mut Renderer, land: &Land) {
    renderer.set_ground(&ground_lines(land), &|x, z| {
        let h = |x: f32, z: f32| land.height(Vec2::new(x, z));
        let e = 0.1;
        let n = Vec3::new(h(x - e, z) - h(x + e, z), 2.0 * e, h(x, z - e) - h(x, z + e)).normalize_or(Vec3::Y);
        (h(x, z), n, ground_tint(land, Vec2::new(x, z)))
    });
}

/// Where the corners of the ground go: close together inside the fence, far apart in the woods.
pub fn ground_lines(land: &Land) -> Vec<f32> {
    let (near, far) = ((land.half / 0.375).ceil() as i32, 10);
    (-near - far..=near + far)
        .map(|i| {
            let out = i.abs() - near;
            let d = if out <= 0 { land.half * i.abs() as f32 / near as f32 } else { land.half + BEYOND * out as f32 / far as f32 };
            d * i.signum() as f32
        })
        .collect()
}

/// Tint of the ground: grass, worn to earth where people walk.
pub fn ground_tint(land: &Land, p: Vec2) -> [f32; 3] {
    let ragged = noise3(land.seed + 3, Vec3::new(p.x * 0.45, 0.0, p.y * 0.45)) * 1.8;
    let worn = 1.0 - smoothstep(land.level - 3.0, land.level - 0.6, p.length() + ragged);
    let dry = 0.5 + 0.5 * noise3(land.seed + 9, Vec3::new(p.x * 0.13, 0.0, p.y * 0.13));
    let grass = Vec3::new(0.5, 0.72, 0.42).lerp(Vec3::new(0.78, 0.84, 0.5), dry);
    grass.lerp(Vec3::new(1.12, 0.83, 0.82), worn).into()
}

/// Flat-shaded triangles in plain colours.
#[derive(Default)]
pub struct Plain(pub SkinnedMesh);

impl Plain {
    fn triangle(&mut self, corners: [Vec3; 3], color: Vec3) {
        let n = (corners[1] - corners[0]).cross(corners[2] - corners[0]).normalize_or(Vec3::Y);
        for p in corners {
            self.0.indices.push(self.0.vertices.len() as u32);
            let color = [color.x, color.y, color.z, 1.0];
            self.0.vertices.push(Vertex { pos: p.into(), normal: n.into(), color, weights: [1.0, 0.0, 0.0, 0.0], kind: 2, ..Default::default() });
        }
    }

    fn cuboid(&mut self, at: Xf, half: Vec3, color: Vec3) {
        for axis in 0..3 {
            for sign in [-1.0, 1.0] {
                let mut n = Vec3::ZERO;
                n[axis] = sign;
                let mut u = Vec3::ZERO;
                u[(axis + 1) % 3] = 1.0;
                let v = n.cross(u);
                let q = |a: f32, b: f32| at.point((n + u * a + v * b) * half);
                self.triangle([q(-1.0, -1.0), q(1.0, -1.0), q(1.0, 1.0)], color);
                self.triangle([q(-1.0, -1.0), q(1.0, 1.0), q(-1.0, 1.0)], color);
            }
        }
    }

    /// A ring of sides from one radius to another, going up; a cone when the second is nothing.
    fn ring(&mut self, base: Vec3, low: f32, high: f32, up: f32, sides: usize, twist: f32, color: Vec3) {
        let at = |i: usize, r: f32, y: f32| {
            let a = twist + i as f32 / sides as f32 * std::f32::consts::TAU;
            base + Vec3::new(a.sin() * r, y, a.cos() * r)
        };
        for i in 0..sides {
            let shade = color * (0.9 + 0.2 * ((i * 7 % 5) as f32 / 4.0));
            self.triangle([at(i, low, 0.0), at(i + 1, low, 0.0), at(i, high, up)], shade);
            if high > 0.0 {
                self.triangle([at(i + 1, low, 0.0), at(i + 1, high, up), at(i, high, up)], shade);
            }
            self.triangle([at(i + 1, low, 0.0), at(i, low, 0.0), base], shade * 0.55);
        }
    }

    fn tree(&mut self, at: Vec3, size: f32, turn: f32) {
        self.ring(at - Vec3::Y * 0.3, 0.24 * size, 0.14 * size, 2.9 * size, 7, turn, Vec3::new(0.2, 0.12, 0.07));
        let green = Vec3::new(0.09, 0.2, 0.07).lerp(Vec3::new(0.17, 0.25, 0.06), (turn * 3.7).sin() * 0.5 + 0.5);
        for (k, (y, r, h)) in [(2.3, 1.3, 1.6), (3.2, 1.05, 1.5), (4.1, 0.75, 1.5)].into_iter().enumerate() {
            self.ring(at + Vec3::Y * y * size, r * size, 0.0, h * size, 9, turn + k as f32 * 0.8, green * (0.85 + 0.16 * k as f32));
        }
    }
}

/// The fence, the trees of the scene and woods beyond it.
pub fn plain(d: &Description) -> SkinnedMesh {
    let mut m = Plain::default();
    let ground = |p: Vec2| Vec3::new(p.x, d.land.height(p), p.y);
    let half = d.land.half + 0.1;
    let wood = Vec3::new(0.2, 0.12, 0.065);
    let posts = (half * 2.0 / 2.5).round() as usize;
    for side in 0..4 {
        let (out, along) = (Vec2::from_angle(side as f32 * std::f32::consts::FRAC_PI_2), Vec2::from_angle((side + 1) as f32 * std::f32::consts::FRAC_PI_2));
        let post = |i: usize| ground(out * half + along * (i as f32 / posts as f32 * 2.0 - 1.0) * half);
        for i in 0..posts {
            let (a, b) = (post(i), post(i + 1));
            m.cuboid(Xf::from_t(a + Vec3::Y * 0.45), Vec3::new(0.07, 0.7, 0.07), wood);
            let lie = Quat::from_rotation_arc(Vec3::Z, (b - a).normalize_or(Vec3::Z));
            for y in [0.5, 0.92] {
                m.cuboid(Xf::new((a + b) * 0.5 + Vec3::Y * y, lie), Vec3::new(0.03, 0.055, a.distance(b) * 0.5 + 0.1), wood * 1.15);
            }
        }
    }
    for (i, t) in d.things.iter().filter(|t| t.kind == "tree").enumerate() {
        m.tree(ground(t.at.into()), 0.95 + 0.25 * (i as f32 * 2.3).sin(), i as f32 * 1.7);
    }
    // Woods outside, on a sunflower's spiral so that they are even but not in rows.
    for i in 0..110 {
        let r = d.land.half + 3.0 + (BEYOND - 6.0) * (i as f32 / 110.0);
        let p = Vec2::from_angle(i as f32 * 2.399_963) * r;
        if p.abs().max_element() > d.land.half + 2.0 {
            m.tree(ground(p), 1.15 + 0.4 * (i as f32 * 1.9).sin(), i as f32 * 1.3);
        }
    }
    crate::wardrobe::whole(&mut m.0, "plain");
    m.0
}
