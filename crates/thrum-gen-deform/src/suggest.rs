//! Suggested revision ops for findings (section 9.1). Every suggestion changes the runtime
//! surface: skin edits, twist helpers, volume or preserve elements paired with a fit corrective,
//! and sculpts. Reference-only elements (`blend`, `relax`) are suggested only as the target a
//! fit corrective is fitted to.

use crate::linalg::{quat, to_euler_xyz_deg};
use crate::metrics::{PartDriver, Place};
use crate::poseset::{NamedPose, PoseClass};
use crate::revise::{AddElement, DeformOp, SetElement, SetFitSamples};
use crate::spec::*;
use serde_json::{json, Map, Value};

pub(crate) struct Suggest<'a> {
    pub spec: &'a DeformSpec,
    pub part: &'a str,
    pub place: Option<&'a Place>,
    pub pose: &'a NamedPose,
    /// Bones driving the part, largest rotation first.
    pub drivers: &'a [PartDriver],
    /// Element responsible for the finding, if any.
    pub element: Option<&'a str>,
}

fn fresh_id(spec: &DeformSpec, taken: &[String], kind: &str, part: &str) -> String {
    let base: String =
        format!("{kind}-{part}").chars().map(|c| if c.is_ascii_alphanumeric() || "_.-".contains(c) { c.to_ascii_lowercase() } else { '-' }).collect();
    let base = if base.starts_with(|c: char| c.is_ascii_lowercase()) { base } else { format!("e{base}") };
    (0..).map(|n| format!("{base}-{n}")).find(|id| spec.element(id).is_none() && !taken.contains(id)).unwrap_or(base)
}

pub(crate) fn set(element: &str, fields: Value) -> DeformOp {
    let set: Map<String, Value> = fields.as_object().cloned().unwrap_or_default();
    DeformOp::SetElement(SetElement { element: element.to_string(), set })
}

fn sample_of(pose: &NamedPose) -> Sample {
    if pose.class == PoseClass::Frame {
        Sample::State(StateSample { values: pose.state.values.clone() })
    } else {
        Sample::Pose(PoseSample { name: pose.name.clone() })
    }
}

pub(crate) fn number(spec: &DeformSpec, id: &str, field: &str) -> Option<f32> {
    let e = spec.element(id)?;
    serde_json::to_value(&e.spec).ok()?.get(field)?.as_f64().map(|v| v as f32)
}

