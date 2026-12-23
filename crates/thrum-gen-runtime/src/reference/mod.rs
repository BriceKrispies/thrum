//! Reference images with hand-placed landmarks (`ontogen.reference/1`), their silhouette masks and
//! the 2D measures a matched-camera comparison reads (docs/authoring.md, "Matching a reference").
//!
//! * [`Reference`]: the annotation file next to an image: image path and size, the silhouette rule,
//!   an optional head region and landmarks with pixel positions, visibility and fit weights.
//! * [`Mask`]: a binary image with the deterministic figure rule, polygon rasterisation, IoU and
//!   outlines.
//! * [`fit`]: the deterministic camera solver.
//! * [`contour`]: the head's outline as named segments and its distance to a model's.

pub mod contour;
pub mod fit;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thrum_gen_core::{OntogenError, Result, TextureImage};
use thrum_gen_render::CameraSpec;

/// Schema id of a reference annotation file.
pub const REFERENCE_SCHEMA: &str = "ontogen.reference/1";
/// Schema id of a solved camera file written by `reference fit`.
pub const CAMERA_SCHEMA: &str = "ontogen.camera/1";
/// The only silhouette rule defined so far.
pub const RULE_BORDER_FLOOD_CHROMA: &str = "border_flood_chroma";

fn one() -> f64 {
    1.0
}
fn yes() -> bool {
    true
}

/// One landmark placed in the reference image.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RefLandmark {
    /// The anatomy-graph landmark name (`eye.left.centre`, `nose.tip`, ...).
    pub name: String,
    /// Pixel position, x to the right, y downwards.
    pub pixel: [f64; 2],
    /// False when the point is hidden behind other form; its pixel is then only an estimate.
    #[serde(default = "yes")]
    pub visible: bool,
    /// Weight in a fit; 0 leaves the point out of it.
    #[serde(default = "one")]
    pub weight: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `body` marks a body anchor; absent or anything else is a face landmark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl RefLandmark {
    pub fn is_body(&self) -> bool {
        self.group.as_deref() == Some("body")
    }
}

/// How the figure is told from the background.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SilhouetteRule {
    /// [`RULE_BORDER_FLOOD_CHROMA`].
    pub rule: String,
    /// A pixel is a background candidate when `red - blue` is at most this.
    pub max_background_r_minus_b: i32,
    #[serde(default)]
    pub description: String,
}

/// A polygon around the head, in reference pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeadRegion {
    #[serde(default)]
    pub description: String,
    pub polygon: Vec<[f64; 2]>,
}

/// The annotation file of one reference image.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reference {
    pub schema: String,
    /// Path of the image, relative to the annotation file.
    pub image: String,
    pub size: [u32; 2],
    #[serde(default)]
    pub notes: Vec<String>,
    pub silhouette: SilhouetteRule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_region: Option<HeadRegion>,
    /// Named segments of the head's outline, for `reference compare`'s contour comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_contour: Option<contour::HeadContour>,
    pub landmarks: Vec<RefLandmark>,
    /// Where the file was read from; not part of the file.
    #[serde(skip)]
    pub source: PathBuf,
}

impl Reference {
    /// Reads and checks an annotation file.
    pub fn load(path: &Path) -> Result<Reference> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| OntogenError::new("reference.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
        let mut r: Reference = serde_json::from_str(&text).map_err(|e| {
            OntogenError::new("reference.parse", format!("`{}` is not an `{REFERENCE_SCHEMA}` file: {e}", path.display())).subject(path.display().to_string())
        })?;
        if r.schema != REFERENCE_SCHEMA {
            return Err(OntogenError::new("reference.schema", format!("`{}` has schema `{}`, expected `{REFERENCE_SCHEMA}`", path.display(), r.schema))
                .subject(path.display().to_string()));
        }
        if r.silhouette.rule != RULE_BORDER_FLOOD_CHROMA {
            return Err(OntogenError::new("reference.schema", format!("unknown silhouette rule `{}`", r.silhouette.rule))
                .subject(path.display().to_string())
                .hint(format!("the only rule is `{RULE_BORDER_FLOOD_CHROMA}`")));
        }
        if r.size[0] == 0 || r.size[1] == 0 {
            return Err(OntogenError::new("reference.schema", "`size` must be positive").subject(path.display().to_string()));
        }
        r.source = path.to_path_buf();
        Ok(r)
    }

