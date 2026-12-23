//! CPU analysis of silhouette renders: how a creature's outline reads.
//!
//! The input is an RGBA image of the `silhouette` pass (creature black on white); the analysis never
//! touches the GPU. Everything is measured in pixels and reported relative to the creature's own
//! size, so it does not depend on the image resolution beyond rounding.
//!
//! * **coverage**, **aspect** and **hull fill** (how much of its convex hull the outline fills);
//! * **protrusions**: parts of the outline that stick out of the body's core (limbs, head, tail,
//!   ears, horns). The core is the morphological opening of the silhouette by a disc as large as
//!   [`CORE_RADIUS_FRACTION`] of the thickest part; what the opening removes and is large and long
//!   enough is a lobe;
//! * **leg gap**: the share of the span between the outermost parts of the lowest band of the
//!   outline that is empty, which is large when the legs read as separate;
//! * **waist ratio**: how much the outline narrows between its two ends along its long axis.

use serde::Serialize;
use thrum_gen_core::TextureImage;

/// The disc radius of the opening, as a fraction of the largest inscribed disc radius.
pub const CORE_RADIUS_FRACTION: f64 = 0.62;
/// Smallest area of a lobe, as a share of the silhouette area.
pub const MIN_LOBE_AREA: f32 = 0.005;
/// Smallest prominence of a lobe: its reach beyond the core, relative to the diameter of a disc of the
/// silhouette's area.
pub const MIN_LOBE_PROMINENCE: f32 = 0.10;
/// Height of the band the leg gap is measured in, as a share of the silhouette height.
pub const LEG_BAND: f32 = 0.30;
/// Number of luminance bins of the value histogram.
pub const VALUE_BINS: usize = 16;
/// A luminance bin counts as occupied when it holds at least this share of the pixels.
pub const BIN_OCCUPIED: f32 = 0.015;

/// A set of pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub bits: Vec<bool>,
}

impl Mask {
    /// Pixels of the creature in a silhouette render: those darker than mid grey.
    pub fn from_silhouette(image: &TextureImage) -> Mask {
        Mask::from_predicate(image, |p| (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) < 3 * 128)
    }

    pub fn from_predicate(image: &TextureImage, f: impl Fn([u8; 4]) -> bool) -> Mask {
        let (w, h) = (image.width as usize, image.height as usize);
        let bits = image.rgba.chunks_exact(4).take(w * h).map(|p| f([p[0], p[1], p[2], p[3]])).collect();
        Mask { width: w, height: h, bits }
    }

    pub fn area(&self) -> usize {
        self.bits.iter().filter(|b| **b).count()
    }

    /// `[x0, y0, x1, y1]`, inclusive, or `None` for an empty mask.
    pub fn bbox(&self) -> Option<[usize; 4]> {
        let mut b: Option<[usize; 4]> = None;
        for y in 0..self.height {
            for x in 0..self.width {
                if self.bits[y * self.width + x] {
                    b = Some(match b {
                        None => [x, y, x, y],
                        Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
                    });
                }
            }
        }
        b
    }

    fn at(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height && self.bits[y as usize * self.width + x as usize]
    }

    /// The pixels at least `depth` pixels away from the outline.
    pub fn eroded(&self, depth: f32) -> Mask {
        let d = inside_depth(self);
        Mask { width: self.width, height: self.height, bits: d.iter().zip(&self.bits).map(|(v, m)| *m && *v >= depth).collect() }
    }
}

const FAR: f64 = 1.0e15;

/// One-dimensional squared Euclidean distance transform of `f` (Felzenszwalb and Huttenlocher).
fn edt_1d(f: &[f64], out: &mut [f64]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f64; n + 1];
    let mut k = 0usize;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let mut s;
        loop {
            let p = v[k];
            s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2.0 * q as f64 - 2.0 * p as f64);
            if s <= z[k] && k > 0 {
                k -= 1;
            } else {
                break;
            }
        }
        if s <= z[k] {
            // Only possible for k == 0 with s == -inf: the new parabola replaces the first.
            v[0] = q;
            z[1] = f64::INFINITY;
            continue;
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = f64::INFINITY;
    }
    k = 0;
    for (q, o) in out.iter_mut().enumerate().take(n) {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let d = q as f64 - v[k] as f64;
        *o = d * d + f[v[k]];
    }
}

