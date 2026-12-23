//! Small deterministic 3D noise built on an integer lattice hash.
//! No external crates and no global state; the pattern seed is the only input.

pub(crate) fn mix64(z: u64) -> u64 {
    let mut z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Hash of an integer lattice point under `seed`.
pub(crate) fn lattice(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let mut h = mix64(seed ^ (x as i64 as u64));
    h = mix64(h ^ (y as i64 as u64).wrapping_mul(0xA24B_AED4_963E_E407));
    mix64(h ^ (z as i64 as u64).wrapping_mul(0x9FB2_1C65_1E98_DF25))
}

/// Map a hash to `[0, 1)`.
pub(crate) fn unit(h: u64) -> f32 {
    (h >> 40) as f32 / 16_777_216.0
}

fn fade(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Trilinearly interpolated value noise in `[0, 1]`.
pub(crate) fn value_noise(seed: u64, p: [f32; 3]) -> f32 {
    let f = [p[0].floor(), p[1].floor(), p[2].floor()];
    let i = [f[0] as i32, f[1] as i32, f[2] as i32];
    let t = [fade(p[0] - f[0]), fade(p[1] - f[1]), fade(p[2] - f[2])];
    let v = |dx: i32, dy: i32, dz: i32| unit(lattice(seed, i[0] + dx, i[1] + dy, i[2] + dz));
    let x00 = lerp(v(0, 0, 0), v(1, 0, 0), t[0]);
    let x10 = lerp(v(0, 1, 0), v(1, 1, 0), t[0]);
    let x01 = lerp(v(0, 0, 1), v(1, 0, 1), t[0]);
    let x11 = lerp(v(0, 1, 1), v(1, 1, 1), t[0]);
    let y0 = lerp(x00, x10, t[1]);
    let y1 = lerp(x01, x11, t[1]);
    lerp(y0, y1, t[2])
}

/// Distance (in cell units) to the nearest feature point of a cellular (Worley) noise with one
/// jittered feature point per unit cell.
pub(crate) struct Cell {
    pub f1: f32,
}

pub(crate) fn cellular(seed: u64, p: [f32; 3]) -> Cell {
    let f = [p[0].floor(), p[1].floor(), p[2].floor()];
    let i = [f[0] as i32, f[1] as i32, f[2] as i32];
    let mut f1 = f32::MAX;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (cx, cy, cz) = (i[0] + dx, i[1] + dy, i[2] + dz);
                let h = lattice(seed, cx, cy, cz);
                let h2 = mix64(h ^ 0x1234_5678_9ABC_DEF1);
                let h3 = mix64(h ^ 0x0FED_CBA9_8765_4321);
                let fp = [cx as f32 + 0.15 + 0.7 * unit(h), cy as f32 + 0.15 + 0.7 * unit(h2), cz as f32 + 0.15 + 0.7 * unit(h3)];
                let d = [fp[0] - p[0], fp[1] - p[1], fp[2] - p[2]];
                f1 = f1.min((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt());
            }
        }
    }
    Cell { f1 }
}

/// Two octaves of value noise in `[0, 1]`.
pub(crate) fn fbm(seed: u64, p: [f32; 3]) -> f32 {
    0.65 * value_noise(seed, p) + 0.35 * value_noise(seed ^ 0xABCD, [p[0] * 2.0 + 5.1, p[1] * 2.0 + 7.7, p[2] * 2.0 + 3.3])
}

/// Nearest feature of a 2D cellular noise with one jittered feature point per unit cell.
pub(crate) struct Cell2 {
    /// Distance to the nearest feature point, in cell units.
    pub f1: f32,
    pub id: u64,
    /// Feature point of the nearest cell, in cell units.
    pub pos: [f32; 2],
}

pub(crate) fn cellular2(seed: u64, p: [f32; 2]) -> Cell2 {
    let f = [p[0].floor(), p[1].floor()];
    let i = [f[0] as i32, f[1] as i32];
    let mut best = Cell2 { f1: f32::MAX, id: 0, pos: [0.0; 2] };
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (cx, cy) = (i[0] + dx, i[1] + dy);
            let h = lattice(seed, cx, cy, 0);
            let h2 = mix64(h ^ 0x1234_5678_9ABC_DEF1);
            // Feature points stay in the middle of their cell, so discs up to 0.3 of a cell never meet.
            let fp = [cx as f32 + 0.3 + 0.4 * unit(h), cy as f32 + 0.3 + 0.4 * unit(h2)];
            let d = ((fp[0] - p[0]).powi(2) + (fp[1] - p[1]).powi(2)).sqrt();
            if d < best.f1 {
                best = Cell2 { f1: d, id: h, pos: fp };
            }
        }
    }
    best
}
