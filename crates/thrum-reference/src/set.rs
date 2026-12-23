//! Persisted, editable reference data: views, their mask sources and their vector annotations.
//!
//! Annotations stay vector data in the set file. Nothing here flattens them into pixels.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thrum_core::camera::Camera;
use thrum_core::FORMAT_VERSION;

use crate::ReferenceError;

/// A set of reference views of one creature, stored as JSON next to its images.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReferenceSet {
    pub format_version: u32,
    pub id: String,
    pub views: Vec<ReferenceView>,
}

/// One reference image and the registered camera that should reproduce it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReferenceView {
    pub id: String,
    /// Image path, relative to the set file.
    pub image_path: String,
    pub width: u32,
    pub height: u32,
    /// The registered camera that should reproduce this view.
    pub camera: Camera,
    /// Overlay opacity in [0, 1].
    pub opacity: f32,
    pub mask: MaskSource,
    pub annotations: Vec<Annotation>,
}

/// How the foreground of a reference image is determined.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MaskSource {
    /// Foreground where alpha > threshold.
    Alpha { threshold: u8 },
    /// Foreground where the pixel differs from the background colour by more than `tolerance`
    /// in any channel.
    Background { color: [u8; 3], tolerance: u8 },
    /// Foreground inside the named closed contour annotation.
    Contour { annotation: String },
    /// A separate mask image, foreground where luma > 127.
    File { path: String },
}

/// A vector annotation on a view. Ids are unique within their view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: String,
    pub label: String,
    pub kind: AnnotationKind,
}

/// The kinds of vector annotation. All coordinates are pixels, origin top-left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnotationKind {
    /// A point. `target` names a 3D feature of the creature (an attachment or bone such as
    /// `nose_tip`).
    Landmark { pos: [f32; 2], target: Option<String> },
    /// A silhouette contour.
    Contour { points: Vec<[f32; 2]>, closed: bool },
    /// A curve or guide line.
    Guide { points: Vec<[f32; 2]> },
    /// The intended boundary of a named body part.
    Boundary { points: Vec<[f32; 2]>, part: String },
    /// A polygon marking an area that requires modification.
    Region { points: Vec<[f32; 2]>, note: String, part: Option<String> },
}

impl ReferenceSet {
    /// Loads a set file. Rejects any `format_version` other than the current one.
    pub fn load(path: &Path) -> Result<Self, ReferenceError> {
        let text = std::fs::read_to_string(path)?;
        let set: Self = serde_json::from_str(&text)?;
        if set.format_version != FORMAT_VERSION {
            return Err(ReferenceError::Invalid(format!("format version {} (expected {FORMAT_VERSION})", set.format_version)));
        }
        Ok(set)
    }

    /// Writes the set as pretty JSON.
    pub fn save(&self, path: &Path) -> Result<(), ReferenceError> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        std::fs::write(path, text)?;
        Ok(())
    }

    pub fn view(&self, id: &str) -> Option<&ReferenceView> {
        self.views.iter().find(|v| v.id == id)
    }

    pub fn view_mut(&mut self, id: &str) -> Option<&mut ReferenceView> {
        self.views.iter_mut().find(|v| v.id == id)
    }

    /// Replaces the annotation with the same id, or appends it when there is none.
    pub fn upsert_annotation(&mut self, view: &str, a: Annotation) -> Result<(), ReferenceError> {
        let v = self.view_mut(view).ok_or_else(|| ReferenceError::UnknownView(view.to_string()))?;
        match v.annotations.iter().position(|x| x.id == a.id) {
            Some(i) => v.annotations[i] = a,
            None => v.annotations.push(a),
        }
        Ok(())
    }

    /// Removes an annotation by id. Returns whether one was removed.
    pub fn remove_annotation(&mut self, view: &str, id: &str) -> Result<bool, ReferenceError> {
        let v = self.view_mut(view).ok_or_else(|| ReferenceError::UnknownView(view.to_string()))?;
        let before = v.annotations.len();
        v.annotations.retain(|a| a.id != id);
        Ok(v.annotations.len() != before)
    }

    /// Checks the set and returns every problem found, not just the first.
    ///
    /// Checks: unique view ids, opacity in [0, 1], unique annotation ids within a view, finite
    /// annotation coordinates, and that a `Contour` mask refers to an existing closed contour.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut problems = Vec::new();
        let mut view_ids = BTreeSet::new();
        for view in &self.views {
            if !view_ids.insert(view.id.as_str()) {
                problems.push(format!("duplicate view id `{}`", view.id));
            }
            if !(0.0..=1.0).contains(&view.opacity) {
                problems.push(format!("view `{}`: opacity {} outside [0, 1]", view.id, view.opacity));
            }
            let mut annotation_ids = BTreeSet::new();
            for a in &view.annotations {
                if !annotation_ids.insert(a.id.as_str()) {
                    problems.push(format!("view `{}`: duplicate annotation id `{}`", view.id, a.id));
                }
                if !kind_is_finite(&a.kind) {
                    problems.push(format!("view `{}`: annotation `{}` has non-finite points", view.id, a.id));
                }
            }
            if let MaskSource::Contour { annotation } = &view.mask {
                let closed_contour = view.annotations.iter().any(|a| a.id == *annotation && matches!(a.kind, AnnotationKind::Contour { closed: true, .. }));
                if !closed_contour {
                    problems.push(format!("view `{}`: contour mask refers to `{annotation}`, which is not a closed contour annotation", view.id));
                }
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    }
}

