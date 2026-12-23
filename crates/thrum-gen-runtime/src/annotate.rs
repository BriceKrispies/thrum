//! Inspection markers: small labelled visuals on the parts of a creature, so a render can be read
//! in the creature's own vocabulary (semantic part ids, landmarks, joints, body-form stations,
//! design relations) and matched against a reference.
//!
//! A [`Scene`] is one view of a posed creature: the camera, the semantic-pass image of that view
//! and the mesh. From it [`Scene::markers`] computes the marker sets, [`place_labels`] lays the
//! labels out and [`draw_overlay`] paints them on any render of the same view. [`Scene::locate`]
//! answers the opposite question, what is at a pixel.
//!
//! Everything is deterministic: fixed iteration orders, no clocks, no randomness.
//!
//! Coordinates: pixel `(i, j)` covers `[i, i+1) x [j, j+1)`, x to the right and y downwards. The
//! marker of a visible part sits on one pixel of that part and reports that pixel's integer index;
//! the other kinds report the sub-pixel projection of their world position.
//!
//! Visibility
//! * part: it has pixels of its own colour in the semantic image. The marker is the centroid of
//!   those pixels, snapped to the nearest pixel of the part, so it is always on the part. A part
//!   with no pixels is hidden and sits at the projection of its vertex mean.
//! * landmark, joint, station: a ray through the projected point is cast at the mesh (a screen
//!   space grid keeps it cheap). The point is visible when the surface in front of it is closer
//!   than 3 % of the creature's diagonal; `occluded_by` in the info is that distance in metres.

use crate::image::{draw_line, draw_ring, draw_text, extend_down, fill_disc, fill_rect, text_width};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_gen_core::{AnatomyGraph, MeshData, RigData, TextureImage};
use thrum_gen_design::CreatureDesign;
use thrum_gen_mesh::analysis::MeshAnalysis;
use thrum_gen_render::{part_color, pixel_ray, project_point, CameraMatrices};

/// Distance within which a part's colour next to a pixel still counts as that part.
pub const NEIGHBOUR_PX: i64 = 3;
/// Share of the creature's diagonal a surface may sit in front of a point that still counts as visible.
const OCCLUSION_TOLERANCE: f32 = 0.03;
/// Side of a cell of the screen-space triangle grid, in pixels.
const GRID_CELL: u32 = 16;

// --------------------------------------------------------------------------- kinds

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkerKind {
    Part,
    Landmark,
    Joint,
    Station,
    Relation,
}

impl MarkerKind {
    pub const ALL: [MarkerKind; 5] = [MarkerKind::Part, MarkerKind::Landmark, MarkerKind::Joint, MarkerKind::Station, MarkerKind::Relation];

    pub fn name(self) -> &'static str {
        match self {
            MarkerKind::Part => "part",
            MarkerKind::Landmark => "landmark",
            MarkerKind::Joint => "joint",
            MarkerKind::Station => "station",
            MarkerKind::Relation => "relation",
        }
    }

    /// The name of the marker set (`parts`, `landmarks`, ...), as `capture --markers` spells it.
    pub fn set_name(self) -> &'static str {
        match self {
            MarkerKind::Part => "parts",
            MarkerKind::Landmark => "landmarks",
            MarkerKind::Joint => "joints",
            MarkerKind::Station => "stations",
            MarkerKind::Relation => "relations",
        }
    }

    /// First letter of the marker codes of this kind (`P12`).
    pub fn prefix(self) -> char {
        match self {
            MarkerKind::Part => 'P',
            MarkerKind::Landmark => 'L',
            MarkerKind::Joint => 'J',
            MarkerKind::Station => 'S',
            MarkerKind::Relation => 'R',
        }
    }

    pub fn parse(set: &str) -> Option<MarkerKind> {
        MarkerKind::ALL.into_iter().find(|k| k.set_name() == set)
    }

    /// Colour of the kind (parts take the colour of their semantic pass instead).
    pub fn color(self) -> [u8; 3] {
        match self {
            MarkerKind::Part => [200, 200, 200],
            MarkerKind::Landmark => [255, 226, 40],
            MarkerKind::Joint => [40, 210, 255],
            MarkerKind::Station => [110, 255, 120],
            MarkerKind::Relation => [255, 150, 40],
        }
    }
}

/// How labels read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelMode {
    /// Code and the full semantic id.
    Full,
    /// Code and the last path segments of the id; a legend maps codes to full ids.
    Short,
    /// The code only; a legend maps codes to full ids.
    Codes,
}

impl LabelMode {
    pub fn parse(s: &str) -> Option<LabelMode> {
        match s {
            "full" => Some(LabelMode::Full),
            "short" => Some(LabelMode::Short),
            "codes" => Some(LabelMode::Codes),
            _ => None,
        }
    }
}

// --------------------------------------------------------------------------- inputs and outputs

/// The creature a view shows.
#[derive(Clone, Copy)]
pub struct Subject<'a> {
    pub mesh: &'a MeshData,
    pub graph: &'a AnatomyGraph,
    pub rig: &'a RigData,
    /// Skinning matrices of the pose (`None`: the bind pose).
    pub skin: Option<&'a [[f32; 16]]>,
    /// Adds the relations marker set and each part's module and parameters.
    pub design: Option<&'a CreatureDesign>,
    /// Adds measured geometry to the part markers.
    pub analysis: Option<&'a MeshAnalysis>,
}

/// The camera of one image.
#[derive(Clone, Copy)]
pub struct ViewSpec {
    pub matrices: CameraMatrices,
    pub width: u32,
    pub height: u32,
}

/// Which markers to compute.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub kinds: Vec<MarkerKind>,
    /// A part-id pattern (see [`part_matches`]); markers of other parts are left out.
    pub filter: Option<String>,
}

/// Where a label sits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// True when the rectangles share at least one pixel.
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedLabel {
    pub rect: Rect,
    pub text: String,
    /// The full text did not fit anywhere; only the code is shown.
    pub code_only: bool,
}

#[derive(Clone, Debug)]
pub struct Marker {
    /// Stable short code: the kind's letter and the index within the kind (`P12`).
    pub code: String,
    pub kind: MarkerKind,
    /// The semantic id (parts), landmark name, bone id, `chain/station` or relation id.
    pub name: String,
    pub world: [f32; 3],
    pub pixel: [f32; 2],
    pub in_image: bool,
    pub visible: bool,
    pub info: Value,
    pub color: [u8; 3],
    /// Extra strokes in pixels: station extents, the line of a relation.
    pub lines: Vec<([f32; 2], [f32; 2])>,
    /// Label text of the short mode.
    pub short: String,
    /// The part this marker belongs to, for filtering.
    pub part: Option<String>,
    pub label: Option<PlacedLabel>,
}

impl Marker {
    fn drawn(&self, show_hidden: bool) -> bool {
        self.in_image && (self.visible || (show_hidden && self.kind != MarkerKind::Part))
    }