    /// Absolute-or-relative path of the image file.
    pub fn image_path(&self) -> PathBuf {
        self.source.parent().map_or_else(|| PathBuf::from(&self.image), |d| d.join(&self.image))
    }

    /// Decodes the image and checks it has the declared size.
    pub fn load_image(&self) -> Result<TextureImage> {
        let path = self.image_path();
        let bytes = std::fs::read(&path)
            .map_err(|e| OntogenError::new("io.read_failed", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
        let image = thrum_gen_export::decode_png(&bytes)?;
        if [image.width, image.height] != self.size {
            return Err(OntogenError::new(
                "reference.size",
                format!("`{}` is {}x{}, the annotation says {}x{}", path.display(), image.width, image.height, self.size[0], self.size[1]),
            )
            .subject(path.display().to_string()));
        }
        Ok(image)
    }

    /// The landmark called `name`.
    pub fn landmark(&self, name: &str) -> Option<&RefLandmark> {
        self.landmarks.iter().find(|l| l.name == name)
    }

    /// The figure mask of `image` by this file's silhouette rule.
    pub fn figure_mask(&self, image: &TextureImage) -> Mask {
        figure_mask(image, self.silhouette.max_background_r_minus_b)
    }

    /// The head part of the figure: the figure inside the head region; `None` without a region.
    pub fn head_mask(&self, figure: &Mask) -> Option<Mask> {
        let region = self.head_region.as_ref()?;
        let poly = Mask::polygon(figure.width, figure.height, &region.polygon);
        Some(figure.and(&poly))
    }
}

/// A binary image.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub width: u32,
    pub height: u32,
    /// Row-major, one byte per pixel: 1 inside.
    pub data: Vec<u8>,
}

/// The deterministic figure rule: background candidates are pixels with `red - blue <= max_r_minus_b`;
/// the background is the candidates 4-connected to the image border; the figure is everything else,
/// so enclosed dark spots and gaps stay in the figure.
pub fn figure_mask(image: &TextureImage, max_r_minus_b: i32) -> Mask {
    let (w, h) = (image.width as usize, image.height as usize);
    let candidate = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        i32::from(image.rgba[i]) - i32::from(image.rgba[i + 2]) <= max_r_minus_b
    };
    let mut background = vec![false; w * h];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let seed = |x: usize, y: usize, background: &mut Vec<bool>, stack: &mut Vec<(usize, usize)>| {
        if candidate(x, y) && !background[y * w + x] {
            background[y * w + x] = true;
            stack.push((x, y));
        }
    };
    for x in 0..w {
        seed(x, 0, &mut background, &mut stack);
        seed(x, h - 1, &mut background, &mut stack);
    }
    for y in 0..h {
        seed(0, y, &mut background, &mut stack);
        seed(w - 1, y, &mut background, &mut stack);
    }
    while let Some((x, y)) = stack.pop() {
        if x > 0 {
            seed(x - 1, y, &mut background, &mut stack);
        }
        if x + 1 < w {
            seed(x + 1, y, &mut background, &mut stack);
        }
        if y > 0 {
            seed(x, y - 1, &mut background, &mut stack);
        }
        if y + 1 < h {
            seed(x, y + 1, &mut background, &mut stack);
        }
    }
    Mask { width: image.width, height: image.height, data: background.iter().map(|b| u8::from(!b)).collect() }
}

impl Mask {
    pub fn new(width: u32, height: u32) -> Mask {
        Mask { width, height, data: vec![0; (width * height) as usize] }
    }

