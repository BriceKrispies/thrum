//! Validators: measurements turned into findings (docs/design-ir.md, section 10).
//!
//! Every validator is a pure function of the measurements. A finding's id is the hash of the
//! validator id and its subject, so it is the same on every run and independent of the order the
//! findings are produced in. Bands come from the art profile where it defines them (named in each
//! entry below) and from [`bands`] otherwise; every default is a constant with a stated reason,
//! so changing one is a one-line, visible edit. Category E (surface) belongs to another stage.
//!
//! | Validator id | Cat | Measures | Band (source) |
//! |---|---|---|---|
//! | `silhouette.feature_visible:<view>` | A | share of the silhouette a required feature covers in the semantic pass | at least [`bands::MIN_VISIBLE_SHARE`] (default) |
//! | `silhouette.feature_reads:<view>` | A | share of the outline boundary the feature owns | at least [`bands::MIN_BOUNDARY_SHARE`] (default); Info |
//! | `silhouette.must_read` | A | visibility of every part the profile's `must_read` patterns select, in any view | at least the visible share (profile patterns) |
//! | `silhouette.negative_space:<rule>` | A | hole area over silhouette bounding box in the side view | at least the rule's `min_fraction` (profile) |
//! | `silhouette.lobes` | A | lobes of the side silhouette | at most the profile's `max_lobes` |
//! | `anatomy.attachment_gap` | B | distance from a child part to its parent's surface | at most [`bands::ATTACH_GAP_FRACTION`] of the mesh diagonal (default) |
//! | `anatomy.attachment_sink` | B | penetration depth over the child's width | at least the profile's integration `min_sink` for the relation kind |
//! | `form.self_intersection` | C | crossing face pairs inside one part | none |
//! | `form.part_intersection` | C | crossing face pairs between parts not expected to overlap | none |
//! | `form.seam` | C | normal angle across the boundary between two body-surface parts | mean at most [`bands::SEAM_MEAN_DEGREES`], max at most [`bands::SEAM_MAX_DEGREES`] (default) |
//! | `form.sliver` | C | share of sliver faces | at most [`bands::SLIVER_SHARE`] (default) |
//! | `form.primitive.flat` | C | typical thickness over length of an appendage, ornament or extremity | at least [`bands::FLAT_THICKNESS_RATIO`] (the design brief: an ear thinner than 8% of its length is a plate) |
//! | `form.primitive.sphere` | C | roundness of such a part | below [`bands::SPHERE_ROUNDNESS`] (default) |
//! | `form.primitive.tube` | C | elongation and radius spread of such a part | not both above [`bands::TUBE_ELONGATION`] and below [`bands::TUBE_RADIUS_CV`] (default) |
//! | `detail.claws`, `detail.toes`, `detail.lid`, `detail.nose`, `detail.mouth` | D | tertiary parts the body plan calls for | present; at least [`bands::MIN_TOES`] toes where toe parts exist |
//! | `detail.focal_density` | D | edge density of face and extremity parts over trunk parts | at least [`bands::FOCAL_DENSITY_RATIO`] (the profile's detail budgets rank face and extremity above trunk) |
//! | `profile.*`, `shape.*` | G | `thrum_gen_design::grammar::check_profile` over the measured shape proxies | the profile's curvature, angularity, detail and proportion bands |
//! | `art.sharpness_outlier` | G | sharp-edge share of a body part against the median of the body parts | at most the median plus [`bands::SHARPNESS_OUTLIER`] (default) |
//! | `deformation.area_change`, `deformation.new_intersections`, `deformation.separation` | F | see [`super::deform`] | see there |

use super::design::PartTable;
use super::visual::ViewMeasure;
use std::collections::BTreeSet;
use thrum_gen_core::Severity;
use thrum_gen_design::grammar::check_profile;
use thrum_gen_design::{Band, Category, CreatureDesign, Evidence, Finding, LoadedProfile, PartId, PartPattern, RegionClass, RelationKind, Scope, Subject};
use thrum_gen_mesh::analysis::{shape_measures, MeshAnalysis, PartGeometry};