    /// The entry of the manifest's marker table.
    pub fn to_json(&self) -> Value {
        let label =
            self.label.as_ref().map(|l| json!({ "x": l.rect.x, "y": l.rect.y, "w": l.rect.w, "h": l.rect.h, "text": l.text, "code_only": l.code_only }));
        json!({
            "code": self.code, "kind": self.kind.name(), "name": self.name,
            "pixel": [r2(self.pixel[0]), r2(self.pixel[1])],
            "world": [r4(self.world[0]), r4(self.world[1]), r4(self.world[2])],
            "in_image": self.in_image, "visible": self.visible,
            "color": format!("#{:02x}{:02x}{:02x}", self.color[0], self.color[1], self.color[2]),
            "label": label, "info": self.info,
        })
    }
}

/// The markers of one view and the screen centre of the creature.
#[derive(Clone, Debug, Default)]
pub struct Annotation {
    pub markers: Vec<Marker>,
    /// Centroid of the creature's pixels in the semantic image.
    pub center: [f32; 2],
}

impl Annotation {
    pub fn table(&self) -> Value {
        Value::Array(self.markers.iter().map(Marker::to_json).collect())
    }
}

fn r2(v: f32) -> f64 {
    (f64::from(v) * 100.0).round() / 100.0
}
fn r4(v: f32) -> f64 {
    (f64::from(v) * 10000.0).round() / 10000.0
}
fn r3(v: f32) -> f64 {
    (f64::from(v) * 1000.0).round() / 1000.0
}

// --------------------------------------------------------------------------- filtering

/// Whether the part id `name` is selected by `pattern`.
///
/// `head/**` and a bare prefix (`head`, `limb.fore.left`) select that part and everything below it;
/// `*` stands for any characters within one path segment and `**` for any characters at all, so
/// `limb.*.left/paw` selects both left paws with their toes and claws, `**/paw/**` every paw.
pub fn part_matches(pattern: &str, name: &str) -> bool {
    let base = pattern.strip_suffix("/**").unwrap_or(pattern);
    let mut cur = name;
    loop {
        if glob(base.as_bytes(), cur.as_bytes()) {
            return true;
        }
        match cur.rfind('/') {
            Some(i) => cur = &cur[..i],
            None => return false,
        }
    }
}

fn glob(p: &[u8], s: &[u8]) -> bool {
    match p.first() {
        None => s.is_empty(),
        Some(b'*') => {
            if p.get(1) == Some(&b'*') {
                let rest = &p[2..];
                (0..=s.len()).any(|i| glob(rest, &s[i..]))
            } else {
                let rest = &p[1..];
                let mut i = 0;
                loop {
                    if glob(rest, &s[i..]) {
                        return true;
                    }
                    if i < s.len() && s[i] != b'/' {
                        i += 1;
                    } else {
                        return false;
                    }
                }
            }
        }
        Some(&c) => !s.is_empty() && s[0] == c && glob(&p[1..], &s[1..]),
    }
}

// --------------------------------------------------------------------------- node -> part

fn side_of(id: &str) -> Option<&'static str> {
    if id.ends_with(".left") || id.contains(".left.") {
        Some("left")
    } else if id.ends_with(".right") || id.contains(".right.") {
        Some("right")
    } else {
        None
    }
}

/// The part id the body plan gives to an anatomy node or chain id, where it names one.
fn known_part(id: &str) -> Option<String> {
    match id {
        "torso" | "trunk" => return Some("body/trunk".to_string()),
        "neck" => return Some("body/neck".to_string()),
        "head" => return Some("head".to_string()),
        "jaw" => return Some("head/jaw".to_string()),
        "tail" => return Some("tail".to_string()),
        _ => {}
    }
    if let Some(s) = side_of(id) {
        if id.starts_with("eye.") {
            return Some(format!("head/eye.{s}"));
        }
        if id.starts_with("lid.upper.") || id.starts_with("lid.lower.") {
            let kind = if id.starts_with("lid.upper") { "upper" } else { "lower" };
            return Some(format!("head/eye.{s}/lid.{kind}"));
        }
        if id.starts_with("ear.") {
            return Some(format!("head/ear.{s}"));
        }
        if id.starts_with("horn.") {
            return Some(format!("head/horn.{s}"));
        }
    }
    if id.starts_with("leg") || id.starts_with("arm") {
        let side = side_of(id).map(|s| format!(".{s}")).unwrap_or_default();
        let base = if id.starts_with("leg.front") {
            "limb.fore"
        } else if id.starts_with("leg.hind") {
            "limb.hind"
        } else if id.starts_with("arm") {
            "limb.arm"
        } else {
            "limb.leg"
        };
        return Some(format!("{base}{side}"));
    }
    None
}

/// The part of the mesh table that anatomy node `node` belongs to: the part the body plan names for
/// it or for its nearest named ancestor.
fn node_part(graph: &AnatomyGraph, node: &str, table: &[String]) -> Option<String> {
    let mut at = node;
    for _ in 0..8 {
        if let Some(k) = known_part(at) {
            if table.contains(&k) {
                return Some(k);
            }
            // A named part whose own surface is empty: the first part below it.
            return table.iter().find(|t| t.starts_with(&format!("{k}/"))).map(|_| k);
        }
        at = graph.node(at)?.parent.as_deref()?;
    }
    None
}

// --------------------------------------------------------------------------- ray casting

/// Triangles bucketed by the screen cells their projection touches.
struct Grid {
    cw: u32,
    ch: u32,
    cells: Vec<Vec<u32>>,
}

impl Grid {
    fn build(positions: &[[f32; 3]], indices: &[u32], view: &ViewSpec) -> Grid {
        let (w, h) = (view.width, view.height);
        let (cw, ch) = (w.div_ceil(GRID_CELL).max(1), h.div_ceil(GRID_CELL).max(1));
        let mut cells = vec![Vec::new(); (cw * ch) as usize];
        let proj: Vec<Option<[f32; 2]>> = positions.iter().map(|p| project_point(&view.matrices, *p, w, h).map(|q| q.pixel)).collect();
        for (t, tri) in indices.chunks_exact(3).enumerate() {
            let get = |i: u32| proj.get(i as usize).copied().flatten();
            let (Some(a), Some(b), Some(c)) = (get(tri[0]), get(tri[1]), get(tri[2])) else { continue };
            let x0 = a[0].min(b[0]).min(c[0]);
            let x1 = a[0].max(b[0]).max(c[0]);
            let y0 = a[1].min(b[1]).min(c[1]);
            let y1 = a[1].max(b[1]).max(c[1]);
            if !(x0.is_finite() && x1.is_finite() && y0.is_finite() && y1.is_finite()) || x1 < 0.0 || y1 < 0.0 || x0 >= w as f32 || y0 >= h as f32 {
                continue;
            }
            let cell = GRID_CELL as f32;
            let (cx0, cx1) = ((x0.max(0.0) / cell) as u32, ((x1.min(w as f32 - 1.0)).max(0.0) / cell) as u32);
            let (cy0, cy1) = ((y0.max(0.0) / cell) as u32, ((y1.min(h as f32 - 1.0)).max(0.0) / cell) as u32);
            for cy in cy0..=cy1.min(ch - 1) {
                for cx in cx0..=cx1.min(cw - 1) {
                    cells[(cy * cw + cx) as usize].push(t as u32);
                }
            }
        }
        Grid { cw, ch, cells }
    }