/// Euclidean distance from every pixel to the nearest pixel of `zero`; `None` when `zero` is empty.
fn distance_to(zero: &[bool], w: usize, h: usize) -> Option<Vec<f32>> {
    if !zero.iter().any(|z| *z) {
        return None;
    }
    let mut grid: Vec<f64> = zero.iter().map(|z| if *z { 0.0 } else { FAR }).collect();
    let mut col = vec![0.0f64; h];
    let mut res = vec![0.0f64; h];
    for x in 0..w {
        for y in 0..h {
            col[y] = grid[y * w + x];
        }
        edt_1d(&col, &mut res);
        for y in 0..h {
            grid[y * w + x] = res[y];
        }
    }
    let mut row = vec![0.0f64; w];
    let mut res = vec![0.0f64; w];
    for y in 0..h {
        row.copy_from_slice(&grid[y * w..(y + 1) * w]);
        edt_1d(&row, &mut res);
        grid[y * w..(y + 1) * w].copy_from_slice(&res);
    }
    Some(grid.iter().map(|d| d.sqrt() as f32).collect())
}

/// Distance of every pixel of the mask to the nearest pixel outside it (the image border counts as
/// outside); 0 outside the mask.
pub fn inside_depth(mask: &Mask) -> Vec<f32> {
    let (w, h) = (mask.width, mask.height);
    let (pw, ph) = (w + 2, h + 2);
    let mut zero = vec![true; pw * ph];
    for y in 0..h {
        for x in 0..w {
            zero[(y + 1) * pw + x + 1] = !mask.bits[y * w + x];
        }
    }
    let d = distance_to(&zero, pw, ph).unwrap_or_else(|| vec![0.0; pw * ph]);
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = d[(y + 1) * pw + x + 1];
        }
    }
    out
}

/// A part of the outline that sticks out of the body's core.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Lobe {
    /// Share of the silhouette area.
    pub area: f32,
    /// Reach beyond the core relative to the diameter of a disc with the silhouette's area.
    pub prominence: f32,
    /// Centroid in coordinates of the silhouette's bounding box (0..1, y down).
    pub centre: [f32; 2],
}

/// Everything measured on one silhouette.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SilhouetteStats {
    pub area_px: usize,
    /// Silhouette area over image area.
    pub coverage: f32,
    /// `[x0, y0, x1, y1]`, inclusive.
    pub bbox: [usize; 4],
    /// Bounding box width over height.
    pub aspect: f32,
    /// Silhouette area over the area of its convex hull (1 = convex).
    pub hull_fill: f32,
    pub protrusion_count: usize,
    pub mean_prominence: f32,
    pub max_prominence: f32,
    pub lobes: Vec<Lobe>,
    /// Empty share of the span of the lowest band of the outline (0 = solid, towards 1 = separate legs).
    pub leg_gap: f32,
    /// Narrowest width in the middle of the long axis over the narrower end's widest width.
    pub waist_ratio: f32,
}

impl SilhouetteStats {
    /// A small vector that describes the outline, each component scaled to about `0..1`, for
    /// comparing silhouettes with each other.
    pub fn descriptor(&self) -> Vec<f32> {
        vec![
            (self.aspect / 4.0).clamp(0.0, 1.0),
            (self.coverage * 2.0).clamp(0.0, 1.0),
            self.hull_fill.clamp(0.0, 1.0),
            (self.protrusion_count as f32 / 12.0).clamp(0.0, 1.0),
            (self.mean_prominence * 2.0).clamp(0.0, 1.0),
            self.leg_gap.clamp(0.0, 1.0),
            (self.waist_ratio / 1.2).clamp(0.0, 1.0),
        ]
    }
}

/// Root-mean-square difference of two descriptors of equal length.
pub fn descriptor_distance(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len()).max(1);
    (a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>() / n as f32).sqrt()
}