/// Default bands, used where the profile defines none.
pub mod bands {
    /// A required feature covers at least this share of the silhouette (an ear in front view is a
    /// few percent; a quarter of a percent is a sliver of pixels).
    pub const MIN_VISIBLE_SHARE: f32 = 0.004;
    /// A feature that shows but owns less of the outline than this does not break the silhouette.
    pub const MIN_BOUNDARY_SHARE: f32 = 0.002;
    /// A child part may float this far from its parent's surface, as a share of the mesh diagonal.
    pub const ATTACH_GAP_FRACTION: f32 = 0.002;
    /// Typical thickness over length below which an appendage is a flat plate.
    pub const FLAT_THICKNESS_RATIO: f32 = 0.12;
    /// A plate has a nearly constant thickness: `(p75 - p25) / median` at most this.
    pub const FLAT_THICKNESS_SPREAD: f32 = 0.6;
    /// Roundness (one minus the spread of distances to the centre) at which a part is a sphere.
    pub const SPHERE_ROUNDNESS: f32 = 0.94;
    /// Elongation at which a part is long enough to be a tube.
    pub const TUBE_ELONGATION: f32 = 2.5;
    /// Area-weighted spread of the distance to the main axis below which a long part is a tube.
    pub const TUBE_RADIUS_CV: f32 = 0.10;
    /// Share of sharp edges above which a part is not a smooth primitive.
    pub const PRIMITIVE_MAX_SHARP_SHARE: f32 = 0.05;
    /// Mean normal angle across a boundary between body-surface parts that should flow.
    pub const SEAM_MEAN_DEGREES: f32 = 35.0;
    pub const SEAM_MAX_DEGREES: f32 = 70.0;
    /// Share of sliver faces a part may have.
    pub const SLIVER_SHARE: f32 = 0.005;
    /// Toe divisions per paw where the part table has toe parts (the dog target shows three).
    pub const MIN_TOES: usize = 3;
    /// Edge density of face and extremity parts over trunk parts.
    pub const FOCAL_DENSITY_RATIO: f32 = 1.0;
    /// Sharp-edge share above the body median that makes a body part an outlier.
    pub const SHARPNESS_OUTLIER: f32 = 0.15;
    /// Parts with fewer faces than this are not judged for form.
    pub const MIN_FACES: u32 = 8;
    /// Deformation: smallest area ratio (pose over bind) and largest.
    pub const AREA_RATIO: (f32, f32) = (0.75, 1.5);
    /// Deformation: new crossing pairs a part may gain in a pose.
    pub const NEW_INTERSECTIONS: u32 = 8;
    /// Crossing pairs above which an intersection is an error rather than a warning.
    pub const INTERSECTION_ERROR: u32 = 20;
}

/// What the validators read.
pub struct Inputs<'a> {
    pub analysis: &'a MeshAnalysis,
    pub table: &'a PartTable,
    pub profile: &'a LoadedProfile,
    /// A design was passed in, so relation-based checks run.
    pub from_design: bool,
}

impl<'a> Inputs<'a> {
    pub fn design(&self) -> &CreatureDesign {
        &self.table.design
    }

    /// A deterministic finding about a mesh part, scoped to it. `None` when the id cannot be a
    /// part id.
    pub fn finding(&self, validator: &str, mesh_id: &str, category: Category, severity: Severity, confidence: f32, summary: String) -> Option<Finding> {
        let id = self.table.subject(mesh_id)?;
        let vertices = self.analysis.part(mesh_id).map(|p| p.vertices);
        let mut f = Finding::deterministic(validator, Subject::Part(id.clone()), category, severity);
        f.confidence = confidence;
        f.summary = summary;
        f.scope = Scope { parts: vec![id], vertices };
        Some(f)
    }

    /// Parts with geometry, in part-table order.
    fn parts(&self) -> impl Iterator<Item = &'a PartGeometry> {
        self.analysis.parts.iter().filter(|p| p.faces > 0)
    }
}

fn within(id: &str, prefix: &str) -> bool {
    id == prefix || (id.starts_with(prefix) && matches!(id.as_bytes().get(prefix.len()), Some(b'/' | b'.')))
}