    fn at(&self, pixel: [f32; 2]) -> Option<&[u32]> {
        if !(pixel[0] >= 0.0 && pixel[1] >= 0.0) {
            return None;
        }
        let (cx, cy) = ((pixel[0] / GRID_CELL as f32) as u32, (pixel[1] / GRID_CELL as f32) as u32);
        if cx >= self.cw || cy >= self.ch {
            return None;
        }
        Some(&self.cells[(cy * self.cw + cx) as usize])
    }
}

struct Hit {
    /// Distance along the pixel ray from its origin.
    t: f32,
    part: u16,
    point: [f32; 3],
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len3(a: [f32; 3]) -> f32 {
    dot3(a, a).sqrt()
}

/// Möller-Trumbore, both sides of the triangle.
fn ray_triangle(o: [f32; 3], d: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Option<f32> {
    let (e1, e2) = (sub3(b, a), sub3(c, a));
    let p = cross3(d, e2);
    let det = dot3(e1, p);
    if det.abs() < 1e-14 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub3(o, a);
    let u = dot3(s, p) * inv;
    if !(-1e-5..=1.0 + 1e-5).contains(&u) {
        return None;
    }
    let q = cross3(s, e1);
    let v = dot3(d, q) * inv;
    if v < -1e-5 || u + v > 1.0 + 1e-5 {
        return None;
    }
    let t = dot3(e2, q) * inv;
    (t > 0.0).then_some(t)
}

// --------------------------------------------------------------------------- scene

/// Pixels of one part in the semantic image.
#[derive(Clone, Copy, Default)]
struct Coverage {
    count: u64,
    sx: f64,
    sy: f64,
    anchor: Option<(u32, u32)>,
}

/// One view of a posed creature, ready to be annotated or queried.
pub struct Scene<'a> {
    subject: Subject<'a>,
    view: ViewSpec,
    image: &'a TextureImage,
    positions: Vec<[f32; 3]>,
    tri_part: Vec<u16>,
    grid: Grid,
    colors: BTreeMap<[u8; 3], usize>,
    diagonal: f32,
}

impl<'a> Scene<'a> {
    /// `semantic` is the semantic-pass render of this view at `view.width` x `view.height`.
    pub fn new(subject: Subject<'a>, view: ViewSpec, semantic: &'a TextureImage) -> Scene<'a> {
        let mesh = subject.mesh;
        let positions = match subject.skin {
            Some(skin) => thrum_gen_rig::deform_positions(mesh, skin),
            None => mesh.positions.clone(),
        };
        let has_parts = mesh.vertex_part.len() == mesh.positions.len();
        let tri_part = mesh.indices.chunks_exact(3).map(|t| if has_parts { mesh.vertex_part.get(t[0] as usize).copied().unwrap_or(0) } else { 0 }).collect();
        let grid = Grid::build(&positions, &mesh.indices, &view);
        let mut colors = BTreeMap::new();
        for (i, id) in mesh.part_ids.iter().enumerate() {
            colors.entry(part_color(id)).or_insert(i);
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &positions {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
        let diagonal = if positions.is_empty() { 1.0 } else { len3(sub3(hi, lo)).max(1e-3) };
        Scene { subject, view, image: semantic, positions, tri_part, grid, colors, diagonal }
    }

    /// Index into the part table of the part whose colour is at pixel `(x, y)`.
    pub fn part_at(&self, x: i64, y: i64) -> Option<usize> {
        if x < 0 || y < 0 || x >= i64::from(self.image.width) || y >= i64::from(self.image.height) {
            return None;
        }
        let i = ((y as u32 * self.image.width + x as u32) * 4) as usize;
        self.colors.get(&[self.image.rgba[i], self.image.rgba[i + 1], self.image.rgba[i + 2]]).copied()
    }

    /// The part within [`NEIGHBOUR_PX`] of `(x, y)` that is nearest to it (the pixel itself first).
    fn part_near(&self, x: i64, y: i64) -> Option<usize> {
        let mut best: Option<(i64, usize)> = None;
        for dy in -NEIGHBOUR_PX..=NEIGHBOUR_PX {
            for dx in -NEIGHBOUR_PX..=NEIGHBOUR_PX {
                if let Some(p) = self.part_at(x + dx, y + dy) {
                    let d = dx * dx + dy * dy;
                    if best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, p));
                    }
                }
            }
        }
        best.map(|b| b.1)
    }

    fn coverage(&self) -> Vec<Coverage> {
        let np = self.subject.mesh.part_ids.len();
        let mut cov = vec![Coverage::default(); np];
        let (w, h) = (self.image.width, self.image.height);
        let mut last: Option<([u8; 3], Option<usize>)> = None;
        let mut lookup = |px: &[u8]| -> Option<usize> {
            let c = [px[0], px[1], px[2]];
            if let Some((lc, lp)) = last {
                if lc == c {
                    return lp;
                }
            }
            let p = self.colors.get(&c).copied();
            last = Some((c, p));
            p
        };
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if let Some(p) = lookup(&self.image.rgba[i..i + 3]) {
                    let c = &mut cov[p];
                    c.count += 1;
                    c.sx += f64::from(x);
                    c.sy += f64::from(y);
                }
            }
        }
        let mut best: Vec<f64> = vec![f64::MAX; np];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if let Some(p) = lookup(&self.image.rgba[i..i + 3]) {
                    let c = cov[p];
                    let (mx, my) = (c.sx / c.count as f64, c.sy / c.count as f64);
                    let d = (f64::from(x) - mx).powi(2) + (f64::from(y) - my).powi(2);
                    if d < best[p] {
                        best[p] = d;
                        cov[p].anchor = Some((x, y));
                    }
                }
            }
        }
        cov
    }

    /// Nearest surface hit along the ray through `pixel`, among triangles `accept` allows.
    fn cast(&self, pixel: [f32; 2], accept: &dyn Fn(u16) -> bool) -> Option<Hit> {
        let cell = self.grid.at(pixel)?;
        let (o, d) = pixel_ray(&self.view.matrices, pixel, self.view.width, self.view.height);
        let mesh = self.subject.mesh;
        let mut best: Option<Hit> = None;
        for &t in cell {
            let part = self.tri_part[t as usize];
            if !accept(part) {
                continue;
            }
            let k = t as usize * 3;
            let v = |j: usize| self.positions.get(mesh.indices[k + j] as usize).copied();
            let (Some(a), Some(b), Some(c)) = (v(0), v(1), v(2)) else { continue };
            if let Some(tt) = ray_triangle(o, d, a, b, c) {
                if best.as_ref().is_none_or(|h| tt < h.t) {
                    best = Some(Hit { t: tt, part, point: [o[0] + d[0] * tt, o[1] + d[1] * tt, o[2] + d[2] * tt] });
                }
            }
        }
        best
    }

    /// Where the world point `p` lands in this view and the metres by which the surface hides it
    /// (0: nothing in front of it); `None` when it is behind the camera or outside the image.
    pub fn visibility(&self, p: [f32; 3]) -> Option<([f32; 2], f32)> {
        let pixel = self.project(p)?;
        self.in_image(pixel).then(|| (pixel, self.occluded_by(p, pixel)))
    }

    /// Metres by which a surface may hide a point that still counts as visible (the markers' rule).
    pub fn occlusion_tolerance(&self) -> f32 {
        OCCLUSION_TOLERANCE * self.diagonal
    }

    /// Unit direction of the view ray through `pixel`.
    pub fn view_dir_at(&self, pixel: [f32; 2]) -> [f32; 3] {
        pixel_ray(&self.view.matrices, pixel, self.view.width, self.view.height).1
    }

    /// Metres by which the surface hides the world point `p` seen at `pixel` (0: nothing in front).
    fn occluded_by(&self, p: [f32; 3], pixel: [f32; 2]) -> f32 {
        let Some(hit) = self.cast(pixel, &|_| true) else { return 0.0 };
        let (o, d) = pixel_ray(&self.view.matrices, pixel, self.view.width, self.view.height);
        (dot3(sub3(p, o), d) - hit.t).max(0.0)
    }

    fn project(&self, p: [f32; 3]) -> Option<[f32; 2]> {
        project_point(&self.view.matrices, p, self.view.width, self.view.height).map(|q| q.pixel)
    }

    fn in_image(&self, pixel: [f32; 2]) -> bool {
        pixel[0] >= 0.0 && pixel[1] >= 0.0 && pixel[0] < self.view.width as f32 && pixel[1] < self.view.height as f32
    }

    fn skin_point(&self, bone: Option<usize>, p: [f32; 3]) -> [f32; 3] {
        match (self.subject.skin, bone) {
            (Some(skin), Some(b)) => match skin.get(b) {
                Some(m) => [
                    m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
                    m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
                    m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
                ],
                None => p,
            },
            _ => p,
        }
    }

    /// The part owning the vertex nearest to `p`.
    fn nearest_part(&self, p: [f32; 3]) -> Option<String> {
        let mesh = self.subject.mesh;
        let mut best: Option<(f32, usize)> = None;
        for (v, q) in self.positions.iter().enumerate() {
            let d = dot3(sub3(*q, p), sub3(*q, p));
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, v));
            }
        }
        let (_, v) = best?;
        mesh.part_ids.get(*mesh.vertex_part.get(v)? as usize).cloned()
    }

    fn owner(&self, node: &str, p: [f32; 3]) -> Option<String> {
        node_part(self.subject.graph, node, &self.subject.mesh.part_ids).or_else(|| self.nearest_part(p))
    }

    /// Compute the requested marker sets of this view.
    pub fn markers(&self, opts: &Options) -> Annotation {
        let cov = self.coverage();
        let total: u64 = cov.iter().map(|c| c.count).sum();
        let center = if total == 0 {
            [self.view.width as f32 / 2.0, self.view.height as f32 / 2.0]
        } else {
            let (sx, sy) = cov.iter().fold((0.0, 0.0), |a, c| (a.0 + c.sx, a.1 + c.sy));
            [(sx / total as f64) as f32 + 0.5, (sy / total as f64) as f32 + 0.5]
        };
        let wants = |k: MarkerKind| opts.kinds.contains(&k);
        let keep = |part: Option<&str>| match (&opts.filter, part) {
            (None, _) => true,
            (Some(f), Some(p)) => part_matches(f, p),
            (Some(_), None) => false,
        };

        // Parts are always computed: relations hang between them.
        let parts = self.part_markers(&cov);
        let mut out: Vec<Marker> = Vec::new();
        if wants(MarkerKind::Part) {
            out.extend(parts.iter().filter(|m| keep(m.part.as_deref())).cloned());
        }
        if wants(MarkerKind::Landmark) {
            out.extend(self.landmark_markers().into_iter().filter(|m| keep(m.part.as_deref())));
        }
        if wants(MarkerKind::Joint) {
            out.extend(self.joint_markers().into_iter().filter(|m| keep(m.part.as_deref())));
        }
        if wants(MarkerKind::Station) {
            out.extend(self.station_markers().into_iter().filter(|m| keep(m.part.as_deref())));
        }
        if wants(MarkerKind::Relation) {
            if let Some(design) = self.subject.design {
                out.extend(self.relation_markers(design, &parts).into_iter().filter(|m| {
                    let ends = m.info["ends"].as_array().cloned().unwrap_or_default();
                    ends.iter().any(|e| keep(e.as_str()))
                }));
            }
        }
        Annotation { markers: out, center }
    }

    fn part_markers(&self, cov: &[Coverage]) -> Vec<Marker> {
        let mesh = self.subject.mesh;
        let np = mesh.part_ids.len();
        let mut count = vec![0u32; np];
        let mut sum = vec![[0.0f64; 3]; np];
        for (v, &part) in mesh.vertex_part.iter().enumerate() {
            if let (Some(c), Some(p)) = (count.get_mut(part as usize), self.positions.get(v)) {
                *c += 1;
                for a in 0..3 {
                    sum[part as usize][a] += f64::from(p[a]);
                }
            }
        }
        let table: BTreeMap<&str, usize> = mesh.part_ids.iter().enumerate().map(|(i, s)| (s.as_str(), i)).collect();
        let mut out = Vec::new();
        for (i, name) in mesh.part_ids.iter().enumerate() {
            if count[i] == 0 {
                continue;
            }
            let mean = [(sum[i][0] / f64::from(count[i])) as f32, (sum[i][1] / f64::from(count[i])) as f32, (sum[i][2] / f64::from(count[i])) as f32];
            let color = part_color(name);
            let (pixel, world, visible) = match cov[i].anchor {
                Some((x, y)) => {
                    let hit = self.cast([x as f32 + 0.5, y as f32 + 0.5], &|p| p as usize == i);
                    ([x as f32, y as f32], hit.map_or(mean, |h| h.point), true)
                }
                None => (self.project(mean).unwrap_or([-1.0, -1.0]), mean, false),
            };
            let parent = {
                let mut cur = name.as_str();
                let mut found = None;
                while let Some(k) = cur.rfind('/') {
                    cur = &cur[..k];
                    if table.contains_key(cur) {
                        found = Some(cur.to_string());
                        break;
                    }
                }
                found
            };
            let info = self.part_info(name, i, count[i], cov[i].count, parent);
            out.push(Marker {
                code: format!("P{i}"),
                kind: MarkerKind::Part,
                name: name.clone(),
                world,
                pixel,
                in_image: self.in_image(pixel) && (visible || self.project(mean).is_some()),
                visible,
                info,
                color,
                lines: Vec::new(),
                short: abbreviate(name, 18),
                part: Some(name.clone()),
                label: None,
            });
        }
        out
    }

    fn part_info(&self, name: &str, _index: usize, vertices: u32, pixels: u64, parent: Option<String>) -> Value {
        let design_part = self.subject.design.and_then(|d| d.plan.parts.iter().find(|(id, _)| id.as_str() == name).map(|(_, p)| p));
        let (level, class) = match design_part {
            Some(p) => (p.level.name().to_string(), p.class.name().to_string()),
            None => match crate::critique::design::sanitise(name) {
                Some(id) => {
                    let (l, c) = crate::critique::design::classify(&id);
                    (l.name().to_string(), c.name().to_string())
                }
                None => ("secondary".to_string(), "trunk".to_string()),
            },
        };
        let mut info = json!({
            "level": level, "class": class, "vertices": vertices, "visible_pixels": pixels, "parent": parent,
        });
        if let Some(g) = self.subject.analysis.and_then(|a| a.part(name)) {
            info["area"] = json!(r4(g.area));
            info["bounds_min"] = json!(g.bounds_min.map(r4));
            info["bounds_max"] = json!(g.bounds_max.map(r4));
            info["extents"] = json!(g.extents.map(r4));
            info["flatness"] = json!(r3(g.flatness));
            info["roundness"] = json!(r3(g.roundness));
            info["elongation"] = json!(r3(g.elongation));
            info["thickness_median"] = json!(r4(g.thickness.median));
            info["thickness_ratio"] = json!(r3(g.thickness_ratio));
        }
        if let Some(p) = design_part {
            info["module"] = serde_json::to_value(&p.module).unwrap_or(Value::Null);
            info["protected"] = json!(p.protected);
            info["params"] = Value::Array(
                p.params
                    .iter()
                    .map(|(k, v)| {
                        json!({
                            "name": k, "value": r4(v.value), "unit": serde_json::to_value(v.unit).unwrap_or(Value::Null),
                            "source": serde_json::to_value(&v.source).unwrap_or(Value::Null),
                        })
                    })
                    .collect(),
            );
        }
        info
    }

    /// A marker for a world point that is on or near the surface or inside the body.
    #[allow(clippy::too_many_arguments)]
    fn point_marker(
        &self,
        code: String,
        kind: MarkerKind,
        name: String,
        world: [f32; 3],
        mut info: Value,
        part: Option<String>,
        short: String,
    ) -> Option<Marker> {
        let pixel = self.project(world)?;
        let in_image = self.in_image(pixel);
        let hidden_by = if in_image { self.occluded_by(world, pixel) } else { 0.0 };
        let visible = in_image && hidden_by <= OCCLUSION_TOLERANCE * self.diagonal;
        info["occluded_by"] = json!(r4(hidden_by));
        info["part"] = json!(part);
        Some(Marker { code, kind, name, world, pixel, in_image, visible, info, color: kind.color(), lines: Vec::new(), short, part, label: None })
    }

    fn landmark_markers(&self) -> Vec<Marker> {
        let graph = self.subject.graph;
        let mut out = Vec::new();
        for (i, (name, lm)) in graph.landmarks.iter().enumerate() {
            let bone = graph.node(&lm.node).and_then(|n| n.segments.get(lm.segment as usize)).and_then(|s| self.subject.rig.bone_index(&s.id));
            let world = self.skin_point(bone, lm.position);
            let part = self.owner(&lm.node, world);
            let info = json!({ "node": lm.node, "segment": lm.segment, "bone": bone.map(|b| self.subject.rig.bones[b].id.clone()) });
            if let Some(m) = self.point_marker(format!("L{i}"), MarkerKind::Landmark, name.clone(), world, info, part, abbreviate(name, 18)) {
                out.push(m);
            }
        }
        out
    }

    fn joint_markers(&self) -> Vec<Marker> {
        let rig = self.subject.rig;
        let mut out = Vec::new();
        for (i, bone) in rig.bones.iter().enumerate() {
            let bind = [bone.bind_world[12], bone.bind_world[13], bone.bind_world[14]];
            let world = self.skin_point(Some(i), bind);
            let part = if bone.node.is_empty() { None } else { self.owner(&bone.node, world) };
            let info = json!({
                "role": bone.role, "joint": serde_json::to_value(bone.joint.kind).unwrap_or(Value::Null),
                "parent": bone.parent.and_then(|p| rig.bones.get(p as usize)).map(|p| p.id.clone()),
                "node": bone.node, "min_deg": bone.joint.min_deg, "max_deg": bone.joint.max_deg,
            });
            if let Some(m) = self.point_marker(format!("J{i}"), MarkerKind::Joint, bone.id.clone(), world, info, part, abbreviate(&bone.id, 18)) {
                out.push(m);
            }
        }
        out
    }

    fn station_markers(&self) -> Vec<Marker> {
        let graph = self.subject.graph;
        let Some(form) = &graph.form else { return Vec::new() };
        let mut out = Vec::new();
        let mut n = 0usize;
        for chain in &form.chains {
            let mut stations: Vec<(&String, &u32)> = chain.stations.iter().collect();
            stations.sort_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(b.0)));
            for (name, &index) in stations {
                let code = format!("S{n}");
                n += 1;
                let Some(s) = chain.sections.get(index as usize) else { continue };
                let bone = self.nearest_bone(&chain.nodes, s.center);
                let center = self.skin_point(bone, s.center);
                let part = if name.contains("neck") {
                    Some("body/neck".to_string())
                } else {
                    known_part(&chain.id).or_else(|| chain.nodes.first().and_then(|n| self.owner(n, center)))
                };
                let full = format!("{}/{name}", chain.id);
                let info = json!({
                    "chain": chain.id, "station": name, "section": index,
                    "half_width": r4(s.half_width), "top": r4(s.top), "bottom": r4(s.bottom),
                    "round_top": r3(s.round_top), "round_bottom": r3(s.round_bottom),
                    "taper_top": r3(s.taper_top), "taper_bottom": r3(s.taper_bottom), "plane": r3(s.plane),
                    "tangent": s.tangent, "up": s.up,
                });
                let Some(mut m) = self.point_marker(code, MarkerKind::Station, full, center, info, part, abbreviate(&format!("{}/{name}", chain.id), 18))
                else {
                    continue;
                };
                // The section's extent: its height along `up` and its width across.
                let side = cross3(s.tangent, s.up);
                let side_len = len3(side).max(1e-6);
                let at = |along: [f32; 3], k: f32| self.skin_point(bone, [s.center[0] + along[0] * k, s.center[1] + along[1] * k, s.center[2] + along[2] * k]);
                let ends = [(at(s.up, s.top), at(s.up, -s.bottom)), (at(side, s.half_width / side_len), at(side, -s.half_width / side_len))];
                for (a, b) in ends {
                    if let (Some(pa), Some(pb)) = (self.project(a), self.project(b)) {
                        m.lines.push((pa, pb));
                    }
                }
                out.push(m);
            }
        }
        out
    }

    /// The bone of the segment closest to `p`, among the segments of `nodes`.
    fn nearest_bone(&self, nodes: &[String], p: [f32; 3]) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for id in nodes {
            let Some(node) = self.subject.graph.node(id) else { continue };
            for seg in &node.segments {
                let (a, b) = (seg.start, seg.end);
                let ab = sub3(b, a);
                let l2 = dot3(ab, ab).max(1e-12);
                let t = (dot3(sub3(p, a), ab) / l2).clamp(0.0, 1.0);
                let q = [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t];
                let d = dot3(sub3(p, q), sub3(p, q));
                if best.is_none_or(|(bd, _)| d < bd) {
                    if let Some(bone) = self.subject.rig.bone_index(&seg.id) {
                        best = Some((d, bone));
                    }
                }
            }
        }
        best.map(|b| b.1)
    }

    fn relation_markers(&self, design: &CreatureDesign, parts: &[Marker]) -> Vec<Marker> {
        let by_name: BTreeMap<&str, &Marker> = parts.iter().map(|m| (m.name.as_str(), m)).collect();
        let mut out = Vec::new();
        for (i, rel) in design.plan.relations.iter().enumerate() {
            let (Some(a), Some(b)) = (by_name.get(rel.a.as_str()), by_name.get(rel.b.as_str())) else { continue };
            let mid = [(a.pixel[0] + b.pixel[0]) / 2.0, (a.pixel[1] + b.pixel[1]) / 2.0];
            let world = [(a.world[0] + b.world[0]) / 2.0, (a.world[1] + b.world[1]) / 2.0, (a.world[2] + b.world[2]) / 2.0];
            let kind = rel.kind.name();
            let info = json!({
                "id": rel.id.to_string(), "relation": kind, "a": rel.a.as_str(), "b": rel.b.as_str(),
                "data": serde_json::to_value(&rel.kind).unwrap_or(Value::Null),
                "from": a.code, "to": b.code, "ends": [rel.a.as_str(), rel.b.as_str()],
            });
            out.push(Marker {
                code: format!("R{i}"),
                kind: MarkerKind::Relation,
                name: rel.id.to_string(),
                world,
                pixel: mid,
                in_image: a.in_image && b.in_image,
                visible: a.visible && b.visible,
                info,
                color: MarkerKind::Relation.color(),
                lines: vec![(a.pixel, b.pixel)],
                short: relation_abbreviation(kind),
                part: None,
                label: None,
            });
        }
        out
    }

    /// What is at pixel `(x, y)`: the part under it, its surface point and the nearest landmarks,
    /// joints and stations.
    pub fn locate(&self, x: i64, y: i64) -> Value {
        let mesh = self.subject.mesh;
        let inside = x >= 0 && y >= 0 && x < i64::from(self.view.width) && y < i64::from(self.view.height);
        let part = self.part_at(x, y);
        let near = if part.is_none() { self.part_near(x, y) } else { None };
        let centre = [x as f32 + 0.5, y as f32 + 0.5];
        let hit = match part {
            Some(i) => self.cast(centre, &|p| p as usize == i).or_else(|| self.cast(centre, &|_| true)),
            None => self.cast(centre, &|_| true),
        };
        let name = part.and_then(|i| mesh.part_ids.get(i)).cloned();
        let info = name.as_ref().map(|n| self.part_info(n, 0, 0, 0, None));
        let world = hit.as_ref().map(|h| h.point);
        let surface_part = hit.as_ref().and_then(|h| mesh.part_ids.get(h.part as usize)).cloned();

        let opts = Options { kinds: vec![MarkerKind::Landmark, MarkerKind::Joint, MarkerKind::Station], filter: None };
        let all = self.markers(&opts).markers;
        let mut nearest = serde_json::Map::new();
        for kind in [MarkerKind::Landmark, MarkerKind::Joint, MarkerKind::Station] {
            let mut list: Vec<(f32, &Marker)> = all
                .iter()
                .filter(|m| m.kind == kind && m.in_image)
                .map(|m| (((m.pixel[0] - centre[0]).powi(2) + (m.pixel[1] - centre[1]).powi(2)).sqrt(), m))
                .collect();
            list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.code.cmp(&b.1.code)));
            nearest.insert(
                kind.set_name().to_string(),
                Value::Array(
                    list.into_iter()
                        .take(3)
                        .map(|(d, m)| {
                            json!({
                                "code": m.code, "name": m.name, "pixel": [r2(m.pixel[0]), r2(m.pixel[1])],
                                "distance_px": r2(d),
                                "distance_m": world.map(|w| r4(len3(sub3(w, m.world)))),
                                "visible": m.visible,
                            })
                        })
                        .collect(),
                ),
            );
        }
        json!({
            "pixel": [x, y], "in_image": inside, "part": name, "part_index": part, "part_info": info,
            "nearby_part": near.and_then(|i| mesh.part_ids.get(i)).cloned(),
            "surface_part": surface_part,
            "world": world.map(|w| [r4(w[0]), r4(w[1]), r4(w[2])]),
            "distance_from_camera": hit.as_ref().map(|h| r4(h.t)),
            "nearest": Value::Object(nearest),
        })
    }
}