impl Suggest<'_> {
    fn kind_of(&self, id: &str) -> Option<&'static str> {
        self.spec.element(id).map(|e| e.spec.kind())
    }

    /// The responsible element when it is of `kind`.
    fn responsible(&self, kind: &str) -> Option<&str> {
        self.element.filter(|id| self.kind_of(id) == Some(kind))
    }

    /// True when an element of `kind` already covers the place.
    fn covered(&self, kind: &str) -> bool {
        self.place.is_some_and(|p| p.elements.iter().any(|id| self.kind_of(id) == Some(kind)))
    }

    /// The joint region: the place's node and `t` bucket widened by 0.05 on each side.
    fn region(&self) -> Selector {
        let atom = match self.place {
            Some(p) if !p.node.is_empty() => {
                Atom { node: Some(p.node.clone()), t: Some([(p.t[0] - 0.05).max(0.0), (p.t[1] + 0.05).min(1.0)]), ..Default::default() }
            }
            _ => Atom { part: Some(self.part.to_string()), ..Default::default() },
        };
        Selector { include: vec![atom], exclude: Vec::new(), feather: 0.04 }
    }

    fn add(&self, out: &mut Vec<DeformOp>, kind: &str, spec: ElementSpec) {
        let taken: Vec<String> = out.iter().filter_map(|o| if let DeformOp::AddElement(a) = o { Some(a.element.id.clone()) } else { None }).collect();
        let id = fresh_id(self.spec, &taken, kind, self.part);
        out.push(DeformOp::AddElement(AddElement { element: Element { id, note: String::new(), select: self.region(), spec } }));
    }

    pub fn skin(&self, out: &mut Vec<DeformOp>) {
        match self.responsible("skin") {
            Some(id) => out.push(set(id, json!({ "smooth": (number(self.spec, id, "smooth").unwrap_or(0.0) + 0.25).min(1.0) }))),
            None => self.add(out, "skin", ElementSpec::Skin(SkinSpec { smooth: 0.5, bias: None, max_influences: None })),
        }
    }

    pub fn volume(&self, out: &mut Vec<DeformOp>, strength: f32) {
        match self.responsible("volume") {
            Some(id) => out.push(set(id, json!({ "bulge": { "strength": strength, "max_angle_deg": 120.0 } }))),
            None => self.add(out, "volume", ElementSpec::Volume(VolumeSpec { bulge: Some(Bulge { strength, max_angle_deg: 120.0 }), cross_scale: None })),
        }
    }

    /// A twist helper on the parent of the driving bone, when that bone twists by more than 30
    /// degrees and has a parent.
    pub fn helper(&self, out: &mut Vec<DeformOp>) {
        let Some(d) = self.drivers.first() else {
            return;
        };
        let Some(parent) = d.parent.as_ref().filter(|_| d.twist_deg.abs() > 30.0) else {
            return;
        };
        let exists =
            self.spec.elements.iter().any(|e| matches!(&e.spec, ElementSpec::Helper(h) if { let HelperSpec::Twist(t) = &h.helper; &t.bone == parent }));
        if !exists {
            self.add(out, "helper", ElementSpec::Helper(HelperElement { helper: HelperSpec::Twist(TwistHelper { bone: parent.clone(), count: 2 }) }));
        }
    }

    /// The reference targets a corrective is fitted to (blend and relax over the region, unless
    /// already there), then a fit corrective driven by the bone that rotates most among those
    /// weighting the part, sampled at this pose.
    pub fn corrective(&self, out: &mut Vec<DeformOp>, with_targets: bool) {
        let Some(d) = self.drivers.first() else {
            return;
        };
        if with_targets {
            if !self.covered("blend") {
                self.add(out, "blend", ElementSpec::Blend(BlendSpec { factor: 1.0 }));
            }
            if !self.covered("relax") {
                self.add(out, "relax", ElementSpec::Relax(RelaxSpec { strength: 0.5, iterations: 8, lambda: 0.5 }));
            }
        }
        let center = to_euler_xyz_deg(quat(d.rotation));
        let radius = (0.75 * d.angle_deg).clamp(20.0, 90.0);
        self.add(
            out,
            "corrective",
            ElementSpec::Corrective(CorrectiveSpec {
                driver: Driver::JointCone(JointConeDriver { bone: d.bone.clone(), center_deg: center, radius_deg: radius, kernel: Kernel::Cosine }),
                recipe: Recipe::Fit(FitRecipe { samples: vec![sample_of(self.pose)], sweeps: 2 }),
                mergeable: true,
            }),
        );
    }

    /// Add this pose to the responsible fit corrective's samples, else a new corrective.
    pub fn fit_samples(&self, out: &mut Vec<DeformOp>) {
        if let Some(Element { id, spec: ElementSpec::Corrective(cs), .. }) = self.element.and_then(|id| self.spec.element(id)) {
            if let Recipe::Fit(f) = &cs.recipe {
                let mut samples = f.samples.clone();
                samples.push(sample_of(self.pose));
                out.push(DeformOp::SetFitSamples(SetFitSamples { element: id.clone(), samples }));
                return;
            }
        }
        self.corrective(out, false);
    }

    pub fn preserve(&self, out: &mut Vec<DeformOp>) {
        match self.responsible("preserve") {
            Some(id) => out.push(set(id, json!({ "strength": (number(self.spec, id, "strength").unwrap_or(0.5) + 0.25).min(1.0) }))),
            None => self.add(out, "preserve", ElementSpec::Preserve(PreserveSpec { strength: 0.9, allow_scale: false, max_deviation: 0.04 })),
        }
    }

    /// A sculpt `deflate` on two parts, driven at this pose.
    pub fn deflate(&self, out: &mut Vec<DeformOp>, a: &str, b: &str) {
        let Some(d) = self.drivers.first() else {
            return;
        };
        self.add(
            out,
            "corrective",
            ElementSpec::Corrective(CorrectiveSpec {
                driver: Driver::JointCone(JointConeDriver {
                    bone: d.bone.clone(),
                    center_deg: to_euler_xyz_deg(quat(d.rotation)),
                    radius_deg: 45.0,
                    kernel: Kernel::Cosine,
                }),
                recipe: Recipe::Sculpt(SculptRecipe {
                    ops: vec![SculptOp {
                        id: "deflate".to_string(),
                        kind: SculptKind::Deflate,
                        region: Selector {
                            include: vec![Atom { part: Some(a.to_string()), ..Default::default() }, Atom { part: Some(b.to_string()), ..Default::default() }],
                            exclude: Vec::new(),
                            feather: 0.0,
                        },
                        at: SurfacePoint { t: 0.5, angle_deg: 0.0 },
                        radius: 0.25,
                        falloff: Falloff::Smooth,
                        amount: 0.02,
                        direction: Direction::normal(),
                    }],
                }),
                mergeable: true,
            }),
        );
    }
}
