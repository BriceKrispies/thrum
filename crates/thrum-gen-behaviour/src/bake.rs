//! Offline delivery for engines that cannot host the performer (docs/performer.md section 17).
//! `bake_repertoire` samples every non-travel capability to clips at a grid of parameter values
//! and writes a blend-space table; `bake_locomotion` is specified as not provided.

use crate::repertoire::requirements_reason;
use crate::templates::TemplateStore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_intent::Reason;
use thrum_gen_motion::{instantiate, BindTarget, InterruptAt, Repertoire, Scene, Slot, Source, Target};
use thrum_gen_perform::{bake, compile, BakedClip, CompileOptions, Subject};

#[derive(Clone, Debug, PartialEq)]
pub struct BakeOptions {
    pub fps: f32,
    /// Only these capabilities, when given.
    pub capabilities: Option<Vec<String>>,
}

impl Default for BakeOptions {
    fn default() -> Self {
        BakeOptions { fps: 30.0, capabilities: None }
    }
}

/// One sampled parameter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamAxis {
    pub name: String,
    pub samples: Vec<f32>,
}

/// One capability of the blend-space table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendEntry {
    pub capability: String,
    pub slot: Slot,
    pub mask: Vec<String>,
    pub axes: Vec<ParamAxis>,
    /// Clip names in the order of the grid (the last axis varies fastest).
    pub clips: Vec<String>,
    /// Interruption points as clip markers, seconds; `always` capabilities list none and set
    /// `interrupt_always`.
    pub interrupt_markers: Vec<f32>,
    pub interrupt_always: bool,
}

/// A crossfade between two baked capabilities of one slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionRow {
    pub from: String,
    pub to: String,
    pub crossfade_s: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendTable {
    pub entries: Vec<BlendEntry>,
    pub transitions: Vec<TransitionRow>,
    /// Capabilities not baked, and why.
    pub skipped: Vec<Reason>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RepertoireBake {
    pub clips: Vec<BakedClip>,
    pub table: BlendTable,
}

/// The grid of a capability: the min, default and max of each parameter a bind reads (at most
/// three parameters, in bind order), the rest at their defaults.
fn axes(cap: &thrum_gen_motion::Capability, template: &thrum_gen_motion::MotionTemplate) -> Vec<ParamAxis> {
    let mut out: Vec<ParamAxis> = Vec::new();
    for b in &cap.binds {
        let BindTarget::Param { name } = &b.to else { continue };
        if out.iter().any(|a| &a.name == name) || out.len() >= 3 {
            continue;
        }
        let Some(d) = template.params.get(name) else { continue };
        let mut samples = vec![d.min, d.default, d.max];
        samples.dedup();
        out.push(ParamAxis { name: name.clone(), samples });
    }
    out
}

/// Every combination of the axes' samples, the last axis fastest.
fn grid(axes: &[ParamAxis]) -> Vec<Vec<f32>> {
    let mut out: Vec<Vec<f32>> = vec![Vec::new()];
    for a in axes {
        out = out.into_iter().flat_map(|prefix| a.samples.iter().map(move |s| [prefix.clone(), vec![*s]].concat())).collect();
    }
    out
}

/// Bake the non-travel capabilities of a repertoire (docs/performer.md section 17). Targets are
/// a fixed authored point two reference lengths ahead at one length up; style is the template's
/// own. Travel capabilities are listed in `skipped` with `perform.not_provided`.
pub fn bake_repertoire(
    subject: Subject<'_>,
    repertoire: &Repertoire,
    templates: &TemplateStore,
    scene: &Scene,
    options: &BakeOptions,
) -> Result<RepertoireBake> {
    let l = subject.articulation.reference_length.max(1e-3);
    let mut clips = Vec::new();
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    for cap in &repertoire.capabilities {
        if options.capabilities.as_ref().is_some_and(|only| !only.contains(&cap.id)) {
            continue;
        }
        let Some(template) = templates.template_of(&cap.performance) else {
            skipped.push(Reason::new(Some(&cap.id), "repertoire.performance", "the template does not resolve".to_string()));
            continue;
        };
        if let Some(r) = requirements_reason(cap, Some(template), subject.articulation) {
            skipped.push(r);
            continue;
        }
        let targets: BTreeMap<String, Target> = template
            .slots
            .iter()
            .map(|s| (s.name.clone(), Target { id: s.name.clone(), position: [0.0, l, 2.0 * l], radius: 0.0, kind: "object".into(), track: None }))
            .collect();
        let probe = instantiate(template, &BTreeMap::new(), &targets)?;
        if probe.sources().any(|s| matches!(s, Source::Locomotion(_) | Source::Steps(_) | Source::Leap(_))) {
            skipped.push(Reason::new(Some(&cap.id), "perform.not_provided", "travel is baked by bake_locomotion, which is not provided".to_string()));
            continue;
        }
        let ax = axes(cap, template);
        let mut names = Vec::new();
        let mut markers = Vec::new();
        for values in grid(&ax) {
            let params: BTreeMap<String, f32> = ax.iter().zip(&values).map(|(a, v)| (a.name.clone(), *v)).collect();
            let mut perf = instantiate(template, &params, &targets)?;
            perf.scene.ground = scene.ground.clone();
            perf.scene.surfaces = scene.surfaces.clone();
            let cp = compile(&perf, &subject, &CompileOptions::default())?;
            let mut clip = bake(&cp, options.fps, &|_, _| BTreeMap::new())?;
            let suffix: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
            clip.name = if suffix.is_empty() { cap.id.clone() } else { format!("{}@{}", cap.id, suffix.join(",")) };
            if markers.is_empty() {
                if let InterruptAt::FromBeat { beat } = &cap.interrupt.at {
                    let beats = &cp.timeline().beats;
                    if let Some(k) = beats.iter().position(|b| &b.id == beat) {
                        markers.push(beats[k].start);
                        markers.extend(beats[k..].iter().map(|b| b.start + b.duration));
                    }
                } else if let InterruptAt::Never {} = &cap.interrupt.at {
                    markers.push(cp.duration());
                }
            }
            names.push(clip.name.clone());
            clips.push(clip);
        }
        entries.push(BlendEntry {
            capability: cap.id.clone(),
            slot: cap.slot,
            mask: cap.mask.clone(),
            axes: ax,
            clips: names,
            interrupt_markers: markers,
            interrupt_always: matches!(cap.interrupt.at, InterruptAt::Always {}),
        });
    }
    let mut transitions = Vec::new();
    for a in &entries {
        for b in entries.iter().filter(|b| b.slot == a.slot && b.capability != a.capability) {
            let blend = repertoire.capabilities.iter().find(|c| c.id == b.capability).and_then(|c| c.blend_in).unwrap_or(repertoire.defaults.blend_in);
            transitions.push(TransitionRow { from: a.capability.clone(), to: b.capability.clone(), crossfade_s: blend });
        }
    }
    Ok(RepertoireBake { clips, table: BlendTable { entries, transitions, skipped } })
}

/// The travel bake (looping cycles with footfall markers, start and stop clips, a speed and
/// turn table) is specified by docs/performer.md section 17 and is not provided: this always
/// returns `perform.not_provided`.
pub fn bake_locomotion(subject: Subject<'_>, repertoire: &Repertoire) -> Result<()> {
    Err(OntogenError::new(
        "perform.not_provided",
        format!("bake_locomotion is specified and not provided; travel of repertoire `{}` for this body cannot be baked", repertoire.id),
    )
    .subject(repertoire.id.as_str())
    .subject(subject.articulation.signature.as_str())
    .hint("host the performer, or bake the non-travel capabilities with bake_repertoire"))
}