// --------------------------------------------------------------------------- label text

fn relation_abbreviation(kind: &str) -> String {
    match kind {
        "attached_to" => "ATT",
        "emerges_from" => "EMG",
        "articulates_with" => "ART",
        "flows_into" => "FLW",
        "overlaps" => "OVL",
        "encloses" => "ENC",
        "supports" => "SUP",
        "deforms_with" => "DEF",
        "mirrors" => "MIR",
        "tapers_toward" => "TPR",
        "aligns_with" => "ALN",
        "continues_from" => "CNT",
        "proportional_to" => "PRP",
        other => return other.chars().take(3).collect::<String>().to_ascii_uppercase(),
    }
    .to_string()
}

/// A path segment without its `limb.` prefix and with `.left`/`.right` as `.L`/`.R`.
fn compact_segment(seg: &str) -> String {
    let s = seg.strip_prefix("limb.").unwrap_or(seg);
    if let Some(stem) = s.strip_suffix(".left") {
        format!("{stem}.L")
    } else if let Some(stem) = s.strip_suffix(".right") {
        format!("{stem}.R")
    } else {
        s.to_string()
    }
}

/// A short form of a path id that stays unambiguous: `limb.fore.left/paw/claw.2` is
/// `fore.L/paw/claw.2`. When that is longer than `max` characters the segment that names the side
/// is kept with the last one (`fore.L/claw.2`), then the last segment alone, then its end behind `~`.
pub fn abbreviate(name: &str, max: usize) -> String {
    let segments: Vec<String> = name.split('/').map(compact_segment).collect();
    let fits = |s: &str| s.chars().count() <= max;
    let all = segments.join("/");
    if fits(&all) {
        return all;
    }
    let last = segments.last().cloned().unwrap_or_default();
    if let Some(sided) = segments.iter().take(segments.len() - 1).find(|s| s.ends_with(".L") || s.ends_with(".R")) {
        let s = format!("{sided}/{last}");
        if fits(&s) {
            return s;
        }
    }
    if fits(&last) {
        return last;
    }
    let tail: String = last.chars().rev().take(max.saturating_sub(1)).collect::<Vec<_>>().into_iter().rev().collect();
    format!("~{tail}")
}