    /// Pixels darker than mid grey in a black-on-white silhouette render (the `silhouette` pass).
    pub fn from_black_on_white(image: &TextureImage) -> Mask {
        let data = image.rgba.chunks_exact(4).map(|p| u8::from(u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]) < 3 * 128)).collect();
        Mask { width: image.width, height: image.height, data }
    }

    /// Pixels whose RGB equals `rgb` in `image`, or any of `colors`.
    pub fn from_colors(image: &TextureImage, colors: &[[u8; 3]]) -> Mask {
        let data = image.rgba.chunks_exact(4).map(|p| u8::from(colors.iter().any(|c| c[..] == p[..3]))).collect();
        Mask { width: image.width, height: image.height, data }
    }

    /// Even-odd fill of a polygon given in pixel coordinates; a pixel is inside when its centre is.
    pub fn polygon(width: u32, height: u32, poly: &[[f64; 2]]) -> Mask {
        let mut m = Mask::new(width, height);
        if poly.len() < 3 {
            return m;
        }
        for y in 0..height {
            let cy = f64::from(y) + 0.5;
            let mut xs: Vec<f64> = Vec::new();
            for i in 0..poly.len() {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                if (a[1] <= cy) != (b[1] <= cy) {
                    xs.push(a[0] + (cy - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.chunks_exact(2) {
                let from = (pair[0] - 0.5).ceil().max(0.0) as u32;
                let to = ((pair[1] - 0.5).floor() + 1.0).clamp(0.0, f64::from(width)) as u32;
                for x in from..to {
                    m.data[(y * width + x) as usize] = 1;
                }
            }
        }
        m
    }

    pub fn get(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && x < i64::from(self.width) && y < i64::from(self.height) && self.data[(y as u32 * self.width + x as u32) as usize] != 0
    }

    pub fn area(&self) -> u64 {
        self.data.iter().map(|v| u64::from(*v)).sum()
    }

    pub fn and(&self, other: &Mask) -> Mask {
        Mask { width: self.width, height: self.height, data: self.data.iter().zip(&other.data).map(|(a, b)| a & b).collect() }
    }

    /// Intersection over union with `other` (same size); 1 for two empty masks.
    pub fn iou(&self, other: &Mask) -> f64 {
        let (mut inter, mut union) = (0u64, 0u64);
        for (a, b) in self.data.iter().zip(&other.data) {
            inter += u64::from(a & b);
            union += u64::from(a | b);
        }
        if union == 0 {
            1.0
        } else {
            inter as f64 / union as f64
        }
    }

    /// Pixels inside the mask with a 4-neighbour outside it (or beyond the image edge).
    pub fn outline(&self) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for y in 0..self.height as i64 {
            for x in 0..self.width as i64 {
                if self.get(x, y) && !(self.get(x - 1, y) && self.get(x + 1, y) && self.get(x, y - 1) && self.get(x, y + 1)) {
                    out.push((x as u32, y as u32));
                }
            }
        }
        out
    }

    /// Bounding box `(x0, y0, x1, y1)`, upper bounds exclusive; `None` when empty.
    pub fn bounds(&self) -> Option<(u32, u32, u32, u32)> {
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for y in 0..self.height {
            for x in 0..self.width {
                if self.data[(y * self.width + x) as usize] != 0 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        (x1 > 0).then_some((x0, y0, x1, y1))
    }

    /// A difference map: white where both masks agree on inside, red where only `self` is inside,
    /// blue where only `other` is, dark grey outside both.
    pub fn difference_image(&self, other: &Mask) -> TextureImage {
        let mut img = TextureImage::new(self.width, self.height);
        for (i, (a, b)) in self.data.iter().zip(&other.data).enumerate() {
            let px = match (*a != 0, *b != 0) {
                (true, true) => [245, 245, 245, 255],
                (true, false) => [225, 60, 50, 255],
                (false, true) => [50, 110, 235, 255],
                (false, false) => [40, 40, 46, 255],
            };
            img.rgba[i * 4..i * 4 + 4].copy_from_slice(&px);
        }
        img
    }
}

/// The orbit form of a solved camera (see [`fit::Camera`]).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SolvedOrbit {
    pub target: [f64; 3],
    pub yaw_deg: f64,
    pub pitch_deg: f64,
    pub roll_deg: f64,
    pub fov_y_deg: f64,
    pub distance: f64,
    pub pan: [f64; 2],
}

/// What other commands read from a camera file (`ontogen.camera/1`) written by `reference fit`.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedCamera {
    /// The camera as an `explicit` render camera.
    pub spec: CameraSpec,
    /// Bone rotation overrides (degrees) of the solved head pose; empty without one.
    pub animation_overrides: BTreeMap<String, [f32; 3]>,
    pub orbit: SolvedOrbit,
    /// Size of the image the camera was solved for.
    pub width: u32,
    pub height: u32,
    /// State hash of the creature it was solved for.
    pub state_hash: Option<String>,
}

impl SolvedCamera {
    /// Reads and checks a camera file.
    pub fn load(path: &Path) -> Result<SolvedCamera> {
        let origin = path.display().to_string();
        let text =
            std::fs::read_to_string(path).map_err(|e| OntogenError::new("camera.read", format!("cannot read `{origin}`: {e}")).subject(origin.clone()))?;
        SolvedCamera::parse(&text, &origin)
    }

    /// Parses a camera file's text; `origin` names it in errors.
    pub fn parse(text: &str, origin: &str) -> Result<SolvedCamera> {
        let bad = |why: String| OntogenError::new("camera.parse", format!("`{origin}` is not a `{CAMERA_SCHEMA}` file: {why}")).subject(origin.to_string());
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| bad(e.to_string()))?;
        if v["schema"] != CAMERA_SCHEMA {
            return Err(bad(format!("schema is {}", v["schema"])).hint("write one with `reference fit`"));
        }
        let field = |name: &str| v.get(name).cloned().ok_or_else(|| bad(format!("`{name}` is missing")));
        Ok(SolvedCamera {
            spec: serde_json::from_value(field("spec")?).map_err(|e| bad(format!("`spec`: {e}")))?,
            animation_overrides: match v.get("animation_overrides") {
                Some(o) if !o.is_null() => serde_json::from_value(o.clone()).map_err(|e| bad(format!("`animation_overrides`: {e}")))?,
                _ => BTreeMap::new(),
            },
            orbit: serde_json::from_value(field("orbit")?).map_err(|e| bad(format!("`orbit`: {e}")))?,
            width: v["width"].as_u64().ok_or_else(|| bad("`width` is missing".into()))? as u32,
            height: v["height"].as_u64().ok_or_else(|| bad("`height` is missing".into()))? as u32,
            state_hash: v["creature"]["state_hash"].as_str().map(str::to_string),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_file_round_trips_its_spec_and_head_overrides() {
        let text = r#"{"schema":"ontogen.camera/1","width":64,"height":32,"creature":{"state_hash":"sha256:ab"},
            "orbit":{"target":[0,0.4,0.3],"yaw_deg":30,"pitch_deg":5,"roll_deg":-2,"fov_y_deg":28,"distance":0.8,"pan":[0.01,0]},
            "spec":{"explicit":{"position":[0.4,0.5,1.0],"target":[0,0.4,0.3],"up":[0,1,0],"projection":{"perspective":{"fov_y_deg":28}}}},
            "animation_overrides":{"head/skull":[1,2,3]}}"#;
        let c = SolvedCamera::parse(text, "test").expect("parses");
        assert!(matches!(c.spec, CameraSpec::Explicit { .. }));
        assert_eq!(c.animation_overrides["head/skull"], [1.0, 2.0, 3.0]);
        assert_eq!((c.width, c.height, c.state_hash.as_deref()), (64, 32, Some("sha256:ab")));
        let err = SolvedCamera::parse(r#"{"schema":"other/1"}"#, "test").expect_err("wrong schema");
        assert_eq!(err.code, "camera.parse");
    }
}