fn all_finite(points: &[[f32; 2]]) -> bool {
    points.iter().all(|p| p[0].is_finite() && p[1].is_finite())
}

fn kind_is_finite(kind: &AnnotationKind) -> bool {
    match kind {
        AnnotationKind::Landmark { pos, .. } => all_finite(std::slice::from_ref(pos)),
        AnnotationKind::Contour { points, .. }
        | AnnotationKind::Guide { points }
        | AnnotationKind::Boundary { points, .. }
        | AnnotationKind::Region { points, .. } => all_finite(points),
    }
}

#[cfg(test)]
pub(crate) fn sample_view(id: &str, mask: MaskSource, annotations: Vec<Annotation>) -> ReferenceView {
    ReferenceView { id: id.into(), image_path: format!("{id}.png"), width: 64, height: 48, camera: Camera::default(), opacity: 0.5, mask, annotations }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annotation(id: &str, kind: AnnotationKind) -> Annotation {
        Annotation { id: id.into(), label: format!("label {id}"), kind }
    }

    fn full_set() -> ReferenceSet {
        let outline = annotation("outline", AnnotationKind::Contour { points: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], closed: true });
        let all_kinds = vec![
            outline.clone(),
            annotation("nose", AnnotationKind::Landmark { pos: [3.0, 4.0], target: Some("nose_tip".into()) }),
            annotation("loose", AnnotationKind::Landmark { pos: [5.0, 6.0], target: None }),
            annotation("open", AnnotationKind::Contour { points: vec![[1.0, 1.0], [2.0, 2.0]], closed: false }),
            annotation("spine", AnnotationKind::Guide { points: vec![[0.0, 5.0], [20.0, 5.0]] }),
            annotation("back", AnnotationKind::Boundary { points: vec![[0.0, 1.0], [9.0, 1.0]], part: "torso".into() }),
            annotation("fix", AnnotationKind::Region { points: vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0]], note: "too thin".into(), part: Some("leg".into()) }),
            annotation("fix2", AnnotationKind::Region { points: vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0]], note: "bulge".into(), part: None }),
        ];
        ReferenceSet {
            format_version: FORMAT_VERSION,
            id: "creature".into(),
            views: vec![
                sample_view("side", MaskSource::Alpha { threshold: 128 }, all_kinds),
                sample_view("front", MaskSource::Background { color: [255, 255, 255], tolerance: 12 }, vec![]),
                sample_view("top", MaskSource::Contour { annotation: "outline".into() }, vec![outline]),
                sample_view("rear", MaskSource::File { path: "rear_mask.png".into() }, vec![]),
            ],
        }
    }

    #[test]
    fn json_round_trip_keeps_every_variant() {
        let set = full_set();
        let text = serde_json::to_string_pretty(&set).expect("serialize");
        let back: ReferenceSet = serde_json::from_str(&text).expect("parse");
        assert_eq!(back, set);
        assert!(back.validate().is_ok());
    }

    #[test]
    fn validate_rejects_duplicate_annotation_ids() {
        let mut set = full_set();
        let dup = annotation("nose", AnnotationKind::Guide { points: vec![[0.0, 0.0]] });
        set.views[0].annotations.push(dup);
        let problems = set.validate().expect_err("duplicate id must be rejected");
        assert!(problems.iter().any(|p| p.contains("duplicate annotation id")));
    }

    #[test]
    fn validate_rejects_contour_mask_with_missing_annotation() {
        let mut set = full_set();
        set.views[0].mask = MaskSource::Contour { annotation: "missing".into() };
        let problems = set.validate().expect_err("missing contour must be rejected");
        assert!(problems.iter().any(|p| p.contains("missing")));
    }

    #[test]
    fn validate_rejects_non_finite_points_and_bad_opacity() {
        let mut set = full_set();
        set.views[1].opacity = 1.5;
        set.views[1].annotations.push(annotation("bad", AnnotationKind::Guide { points: vec![[f32::NAN, 0.0]] }));
        let problems = set.validate().expect_err("must be rejected");
        assert!(problems.iter().any(|p| p.contains("opacity")));
        assert!(problems.iter().any(|p| p.contains("non-finite")));
    }

    #[test]
    fn upsert_replaces_by_id_and_appends_otherwise() {
        let mut set = full_set();
        let before = set.view("side").expect("view").annotations.len();
        let mut replacement = annotation("nose", AnnotationKind::Guide { points: vec![] });
        replacement.label = "renamed".into();
        set.upsert_annotation("side", replacement).expect("upsert");
        let side = set.view("side").expect("view");
        assert_eq!(side.annotations.len(), before);
        let nose = side.annotations.iter().find(|a| a.id == "nose").expect("nose");
        assert_eq!(nose.label, "renamed");

        set.upsert_annotation("side", annotation("new", AnnotationKind::Guide { points: vec![] })).expect("append");
        assert_eq!(set.view("side").expect("view").annotations.len(), before + 1);
        assert!(matches!(set.upsert_annotation("nope", annotation("x", AnnotationKind::Guide { points: vec![] })), Err(ReferenceError::UnknownView(_))));
    }

    #[test]
    fn remove_reports_whether_it_removed() {
        let mut set = full_set();
        assert!(set.remove_annotation("side", "nose").expect("view exists"));
        assert!(!set.remove_annotation("side", "nose").expect("view exists"));
    }
}