fn label_text(m: &Marker, mode: LabelMode) -> String {
    match mode {
        LabelMode::Full => format!("{} {}", m.code, if m.kind == MarkerKind::Relation { m.short.clone() } else { m.name.clone() }),
        LabelMode::Short => format!("{} {}", m.code, m.short),
        LabelMode::Codes => m.code.clone(),
    }
}

// --------------------------------------------------------------------------- label layout

/// What a label has to say and where it points.
#[derive(Clone, Debug)]
pub struct LabelSpec {
    pub anchor: [f32; 2],
    pub text: String,
    pub code: String,
}

/// Integer text scale for an image: 1 up to 899 px on the long side, 2 above.
pub fn text_scale(width: u32, height: u32) -> u32 {
    if width.max(height) >= 900 {
        2
    } else {
        1
    }
}

/// Radius of the marker discs at a text scale.
pub fn disc_radius(scale: u32) -> i64 {
    2 + i64::from(scale)
}

const LABEL_PAD: i32 = 2;

/// Place one label per spec, pushed radially outward from `center`.
///
/// Labels are placed in order of the angle of their anchor around `center` (ties by index). Each
/// takes the first free spot on a ladder of growing radii and a fan of angles around its outward
/// direction; a spot is free when the label stays inside the image, overlaps no placed label and
/// covers no marker. When no spot fits the full text, the code alone is tried; when that does
/// not fit either, the marker gets no label (`None`). Placed rectangles never overlap.
pub fn layout_labels(specs: &[LabelSpec], size: (u32, u32), scale: u32, center: [f32; 2]) -> Vec<Option<PlacedLabel>> {
    let (iw, ih) = (size.0 as i32, size.1 as i32);
    let scale = scale.max(1) as i32;
    let disc = disc_radius(scale as u32) as i32;
    let anchor_rects: Vec<Rect> = specs
        .iter()
        .map(|s| Rect { x: s.anchor[0].floor() as i32 - disc - 1, y: s.anchor[1].floor() as i32 - disc - 1, w: 2 * disc + 3, h: 2 * disc + 3 })
        .collect();
    let mut order: Vec<usize> = (0..specs.len()).collect();
    let angle = |i: usize| (specs[i].anchor[1] - center[1]).atan2(specs[i].anchor[0] - center[0]);
    order.sort_by(|&a, &b| angle(a).total_cmp(&angle(b)).then(a.cmp(&b)));

    let mut placed: Vec<Rect> = Vec::new();
    let mut out: Vec<Option<PlacedLabel>> = vec![None; specs.len()];
    let h = 7 * scale + 2 * LABEL_PAD;
    let free = |rect: &Rect, placed: &[Rect], avoid_anchors: bool| {
        let padded = Rect { x: rect.x - 1, y: rect.y - 1, w: rect.w + 2, h: rect.h + 2 };
        let blocked = placed.iter().any(|r| r.overlaps(&padded)) || (avoid_anchors && anchor_rects.iter().any(|r| r.overlaps(rect)));
        !blocked
    };
    let fan: Vec<f32> = (0..=9).flat_map(|k| if k == 0 { vec![0.0] } else { vec![20.0 * k as f32, -20.0 * k as f32] }).collect();
    for &i in &order {
        let s = &specs[i];
        let mut dir = [s.anchor[0] - center[0], s.anchor[1] - center[1]];
        let dl = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
        dir = if dl < 1e-3 { [0.0, -1.0] } else { [dir[0] / dl, dir[1] / dl] };
        'modes: for (text, code_only) in [(s.text.as_str(), false), (s.code.as_str(), true)] {
            if code_only && s.text == s.code {
                break;
            }
            let w = text_width(text, scale as u32) as i32 + 2 * LABEL_PAD;
            if w > iw || h > ih {
                continue;
            }
            let commit = |rect: Rect, placed: &mut Vec<Rect>, out: &mut Vec<Option<PlacedLabel>>| {
                placed.push(rect.clone());
                out[i] = Some(PlacedLabel { rect, text: text.to_string(), code_only });
            };
            // Radially outward from the creature, on a ladder of radii and a fan of angles.
            for k in 0..28 {
                let radius = (disc + 4 * scale) as f32 + k as f32 * (h as f32 / 2.0 + 1.0);
                for &deg in &fan {
                    let (sn, cs) = deg.to_radians().sin_cos();
                    let d = [dir[0] * cs - dir[1] * sn, dir[0] * sn + dir[1] * cs];
                    let p = [s.anchor[0] + d[0] * radius, s.anchor[1] + d[1] * radius];
                    let x = if d[0] > 0.35 {
                        p[0]
                    } else if d[0] < -0.35 {
                        p[0] - w as f32
                    } else {
                        p[0] - w as f32 / 2.0
                    };
                    let y = if d[1] > 0.35 {
                        p[1]
                    } else if d[1] < -0.35 {
                        p[1] - h as f32
                    } else {
                        p[1] - h as f32 / 2.0
                    };
                    let rect = Rect { x: (x.round() as i32).clamp(0, (iw - w).max(0)), y: (y.round() as i32).clamp(0, (ih - h).max(0)), w, h };
                    if free(&rect, &placed, true) {
                        commit(rect, &mut placed, &mut out);
                        break 'modes;
                    }
                }
            }
            // Stack in the left or right margin, on the side of the anchor, nearest row first;
            // first keeping clear of the markers, then allowed over them (the leader line shows the way).
            let left_first = s.anchor[0] < iw as f32 / 2.0;
            for avoid in [true, false] {
                for left in [left_first, !left_first] {
                    let x = if left { 0 } else { (iw - w).max(0) };
                    let rows = (ih / (h + 1)).max(1);
                    let home = ((s.anchor[1] as i32) / (h + 1)).clamp(0, rows - 1);
                    for step in 0..rows {
                        for row in [home - step, home + step] {
                            if !(0..rows).contains(&row) {
                                continue;
                            }
                            let rect = Rect { x, y: row * (h + 1), w, h };
                            if free(&rect, &placed, avoid) {
                                commit(rect, &mut placed, &mut out);
                                break 'modes;
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Lay out the labels of the drawn markers of `annotation` for an image of the given size.
pub fn place_labels(annotation: &mut Annotation, width: u32, height: u32, mode: LabelMode, show_hidden: bool) {
    let scale = text_scale(width, height);
    let drawn: Vec<usize> = (0..annotation.markers.len()).filter(|&i| annotation.markers[i].drawn(show_hidden)).collect();
    let specs: Vec<LabelSpec> = drawn
        .iter()
        .map(|&i| {
            let m = &annotation.markers[i];
            LabelSpec { anchor: anchor_of(m), text: label_text(m, mode), code: m.code.clone() }
        })
        .collect();
    let placed = layout_labels(&specs, (width, height), scale, annotation.center);
    for m in &mut annotation.markers {
        m.label = None;
    }
    for (&i, p) in drawn.iter().zip(placed) {
        annotation.markers[i].label = p;
    }
}

fn anchor_of(m: &Marker) -> [f32; 2] {
    if m.kind == MarkerKind::Part {
        [m.pixel[0] + 0.5, m.pixel[1] + 0.5]
    } else {
        m.pixel
    }
}

// --------------------------------------------------------------------------- drawing

const INK: [u8; 4] = [14, 16, 20, 255];

fn with_alpha(c: [u8; 3], a: u8) -> [u8; 4] {
    [c[0], c[1], c[2], a]
}

/// Paint the markers, leader lines and labels of `annotation` over a render of the same view and
/// append the legend (code -> full id) below it when labels are not already full ids.
pub fn draw_overlay(image: &TextureImage, annotation: &Annotation, mode: LabelMode, show_hidden: bool) -> TextureImage {
    let mut img = image.clone();
    let scale = text_scale(image.width, image.height);
    let r = disc_radius(scale);
    let drawn: Vec<&Marker> = annotation.markers.iter().filter(|m| m.drawn(show_hidden)).collect();

    // Strokes: relation lines and station extents, under everything else.
    for m in &drawn {
        let a = if m.visible { 215 } else { 120 };
        for (p, q) in &m.lines {
            draw_line(&mut img, p[0].floor() as i64, p[1].floor() as i64, q[0].floor() as i64, q[1].floor() as i64, with_alpha(m.color, a));
        }
    }
    // Leaders.
    for m in &drawn {
        if let Some(l) = &m.label {
            let [ax, ay] = anchor_of(m);
            let qx = ax.clamp(l.rect.x as f32, (l.rect.x + l.rect.w) as f32);
            let qy = ay.clamp(l.rect.y as f32, (l.rect.y + l.rect.h) as f32);
            draw_line(&mut img, ax.floor() as i64, ay.floor() as i64, qx.floor() as i64, qy.floor() as i64, [14, 16, 20, 230]);
        }
    }
    // Discs and rings.
    for m in &drawn {
        let (cx, cy) = (m.pixel[0].floor() as i64, m.pixel[1].floor() as i64);
        match (m.kind, m.visible) {
            (MarkerKind::Relation, _) => {
                fill_disc(&mut img, cx, cy, r - 1, INK);
                fill_disc(&mut img, cx, cy, (r - 2).max(1), with_alpha(m.color, 255));
            }
            (MarkerKind::Station, vis) => {
                draw_ring(&mut img, cx, cy, r + 3, INK);
                draw_ring(&mut img, cx, cy, r + 2, with_alpha(m.color, if vis { 255 } else { 150 }));
            }
            (_, true) => {
                fill_disc(&mut img, cx, cy, r + 1, INK);
                fill_disc(&mut img, cx, cy, r, with_alpha(m.color, 255));
            }
            (_, false) => {
                draw_ring(&mut img, cx, cy, r + 1, [14, 16, 20, 150]);
                draw_ring(&mut img, cx, cy, r, with_alpha(m.color, 170));
            }
        }
    }
    // Labels.
    let s = scale as i64;
    for m in &drawn {
        let Some(l) = &m.label else { continue };
        let (x, y) = (i64::from(l.rect.x), i64::from(l.rect.y));
        fill_rect(&mut img, x, y, x + i64::from(l.rect.w), y + i64::from(l.rect.h), [14, 16, 20, 205]);
        fill_rect(&mut img, x, y, x + s.max(1), y + i64::from(l.rect.h), with_alpha(m.color, 255));
        let text = if m.visible { [244, 244, 240, 255] } else { [170, 175, 182, 255] };
        draw_text(&mut img, x + i64::from(LABEL_PAD) + s, y + i64::from(LABEL_PAD), &l.text, scale, text);
    }

    // Legend.
    let entries: Vec<(&Marker, String)> = drawn
        .iter()
        .filter(|m| mode != LabelMode::Full || m.label.as_ref().is_none_or(|l| l.code_only))
        .map(|m| (*m, format!("{} {}", m.code, m.name)))
        .collect();
    if entries.is_empty() {
        return img;
    }
    let line_h = 7 * s + 3 * s;
    let pad = 3 * s;
    let col_w = entries.iter().map(|(_, t)| i64::from(text_width(t, scale))).max().unwrap_or(0) + 2 * pad;
    let cols = (i64::from(img.width) / col_w.max(1)).max(1);
    let max_rows = ((i64::from(img.height) / 3) / line_h).max(3);
    let mut shown = entries.len() as i64;
    let mut rows = (shown + cols - 1) / cols;
    let mut truncated = 0;
    if rows > max_rows {
        shown = max_rows * cols - 1;
        truncated = entries.len() as i64 - shown;
        rows = max_rows;
    }
    let legend_h = (rows * line_h + 2 * pad) as u32;
    let mut out = extend_down(&img, legend_h, [18, 20, 24, 255]);
    let top = i64::from(img.height);
    for (k, (m, text)) in entries.iter().enumerate().take(shown as usize) {
        let (col, row) = (k as i64 % cols, k as i64 / cols);
        let (x, y) = (pad + col * col_w, top + pad + row * line_h);
        let code_w = i64::from(text_width(&m.code, scale));
        draw_text(&mut out, x, y, &m.code, scale, with_alpha(m.color, 255));
        draw_text(&mut out, x + code_w + 6 * s, y, &text[m.code.len() + 1..], scale, [214, 218, 224, 255]);
    }
    if truncated > 0 {
        let k = shown;
        let (col, row) = (k % cols, k / cols);
        draw_text(&mut out, pad + col * col_w, top + pad + row * line_h, &format!("+{truncated} MORE IN THE MANIFEST"), scale, [255, 200, 120, 255]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Anchors on an ellipse of `n` points around the middle of a 1024 px image.
    fn ring(n: usize) -> Vec<LabelSpec> {
        (0..n)
            .map(|i| {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                let anchor = [512.0 + 230.0 * a.cos() + 40.0 * (3.0 * a).sin(), 512.0 + 150.0 * a.sin()];
                LabelSpec { anchor, text: format!("P{i} fore.L/paw/claw.{}", i % 5), code: format!("P{i}") }
            })
            .collect()
    }

    #[test]
    fn labels_never_overlap_and_stay_inside_the_image() {
        for n in [12usize, 60, 140, 400] {
            let specs = ring(n);
            let placed = layout_labels(&specs, (1024, 1024), 2, [512.0, 512.0]);
            assert_eq!(placed.len(), n);
            let rects: Vec<&Rect> = placed.iter().flatten().map(|p| &p.rect).collect();
            assert!(!rects.is_empty(), "{n}: nothing was placed");
            for (i, a) in rects.iter().enumerate() {
                assert!(a.x >= 0 && a.y >= 0 && a.x + a.w <= 1024 && a.y + a.h <= 1024, "{a:?} leaves the image");
                for b in &rects[i + 1..] {
                    assert!(!a.overlaps(b), "{n}: {a:?} overlaps {b:?}");
                }
            }
            if n <= 60 {
                assert!(placed.iter().all(Option::is_some), "{n}: every label fits");
                assert!(placed.iter().flatten().all(|p| !p.code_only), "{n}: full labels fit");
            }
        }
    }
}