fn leaf(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn with_views(mut f: Finding, views: &[&str]) -> Finding {
    f.views = views.iter().map(|v| v.to_string()).collect();
    f.verification.views = f.views.clone();
    f
}

fn add_scope(mut f: Finding, other: &str, table: &PartTable) -> Finding {
    if let Some(p) = table.subject(other) {
        if !f.scope.parts.contains(&p) {
            f.scope.parts.push(p);
        }
    }
    f
}

// ---------------------------------------------------------------- A: silhouette

/// `(view, label, representative part, member prefixes, excluded prefixes)`.
type Requirement = (&'static str, &'static str, &'static str, &'static [&'static str], &'static [&'static str]);

/// Features that must show: ears, tail and the legs in the side view (fore and hind pairs, since
/// the far legs hide behind the near ones), the head, ears and forelegs in the front view, the
/// head, ears and tail from above.
const REQUIRED: &[Requirement] = &[
    ("front", "head", "head", &["head"], &["head/ear"]),
    ("front", "left ear", "head/ear.left", &["head/ear.left"], &[]),
    ("front", "right ear", "head/ear.right", &["head/ear.right"], &[]),
    ("front", "left foreleg", "limb.fore.left", &["limb.fore.left"], &[]),
    ("front", "right foreleg", "limb.fore.right", &["limb.fore.right"], &[]),
    ("left", "head", "head", &["head"], &["head/ear"]),
    ("left", "ears", "head/ear.left", &["head/ear"], &[]),
    ("left", "tail", "tail", &["tail"], &[]),
    ("left", "forelegs", "limb.fore.left", &["limb.fore"], &[]),
    ("left", "hind legs", "limb.hind.left", &["limb.hind"], &[]),
    ("top", "head", "head", &["head"], &["head/ear"]),
    ("top", "left ear", "head/ear.left", &["head/ear.left"], &[]),
    ("top", "right ear", "head/ear.right", &["head/ear.right"], &[]),
    ("top", "tail", "tail", &["tail"], &[]),
];

/// Silhouette checks over the measured views: required features visible and reading, the profile's
/// must-read parts visible somewhere, negative spaces present in the side view, lobe count.
pub fn silhouette_findings(inp: &Inputs, views: &[ViewMeasure]) -> Vec<Finding> {
    let mut out = Vec::new();
    let profile = &inp.profile.silhouette;
    for (view, label, rep, prefixes, excludes) in REQUIRED {
        let Some(m) = views.iter().find(|v| v.view == *view) else { continue };
        let members: Vec<&str> =
            inp.parts().map(|p| p.id.as_str()).filter(|id| prefixes.iter().any(|p| within(id, p)) && !excludes.iter().any(|p| within(id, p))).collect();
        if members.is_empty() {
            continue;
        }
        let rep_id = if members.contains(rep) { *rep } else { members[0] };
        let (share, boundary) = m.visibility(|id| members.contains(&id));
        let band = Band(bands::MIN_VISIBLE_SHARE, 1.0);
        if share < bands::MIN_VISIBLE_SHARE {
            let severity = if share == 0.0 { Severity::Error } else { Severity::Warning };
            let summary = format!(
                "the {label} cover {:.2}% of the {view} silhouette, below the {:.2}% a required feature needs",
                100.0 * share,
                100.0 * bands::MIN_VISIBLE_SHARE
            );
            if let Some(f) = inp.finding(&format!("silhouette.feature_visible:{view}"), rep_id, Category::Silhouette, severity, 0.9, summary) {
                let mut f = with_views(f.evidence(Evidence::measured("visible_share", share, band)).violating(&profile.id), &[view]);
                f.evidence.push(Evidence::note(format!("members: {}", members.join(", "))));
                out.push(f);
            }
        } else if *label != "head" && boundary < bands::MIN_BOUNDARY_SHARE {
            let summary =
                format!("the {label} show in the {view} view but own {:.2}% of its outline, so they do not read as a silhouette feature", 100.0 * boundary);
            if let Some(f) = inp.finding(&format!("silhouette.feature_reads:{view}"), rep_id, Category::Silhouette, Severity::Info, 0.6, summary) {
                out.push(with_views(
                    f.evidence(Evidence::measured("boundary_share", boundary, Band(bands::MIN_BOUNDARY_SHARE, 1.0))).violating(&profile.id),
                    &[view],
                ));
            }
        }
    }

    // Parts the profile says must read: visible in at least one view.
    if !views.is_empty() {
        let patterns: Vec<&PartPattern> = profile.must_read.iter().collect();
        for part in inp.parts() {
            let Some(pid) = inp.table.subject(&part.id) else { continue };
            if !patterns.iter().any(|p| p.matches(&pid)) {
                continue;
            }
            let best = views.iter().map(|v| v.visibility(|id| id == part.id).0).fold(0.0f32, f32::max);
            if best < bands::MIN_VISIBLE_SHARE {
                let summary = format!("`{}` must read in silhouette but covers at most {:.2}% of any view", part.id, 100.0 * best);
                if let Some(f) = inp.finding("silhouette.must_read", &part.id, Category::Silhouette, Severity::Warning, 0.8, summary) {
                    let names: Vec<&str> = views.iter().map(|v| v.view.as_str()).collect();
                    out.push(with_views(
                        f.evidence(Evidence::measured("best_visible_share", best, Band(bands::MIN_VISIBLE_SHARE, 1.0))).violating(&profile.id),
                        &names,
                    ));
                }
            }
        }
    }

    // Negative spaces and lobes in the side view.
    if let Some(side) = views.iter().find(|v| v.view == "left") {
        let exists = |pattern: &PartPattern| inp.parts().any(|p| inp.table.subject(&p.id).is_some_and(|id| pattern.matches(&id)));
        let lower: Vec<f32> = side.holes.iter().filter(|h| h.centre[1] >= 0.5).map(|h| h.fraction).collect();
        let tail_side = side.parts.iter().filter(|p| within(&p.part, "tail")).map(|p| p.centre[0]).next();
        for rule in &profile.negative_spaces {
            if !exists(&rule.a) || !exists(&rule.b) {
                continue;
            }
            let (measured, what, severity) = match rule.id.rsplit('.').next().unwrap_or("") {
                "leg_gap" => (lower.iter().copied().fold(0.0, f32::max), "the largest gap between the legs", Severity::Warning),
                "under_belly" => (lower.iter().sum::<f32>(), "the space under the belly", Severity::Warning),
                "tail_arc" => {
                    let arc = side
                        .holes
                        .iter()
                        .filter(|h| h.centre[1] < 0.6 && tail_side.is_none_or(|t| (h.centre[0] - 0.5) * (t - 0.5) >= 0.0))
                        .map(|h| h.fraction)
                        .fold(0.0, f32::max);
                    (arc, "the space inside the tail's arc", Severity::Info)
                }
                _ => continue,
            };
            if measured < rule.min_fraction {
                let mut f = Finding::deterministic(&format!("silhouette.negative_space:{}", rule.id), Subject::Design, Category::Silhouette, severity);
                f.confidence = 0.8;
                f.summary = format!(
                    "{what} covers {:.1}% of the side silhouette's bounding box, below the {:.1}% the profile asks for",
                    100.0 * measured,
                    100.0 * rule.min_fraction
                );
                f.scope.parts = inp.parts().filter_map(|p| inp.table.subject(&p.id)).filter(|id| rule.a.matches(id) || rule.b.matches(id)).collect();
                out.push(with_views(f.evidence(Evidence::measured("hole_fraction", measured, Band(rule.min_fraction, 1.0))).violating(&rule.id), &["left"]));
            }
        }
        let lobes = side.stats.protrusion_count as f32;
        if lobes > profile.max_lobes as f32 {
            let mut f = Finding::deterministic("silhouette.lobes", Subject::Design, Category::Silhouette, Severity::Warning);
            f.confidence = 0.7;
            f.summary = format!("the side silhouette has {lobes} lobes, more than the profile's {}", profile.max_lobes);
            out.push(with_views(f.evidence(Evidence::measured("lobes", lobes, Band(0.0, profile.max_lobes as f32))).violating(&profile.id), &["left"]));
        }
    }
    out
}

// ---------------------------------------------------------------- B: attachment

/// A child part and the parent whose surface carries it.
#[derive(Clone, Debug, PartialEq)]
pub struct AttachPair {
    pub child: String,
    pub parent: String,
    /// `attached_to` or `emerges_from`: which integration rule applies.
    pub relation: &'static str,
}

/// The pairs as the analysis wants them: `(child, parent)`.
pub fn attachment_pairs_to_options(pairs: &[AttachPair]) -> Vec<(String, String)> {
    pairs.iter().map(|p| (p.child.clone(), p.parent.clone())).collect()
}

/// The attachments to measure. With a design they are its `AttachedTo` and `EmergesFrom`
/// relations between parts the mesh has; for parts no relation covers (and for every part when no
/// design is present) naming supplies them: ears and horns on `head/skull`, claws and nails on
/// their paw, a paw (foot cage) on the wrist or lower segment of its limb.
pub fn attachment_pairs(part_ids: &[String], design: Option<&CreatureDesign>) -> Vec<AttachPair> {
    let has = |id: &str| part_ids.iter().any(|p| p == id);
    let mut out = Vec::new();
    let mut covered: BTreeSet<&str> = BTreeSet::new();
    if let Some(d) = design {
        for r in &d.plan.relations {
            let relation = match r.kind {
                RelationKind::AttachedTo { .. } => "attached_to",
                RelationKind::EmergesFrom { .. } => "emerges_from",
                _ => continue,
            };
            if let (Some(a), true) = (part_ids.iter().find(|p| p.as_str() == r.a.as_str()), has(r.b.as_str())) {
                covered.insert(a.as_str());
                out.push(AttachPair { child: r.a.to_string(), parent: r.b.to_string(), relation });
            }
        }
    }
    for id in part_ids {
        if covered.contains(id.as_str()) {
            continue;
        }
        let name = leaf(id);
        let parent = if let Some(rest) = id.strip_prefix("head/").filter(|r| !r.contains('/')) {
            (rest.starts_with("ear.") || rest.starts_with("horn.")).then(|| "head/skull".to_string())
        } else if ["claw", "nail", "hoof"].iter().any(|p| name.starts_with(p)) {
            id.find("/paw/").map(|i| id[..i + 4].to_string())
        } else if let Some(base) = id.strip_suffix("/paw") {
            [format!("{base}/wrist"), format!("{base}/lower")].into_iter().find(|p| has(p))
        } else {
            None
        };
        if let Some(parent) = parent.filter(|p| has(p)) {
            out.push(AttachPair { child: id.clone(), parent, relation: "attached_to" });
        }
    }
    out
}

/// Appendages attached to their parents: a gap above the tolerance is an error; a child that
/// does not sink into its parent by the profile's `min_sink` (a fraction of the child's width)
/// is a warning.
pub fn attachment_findings(inp: &Inputs, pairs: &[AttachPair]) -> Vec<Finding> {
    let mut out = Vec::new();
    let tol = (bands::ATTACH_GAP_FRACTION * inp.analysis.diagonal).max(1.0e-4);
    for a in &inp.analysis.attachments {
        let relation = pairs.iter().find(|p| p.child == a.child && p.parent == a.parent).map_or("attached_to", |p| p.relation);
        let Some(child) = inp.analysis.part(&a.child) else { continue };
        if a.gap > tol {
            let summary = format!("`{}` floats {:.4} m from `{}`, more than the {:.4} m an attachment may leave", a.child, a.gap, a.parent, tol);
            if let Some(f) = inp.finding("anatomy.attachment_gap", &a.child, Category::Anatomy, Severity::Error, 0.95, summary) {
                let mut f = add_scope(
                    f.evidence(Evidence::measured("gap_m", a.gap, Band(0.0, tol))).violating(&format!("{relation}:{}", a.parent)),
                    &a.parent,
                    inp.table,
                );
                f.auto_repair = true;
                f.verification.note = format!("rerun after sinking `{}` into `{}`", a.child, a.parent);
                out.push(f);
            }
            continue;
        }
        let rule = inp.profile.integration.iter().find(|r| r.relation == relation);
        let width = child.extents[1].max(1.0e-6);
        let sink = a.penetration / width;
        if let Some(rule) = rule.filter(|r| sink < r.min_sink) {
            let summary = format!(
                "`{}` sinks {:.0}% of its width into `{}`, less than the {:.0}% the profile's {} rule asks for",
                a.child,
                100.0 * sink,
                a.parent,
                100.0 * rule.min_sink,
                rule.id
            );
            if let Some(f) = inp.finding("anatomy.attachment_sink", &a.child, Category::Anatomy, Severity::Warning, 0.7, summary) {
                let mut f =
                    add_scope(f.evidence(Evidence::measured("sink_fraction", sink, Band(rule.min_sink, 2.0))).violating(&rule.id), &a.parent, inp.table);
                f.auto_repair = true;
                out.push(f);
            }
        }
    }
    out
}

// ---------------------------------------------------------------- C: form

/// Whether two parts crossing each other is expected: the pair is an attachment, the parts share
/// a first path segment (a head and its ears, a limb and its segments; but not the two ears of
/// a pair), or they are joined by the body plan (neck to head, trunk to limbs and tail).
pub fn overlap_expected(a: &str, b: &str, pairs: &[AttachPair], inp: &Inputs) -> bool {
    if pairs.iter().any(|p| (p.child == a && p.parent == b) || (p.child == b && p.parent == a)) {
        return true;
    }
    if inp.from_design {
        if let (Some(pa), Some(pb)) = (inp.table.part(a), inp.table.part(b)) {
            if inp.design().plan.relations.iter().any(|r| (&r.a == pa && &r.b == pb) || (&r.a == pb && &r.b == pa)) {
                return true;
            }
        }
    }
    let first = |s: &str| s.split('/').next().unwrap_or(s).to_string();
    let (fa, fb) = (first(a), first(b));
    if fa == fb {
        let mirrored = PartId::new(a).ok().and_then(|p| p.mirrored()).is_some_and(|m| m.as_str() == b);
        return !mirrored;
    }
    let join = |body: &str, other: &str| {
        if other.starts_with("head") {
            body.starts_with("body/neck")
        } else if other.starts_with("limb.") || other.starts_with("tail") {
            body.starts_with("body/trunk")
        } else {
            false
        }
    };
    (a.starts_with("body/") && join(a, b)) || (b.starts_with("body/") && join(b, a))
}

/// Crossing face pairs per part that nothing in the body plan explains: inside the part, and
/// against parts it is not attached to.
pub fn unexpected_crossings(analysis: &MeshAnalysis, inp: &Inputs, pairs: &[AttachPair]) -> std::collections::BTreeMap<String, u32> {
    let mut out = std::collections::BTreeMap::new();
    for x in &analysis.intersections {
        if x.a == x.b {
            *out.entry(x.a.clone()).or_insert(0) += x.pairs;
        } else if !overlap_expected(&x.a, &x.b, pairs, inp) {
            *out.entry(x.a.clone()).or_insert(0) += x.pairs;
            *out.entry(x.b.clone()).or_insert(0) += x.pairs;
        }
    }
    out
}

/// Part intersections, sharp seams, slivers and primitive-looking forms.
pub fn form_findings(inp: &Inputs, pairs: &[AttachPair]) -> Vec<Finding> {
    let mut out = Vec::new();
    let a = inp.analysis;

    for p in inp.parts() {
        if p.internal_intersections > 0 {
            let severity = if p.internal_intersections > bands::INTERSECTION_ERROR { Severity::Error } else { Severity::Warning };
            let summary = format!("`{}` crosses itself in {} face pairs", p.id, p.internal_intersections);
            if let Some(f) = inp.finding("form.self_intersection", &p.id, Category::Form, severity, 0.9, summary) {
                out.push(
                    f.evidence(Evidence::measured("crossing_pairs", p.internal_intersections as f32, Band(0.0, 0.0))).violating("form.no_self_intersection"),
                );
            }
        }
        let share = if p.faces > 0 { p.sliver_faces as f32 / p.faces as f32 } else { 0.0 };
        if p.faces >= bands::MIN_FACES && share > bands::SLIVER_SHARE {
            let summary = format!("{} of `{}`'s {} faces are slivers ({:.1}%)", p.sliver_faces, p.id, p.faces, 100.0 * share);
            if let Some(f) = inp.finding("form.sliver", &p.id, Category::Form, Severity::Warning, 0.9, summary) {
                out.push(f.evidence(Evidence::measured("sliver_share", share, Band(0.0, bands::SLIVER_SHARE))).violating("form.no_slivers"));
            }
        }
    }

    for x in a.intersections.iter().filter(|x| x.a != x.b) {
        if overlap_expected(&x.a, &x.b, pairs, inp) {
            continue;
        }
        let severity = if x.pairs > bands::INTERSECTION_ERROR { Severity::Error } else { Severity::Warning };
        let summary = format!("`{}` and `{}` cross in {} face pairs, and neither is attached to the other", x.a, x.b, x.pairs);
        if let Some(f) = inp.finding("form.part_intersection", &x.a, Category::Form, severity, 0.85, summary) {
            out.push(add_scope(
                f.evidence(Evidence::measured("crossing_pairs", x.pairs as f32, Band(0.0, 0.0))).violating("form.no_unintended_intersection"),
                &x.b,
                inp.table,
            ));
        }
    }

    // Seams: both sides are continuous surface of a body class, so the surface should flow.
    let flows = |id: &str| matches!(inp.table.class(id), RegionClass::Trunk | RegionClass::Neck | RegionClass::Head | RegionClass::Limb);
    for s in a.seams.iter().filter(|s| !s.analytic && s.edges >= 4 && flows(&s.a) && flows(&s.b)) {
        if s.mean_angle_deg > bands::SEAM_MEAN_DEGREES || s.max_angle_deg > bands::SEAM_MAX_DEGREES {
            let summary = format!(
                "the surface creases across the boundary of `{}` and `{}`: mean normal jump {:.0} degrees, largest {:.0}",
                s.a, s.b, s.mean_angle_deg, s.max_angle_deg
            );
            if let Some(f) = inp.finding("form.seam", &s.a, Category::Form, Severity::Warning, 0.7, summary) {
                out.push(add_scope(
                    f.evidence(Evidence::measured("mean_normal_jump_deg", s.mean_angle_deg, Band(0.0, bands::SEAM_MEAN_DEGREES)))
                        .evidence(Evidence::measured("max_normal_jump_deg", s.max_angle_deg, Band(0.0, bands::SEAM_MAX_DEGREES)))
                        .violating("form.curvature_continuity"),
                    &s.b,
                    inp.table,
                ));
            }
        }
    }

    // Primitive-looking forms: appendages, ornaments and extremities that are plates, balls or tubes.
    for p in inp.parts() {
        let class = inp.table.class(&p.id);
        let name = leaf(&p.id);
        let exempt = p.id.split('/').any(|s| s.starts_with("eye.")) || name.starts_with("lid") || name.starts_with("nose");
        if p.faces < bands::MIN_FACES || exempt || !matches!(class, RegionClass::Appendage | RegionClass::Ornament | RegionClass::Extremity) {
            continue;
        }
        let steady = p.thickness.samples < 8 || p.thickness.spread <= bands::FLAT_THICKNESS_SPREAD;
        if p.thickness_ratio < bands::FLAT_THICKNESS_RATIO && steady {
            let summary = format!(
                "`{}` is a flat plate: its typical thickness is {:.1}% of its length (at least {:.0}% reads as a form with volume)",
                p.id,
                100.0 * p.thickness_ratio,
                100.0 * bands::FLAT_THICKNESS_RATIO
            );
            if let Some(f) = inp.finding("form.primitive.flat", &p.id, Category::Form, Severity::Warning, 0.85, summary) {
                let mut f = f
                    .evidence(Evidence::measured("thickness_ratio", p.thickness_ratio, Band(bands::FLAT_THICKNESS_RATIO, 1.0)))
                    .evidence(Evidence::measured("flatness", p.flatness, Band(bands::FLAT_THICKNESS_RATIO, 1.0)))
                    .violating("form.no_primitive");
                f.evidence.push(Evidence::note(format!(
                    "extents {:.3} x {:.3} x {:.3} m, thickness rays {} (spread {:.2})",
                    p.extents[0], p.extents[1], p.extents[2], p.thickness.samples, p.thickness.spread
                )));
                f.auto_repair = true;
                out.push(f);
            }
        }
        if p.roundness >= bands::SPHERE_ROUNDNESS && p.sharp_edge_share < bands::PRIMITIVE_MAX_SHARP_SHARE && p.elongation < 1.3 {
            let summary = format!("`{}` is a sphere: roundness {:.2}, no sharp edges", p.id, p.roundness);
            if let Some(f) = inp.finding("form.primitive.sphere", &p.id, Category::Form, Severity::Warning, 0.7, summary) {
                out.push(f.evidence(Evidence::measured("roundness", p.roundness, Band(0.0, bands::SPHERE_ROUNDNESS))).violating("form.no_primitive"));
            }
        }
        if p.elongation >= bands::TUBE_ELONGATION && p.axial_radius_cv <= bands::TUBE_RADIUS_CV && p.sharp_edge_share < bands::PRIMITIVE_MAX_SHARP_SHARE {
            let summary =
                format!("`{}` is a tube: {:.1} times longer than wide with a radius that varies by only {:.0}%", p.id, p.elongation, 100.0 * p.axial_radius_cv);
            if let Some(f) = inp.finding("form.primitive.tube", &p.id, Category::Form, Severity::Warning, 0.7, summary) {
                out.push(
                    f.evidence(Evidence::measured("axial_radius_cv", p.axial_radius_cv, Band(bands::TUBE_RADIUS_CV, 1.0)))
                        .evidence(Evidence::measured("elongation", p.elongation, Band(0.0, bands::TUBE_ELONGATION)))
                        .violating("form.no_primitive"),
                );
            }
        }
    }
    out
}

// ---------------------------------------------------------------- D: detail

/// Tertiary parts the body plan calls for, and the focal hierarchy of detail density.
pub fn detail_findings(inp: &Inputs) -> Vec<Finding> {
    let mut out = Vec::new();
    let ids: Vec<&str> = inp.parts().map(|p| p.id.as_str()).collect();
    let has = |id: &str| ids.contains(&id);
    let missing = |validator: &str, expected: &str, parent: &str, summary: String, band: Band, value: f32| -> Option<Finding> {
        let id = inp.table.subject(expected)?;
        let mut f = Finding::deterministic(validator, Subject::Part(id.clone()), Category::Detail, Severity::Warning);
        f.confidence = 0.8;
        f.summary = summary;
        f.scope.parts.push(id);
        let f = f.evidence(Evidence::measured("count", value, band)).violating("detail.tertiary_present");
        Some(add_scope(f, parent, inp.table))
    };
    let paws: Vec<&str> = ids.iter().copied().filter(|id| id.ends_with("/paw") && id.starts_with("limb.")).collect();
    let toe_parts = ids.iter().any(|id| leaf(id).starts_with("toe"));
    for paw in &paws {
        let under = |prefixes: &[&str]| ids.iter().filter(|id| id.starts_with(&format!("{paw}/")) && prefixes.iter().any(|p| leaf(id).starts_with(p))).count();
        let claws = under(&["claw", "nail", "hoof"]);
        if claws == 0 {
            if let Some(f) =
                missing("detail.claws", paw, paw, format!("`{paw}` has no claws or nails, which the body plan puts on every paw"), Band(1.0, 20.0), 0.0)
            {
                out.push(f);
            }
        }
        let toes = under(&["toe"]);
        if toe_parts && toes < bands::MIN_TOES {
            if let Some(f) = missing(
                "detail.toes",
                paw,
                paw,
                format!("`{paw}` has {toes} toe divisions where the part table gives other paws toes; the target shows {}", bands::MIN_TOES),
                Band(bands::MIN_TOES as f32, 8.0),
                toes as f32,
            ) {
                out.push(f);
            }
        }
    }
    for eye in ids.iter().copied().filter(|id| id.starts_with("head/eye.") && !id.contains("/lid")) {
        for lid in ["lid.upper", "lid.lower"] {
            let expected = format!("{eye}/{lid}");
            if !has(&expected) {
                if let Some(f) = missing("detail.lid", &expected, eye, format!("`{eye}` has no `{lid}`"), Band(1.0, 1.0), 0.0) {
                    out.push(f);
                }
            }
        }
    }
    if has("head") || ids.iter().any(|id| id.starts_with("head/")) {
        for (validator, expected) in [("detail.nose", "head/nose"), ("detail.mouth", "head/mouth")] {
            if !has(expected) {
                if let Some(f) = missing(validator, expected, "head", format!("the head has no `{expected}`"), Band(1.0, 1.0), 0.0) {
                    out.push(f);
                }
            }
        }
    }

    // Focal hierarchy: the face and the extremities carry more detail than the trunk.
    let mean = |classes: &[RegionClass]| {
        let v: Vec<f32> = inp.parts().filter(|p| classes.contains(&inp.table.class(&p.id)) && p.area > 0.0).map(|p| p.detail_density).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32)
    };
    if let (Some(focal), Some(trunk)) = (mean(&[RegionClass::Face, RegionClass::Extremity]), mean(&[RegionClass::Trunk])) {
        if trunk > 0.0 && focal / trunk < bands::FOCAL_DENSITY_RATIO {
            let mut f = Finding::deterministic("detail.focal_density", Subject::Design, Category::Detail, Severity::Warning);
            f.confidence = 0.7;
            f.summary = format!(
                "face and extremity parts carry {:.0} edges/m2, {:.2} times the trunk's {:.0}: the focal regions are not the most detailed",
                focal,
                focal / trunk,
                trunk
            );
            out.push(
                f.evidence(Evidence::measured("focal_over_trunk_density", focal / trunk, Band(bands::FOCAL_DENSITY_RATIO, 100.0)))
                    .violating(&inp.profile.detail.id),
            );
        }
    }
    out
}

// ---------------------------------------------------------------- G: art direction

/// The measured shape proxies against the profile (`check_profile`; a value below the lower end
/// of a curvature band is a soft remark, one above it a warning), and body parts whose sharpness
/// stands out from the others.
pub fn art_direction_findings(inp: &Inputs) -> Vec<Finding> {
    let design = inp.design();
    let measured = shape_measures(inp.analysis, design);
    let mut out = check_profile(design, &measured, inp.profile);
    for f in &mut out {
        let below = f.evidence.iter().any(|e| matches!((e.value, e.expected), (Some(v), Some(b)) if v < b.lo()));
        if f.category == Category::ArtDirection && below {
            f.severity = Severity::Info;
            f.confidence = 0.6;
        }
    }
    let body: Vec<&PartGeometry> = inp
        .parts()
        .filter(|p| {
            !p.analytic && p.faces >= 20 && matches!(inp.table.class(&p.id), RegionClass::Trunk | RegionClass::Neck | RegionClass::Head | RegionClass::Limb)
        })
        .collect();
    if body.len() >= 4 {
        let mut shares: Vec<f32> = body.iter().map(|p| p.sharp_edge_share).collect();
        shares.sort_by(f32::total_cmp);
        let median = shares[shares.len() / 2];
        for p in body.iter().filter(|p| p.sharp_edge_share > median + bands::SHARPNESS_OUTLIER) {
            let summary = format!(
                "`{}` is much sharper ({:.0}% sharp edges) than the other body parts (median {:.0}%)",
                p.id,
                100.0 * p.sharp_edge_share,
                100.0 * median
            );
            if let Some(f) = inp.finding("art.sharpness_outlier", &p.id, Category::ArtDirection, Severity::Warning, 0.6, summary) {
                out.push(
                    f.evidence(Evidence::measured("sharp_edge_share", p.sharp_edge_share, Band(0.0, median + bands::SHARPNESS_OUTLIER)))
                        .violating(&inp.profile.angularity.id),
                );
            }
        }
    }
    out
}

/// Categories B, C, D and G from the geometry measurements.
pub fn geometry_findings(inp: &Inputs, pairs: &[AttachPair]) -> Vec<Finding> {
    let mut out = attachment_findings(inp, pairs);
    out.extend(form_findings(inp, pairs));
    out.extend(detail_findings(inp));
    out.extend(art_direction_findings(inp));
    out
}