fn cross(o: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

/// Area of the convex hull of the corners of the given pixels.
fn hull_area(pixels: &[(usize, usize)]) -> f64 {
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(pixels.len() * 4);
    for &(x, y) in pixels {
        let (x, y) = (x as f64, y as f64);
        pts.extend([(x, y), (x + 1.0, y), (x, y + 1.0), (x + 1.0, y + 1.0)]);
    }
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    pts.dedup();
    if pts.len() < 3 {
        return 0.0;
    }
    let mut hull: Vec<(f64, f64)> = Vec::new();
    for pass in 0..2 {
        let start = hull.len();
        let iter: Box<dyn Iterator<Item = &(f64, f64)>> = if pass == 0 { Box::new(pts.iter()) } else { Box::new(pts.iter().rev()) };
        for &p in iter {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    let mut area = 0.0;
    for i in 0..hull.len() {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        area += a.0 * b.1 - b.0 * a.1;
    }
    area.abs() / 2.0
}

/// Measure a silhouette. `None` when the mask is empty.
pub fn analyse(mask: &Mask) -> Option<SilhouetteStats> {
    let bbox = mask.bbox()?;
    let (w, h) = (mask.width, mask.height);
    let area = mask.area();
    let [x0, y0, x1, y1] = bbox;
    let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);

    // Convex hull fill.
    let boundary: Vec<(usize, usize)> = (y0..=y1)
        .flat_map(|y| (x0..=x1).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            mask.at(x as i64, y as i64)
                && !(mask.at(x as i64 - 1, y as i64) && mask.at(x as i64 + 1, y as i64) && mask.at(x as i64, y as i64 - 1) && mask.at(x as i64, y as i64 + 1))
        })
        .collect();
    let hull = hull_area(&boundary);
    let hull_fill = if hull > 0.0 { (area as f64 / hull).min(1.0) as f32 } else { 1.0 };

    // Protrusions: what remains of the silhouette when the opening by the core disc is removed.
    let depth = inside_depth(mask);
    let dmax = depth.iter().cloned().fold(0.0f32, f32::max) as f64;
    let radius = (CORE_RADIUS_FRACTION * dmax).max(1.5);
    let seeds: Vec<bool> = depth.iter().map(|d| f64::from(*d) >= radius).collect();
    let equivalent_diameter = 2.0 * (area as f32 / std::f32::consts::PI).sqrt();
    let mut lobes = Vec::new();
    if let Some(to_seed) = distance_to(&seeds, w, h) {
        let opened: Vec<bool> = (0..w * h).map(|i| mask.bits[i] && f64::from(to_seed[i]) <= radius).collect();
        if let Some(from_core) = distance_to(&opened, w, h) {
            let residual: Vec<bool> = (0..w * h).map(|i| mask.bits[i] && !opened[i]).collect();
            let mut seen = vec![false; w * h];
            for start in 0..w * h {
                if !residual[start] || seen[start] {
                    continue;
                }
                let mut stack = vec![start];
                seen[start] = true;
                let (mut n, mut reach, mut sx, mut sy) = (0usize, 0.0f32, 0.0f64, 0.0f64);
                while let Some(i) = stack.pop() {
                    let (x, y) = ((i % w) as i64, (i / w) as i64);
                    n += 1;
                    reach = reach.max(from_core[i]);
                    sx += x as f64;
                    sy += y as f64;
                    for dy in -1..=1i64 {
                        for dx in -1..=1i64 {
                            let (nx, ny) = (x + dx, y + dy);
                            if nx < 0 || ny < 0 || nx as usize >= w || ny as usize >= h {
                                continue;
                            }
                            let j = ny as usize * w + nx as usize;
                            if residual[j] && !seen[j] {
                                seen[j] = true;
                                stack.push(j);
                            }
                        }
                    }
                }
                let share = n as f32 / area as f32;
                let prominence = reach / equivalent_diameter.max(1.0);
                if share >= MIN_LOBE_AREA && prominence >= MIN_LOBE_PROMINENCE {
                    lobes.push(Lobe {
                        area: share,
                        prominence,
                        centre: [((sx / n as f64) as f32 - x0 as f32) / bw, ((sy / n as f64) as f32 - y0 as f32) / bh],
                    });
                }
            }
        }
    }
    let count = lobes.len();
    let mean_prominence = if count > 0 { lobes.iter().map(|l| l.prominence).sum::<f32>() / count as f32 } else { 0.0 };
    let max_prominence = lobes.iter().map(|l| l.prominence).fold(0.0, f32::max);

    // Leg gap: the lowest band of rows.
    let band_top = y1 + 1 - ((LEG_BAND * bh).floor() as usize).clamp(1, y1 - y0 + 1);
    let (mut gap_sum, mut rows) = (0.0f32, 0u32);
    for y in band_top..=y1 {
        let xs: Vec<usize> = (x0..=x1).filter(|&x| mask.bits[y * w + x]).collect();
        if let (Some(first), Some(last)) = (xs.first(), xs.last()) {
            let span = (last - first + 1) as f32;
            gap_sum += (span - xs.len() as f32) / span;
            rows += 1;
        }
    }
    let leg_gap = if rows > 0 { gap_sum / rows as f32 } else { 0.0 };

    // Waist: the width profile along the long axis.
    let along_x = bw >= bh;
    let (len, other) = if along_x { (x1 - x0 + 1, y0..=y1) } else { (y1 - y0 + 1, x0..=x1) };
    let profile: Vec<f32> =
        (0..len).map(|i| other.clone().filter(|&j| if along_x { mask.bits[j * w + x0 + i] } else { mask.bits[(y0 + i) * w + j] }).count() as f32).collect();
    let half = len / 2;
    let end_max = |s: &[f32]| s.iter().cloned().fold(0.0, f32::max);
    let narrower_end = end_max(&profile[..half.max(1)]).min(end_max(&profile[half.min(len - 1)..]));
    let (m0, m1) = ((len as f32 * 0.35) as usize, ((len as f32 * 0.65) as usize).min(len - 1));
    let mid_min = profile[m0.min(m1)..=m1].iter().cloned().fold(f32::MAX, f32::min);
    let waist_ratio = if narrower_end > 0.0 { mid_min / narrower_end } else { 1.0 };

    Some(SilhouetteStats {
        area_px: area,
        coverage: area as f32 / (w * h).max(1) as f32,
        bbox,
        aspect: bw / bh,
        hull_fill,
        protrusion_count: count,
        mean_prominence,
        max_prominence,
        lobes,
        leg_gap,
        waist_ratio,
    })
}

/// Number of pixels of `image` whose colour is one of `colours`.
pub fn count_colours(image: &TextureImage, colours: &[[u8; 3]]) -> usize {
    image.rgba.chunks_exact(4).filter(|p| colours.contains(&[p[0], p[1], p[2]])).count()
}

/// How many separate bands of lightness the pixels of `mask` fall into.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ValueClusters {
    /// Maximal runs of occupied luminance bins.
    pub count: usize,
    /// Share of the pixels in each of [`VALUE_BINS`] equal luminance bins.
    pub histogram: Vec<f32>,
    pub pixels: usize,
}

/// Cluster the lightness of the albedo pixels selected by `mask`.
pub fn value_clusters(albedo: &TextureImage, mask: &Mask) -> ValueClusters {
    let mut bins = [0usize; VALUE_BINS];
    let mut pixels = 0usize;
    for (i, p) in albedo.rgba.chunks_exact(4).enumerate().take(mask.bits.len()) {
        if !mask.bits[i] {
            continue;
        }
        let lum = (0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])) / 255.0;
        bins[((lum * VALUE_BINS as f32) as usize).min(VALUE_BINS - 1)] += 1;
        pixels += 1;
    }
    let histogram: Vec<f32> = bins.iter().map(|b| if pixels > 0 { *b as f32 / pixels as f32 } else { 0.0 }).collect();
    let mut count = 0;
    let mut in_run = false;
    for share in &histogram {
        let occupied = *share >= BIN_OCCUPIED;
        if occupied && !in_run {
            count += 1;
        }
        in_run = occupied;
    }
    ValueClusters { count, histogram, pixels }
}
