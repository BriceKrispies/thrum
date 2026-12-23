//! Compile (docs/motion-evaluation.md section 2): resolve time, bind and intern, expand the
//! kinematic sources, walk the world events, order, tabulate dynamics.

pub(crate) mod checks;
pub(crate) mod expand;
pub mod fold;
pub(crate) mod time;
pub(crate) mod travel;

use crate::binding::{Binder, BindingClass};
use crate::compiled::*;
use crate::dynamics::{DynamicParams, FollowerParams};
use crate::eval::constraints::{target_world, world_to_space, Kin};
use crate::eval::layers::control_frame;
use crate::eval::EvalCtx;
use crate::library::cycles::{CycleEval, CycleInput};
use crate::library::gestures::{expand_gesture, target_position, GestureInput};
use crate::types::{BoneId, CompileOptions, Origin, OriginId, Subject};
use crate::util::{Rigid, Window};
use expand::{amplitude_applies, key_source, pose_source, KeyedInput, KeyedTracks, RawGoal};
use fold::{EventKey, WalkInput, WorldEvent};
use glam::Vec3;
use std::collections::BTreeMap;
use thrum_gen_core::{Diagnostic, OntogenError, Result, Severity};
use thrum_gen_motion::{validate, ConstraintSpec, GestureSource, Layer, LegacySource, PlantAt, Source, Space, Style, TargetRef, Timeline};
use thrum_gen_rig::{ChannelTable, ControlKind, LimitMode, Unit};
use time::{exempt_mask, StyleField};

/// Interned origins.
#[derive(Default)]
pub(crate) struct Origins {
    pub list: Vec<Origin>,
    index: BTreeMap<Origin, u32>,
}

impl Origins {
    pub fn intern(&mut self, element: &str, kind: &str, phase: Option<String>) -> u32 {
        let o = Origin { element: element.to_string(), kind: kind.to_string(), phase };
        if let Some(&i) = self.index.get(&o) {
            return i;
        }
        let i = self.list.len() as u32;
        self.index.insert(o.clone(), i);
        self.list.push(o);
        i
    }
}

fn motion_mode(m: &thrum_gen_motion::LimitMode) -> LimitMode {
    match m {
        thrum_gen_motion::LimitMode::Clamp {} => LimitMode::Clamp,
        thrum_gen_motion::LimitMode::Allow { excess } => LimitMode::Allow { excess: *excess },
        thrum_gen_motion::LimitMode::Free {} => LimitMode::Free,
    }
}

/// What a source of a layer compiled to, before gestures are expanded.
enum Pending {
    Done(CSource),
    Gesture(GestureSource),
    Skip,
}

struct Ctx<'a> {
    perf: &'a thrum_gen_motion::Performance,
    binder: Binder<'a>,
    origins: Origins,
    warnings: Vec<Diagnostic>,
    raw_goals: Vec<(usize, usize, RawGoal)>,
}

/// Compile a performance against a creature.
///
/// Derived beat durations are resolved by planning their sources ahead of the walk; when the
/// walk's plans end elsewhere (something moved the root first), the timeline is resolved again
/// from the actual ends and the walk repeated, at most three times in all.
pub fn compile(perf: &thrum_gen_motion::Performance, subject: &Subject, options: &CompileOptions) -> Result<CompiledPerformance> {
    let mut cp = compile_pass(perf, subject, options, None)?;
    let first_pass: Vec<Diagnostic> = cp.warnings.iter().filter(|w| w.code == "plan.unresolved_keys").cloned().collect();
    for pass in 1..=3 {
        let stale = checks::stale_beats(perf, &cp);
        if stale.is_empty() {
            break;
        }
        if pass == 3 {
            for (beat, resolved, actual) in stale {
                cp.warnings.push(
                    Diagnostic::warning("motion.derived_duration", format!("beat `{beat}` resolved to {resolved} s, its source's plan gives {actual} s"))
                        .subject(beat.as_str()),
                );
            }
            break;
        }
        let ends: BTreeMap<String, f32> = cp.plans.iter().map(|p| (p.plan.source.clone(), p.planned_end)).collect();
        cp = compile_pass(perf, subject, options, Some(&ends))?;
    }
    for w in first_pass {
        if !cp.warnings.contains(&w) {
            cp.warnings.push(w);
        }
    }
    Ok(cp)
}

fn compile_pass(
    perf: &thrum_gen_motion::Performance,
    subject: &Subject,
    options: &CompileOptions,
    ends: Option<&BTreeMap<String, f32>>,
) -> Result<CompiledPerformance> {
    let diags = validate(perf);
    if let Some(first) = diags.iter().find(|d| d.severity == Severity::Error) {
        return Err(OntogenError::new(&first.code, format!("the performance does not validate: {}", first.message))
            .subjects(first.subjects.clone())
            .with_diagnostics(diags.clone()));
    }
    let select = &options.select;
    let layers: Vec<&Layer> = perf.layers.iter().filter(|l| !l.mute && select.layers.includes(&l.id, l.level)).collect();
    let style = if select.style { perf.style.clone() } else { Style::default() };
    let travels = travel::travels(&layers);
    let first = travel::initial_state(perf, options.start.as_ref());
    let timeline = {
        let input = travel::PlanInput { art: subject.articulation, rig: subject.rig, scene: &perf.scene, style: &style, timeline: &Timeline::default() };
        travel::resolve_timeline(perf, &style, &input, &travels, options.start.as_ref(), ends)?
    };
    let (timeline, pending_beats) = timeline;
    let style_field = StyleField::new(perf, &timeline, select.style);
    let art = subject.articulation;
    let rig = subject.rig;
    let table = ChannelTable::new(art);
    let n = table.len();

    let mut ctx = Ctx {
        perf,
        binder: Binder::new(art),
        origins: Origins::default(),
        warnings: diags.into_iter().filter(|d| d.severity != Severity::Error).collect(),
        raw_goals: Vec::new(),
    };
    ctx.binder.requirements(perf);

    let effectors: Vec<String> = art.controls.iter().filter(|c| matches!(c.kind, ControlKind::Effector | ControlKind::Chain)).map(|c| c.id.clone()).collect();
    let eff_index = |name: &str| effectors.iter().position(|e| e == name).map(|i| i as u32);
    let supports: Vec<u32> = art.supports.iter().filter_map(|s| eff_index(&s.effector)).collect();
    let names = table.names().to_vec();
    let attitude_channels = (0..n as u32).filter(|&i| names[i as usize].starts_with("attitude:")).collect();
    let amplitude_on = names.iter().map(|c| amplitude_applies(art, c)).collect();
    let carriage = carriage(art, &table);
    let drivers = art
        .drivers
        .iter()
        .filter_map(|d| {
            let (_, src) = art.channel(&d.source)?;
            let scale = match src.unit {
                Unit::Deg | Unit::Range => {
                    let s = (src.max - src.neutral).max(src.neutral - src.min);
                    if s.is_finite() && s > 0.0 {
                        s
                    } else {
                        1.0
                    }
                }
                _ => 1.0,
            };
            Some(CDriver {
                id: d.id.clone(),
                target: table.index(&d.target)?,
                source: table.index(&d.source)?,
                factor: d.factor,
                offset: d.offset,
                scale,
                neutral: src.neutral,
            })
        })
        .collect();
    let start = match (&options.start, &perf.start_state) {
        (Some(s), _) => s.root.clone(),
        (None, Some(doc)) => doc.root.clone(),
        (None, None) => perf.start.clone(),
    };
    // A start state places the root at its world height; otherwise the root rests on the ground.
    let lift = match (&options.start, &perf.start_state) {
        (None, Some(doc)) => doc.root.position[1] - perf.scene.height(doc.root.position[0], doc.root.position[2]),
        _ => 0.0,
    };
    let defaults = [start.position[0], start.position[2], start.heading_deg, lift];
    let mut roots: [RootTimeline; 4] = Default::default();
    for (k, r) in roots.iter_mut().enumerate() {
        r.default = defaults[k];
    }
    let root_channels = ROOT_CHANNELS.map(|c| table.index(c));

    let mut cp = CompiledPerformance {
        id: perf.id.clone(),
        name: perf.name.clone(),
        looping: perf.timing.looping,
        duration: timeline.total,
        art: art.clone(),
        rig: rig.clone(),
        graph: subject.graph.clone(),
        solver: Solver(std::sync::Arc::new(thrum_gen_rig::SolvePlan::new(art, rig))),
        table,
        bone_index: rig.bones.iter().enumerate().map(|(i, b)| (b.id.clone(), i as u32)).collect(),
        landmarks: art.landmarks.keys().cloned().collect(),
        effectors: effectors.clone(),
        origins: Vec::new(),
        timeline,
        style: style_field,
        layers: Vec::new(),
        roots,
        root_channels,
        constraints: Vec::new(),
        goals: Vec::new(),
        limits: Vec::new(),
        followers: FollowerParams { dynamics: Vec::new(), reference_length: art.reference_length },
        follower_rows: Vec::new(),
        follower_input_rows: Vec::new(),
        scene: perf.scene.clone(),
        binding: Binder::new(art).report(perf),
        warnings: Vec::new(),
        expansions: BTreeMap::new(),
        attitude_channels,
        amplitude_on,
        supports,
        carriage,
        drivers,
        fold_rank: 0,
        opening: None,
        plans: Vec::new(),
        stances: Vec::new(),
        airborne: Vec::new(),
        slides: Vec::new(),
        heights: Vec::new(),
        exceptions: perf.policies.exceptions.clone(),
        contact_effs: Vec::new(),
        contact_rows: Vec::new(),
        select: select.clone(),
        collide: None,
        compile_key: checks::compile_key(perf, select),
        beat_info: perf.timing.beats.iter().map(|b| (b.purpose.clone(), b.emotion.clone())).collect(),
        key_info: Vec::new(),
    };

    // Layers and their kinematic sources.
    let mut pending: Vec<(usize, Vec<Pending>, Option<Vec<bool>>)> = Vec::new();
    let mut masks: Vec<Option<Vec<bool>>> = Vec::new();
    let mut order = 0usize;
    for layer in &layers {
        let li = cp.layers.len();
        let mask = if layer.mask.is_empty() {
            None
        } else {
            let mut m = vec![false; n];
            for p in &layer.mask {
                for c in ctx.binder.pattern(&layer.id, p) {
                    if let Some(i) = cp.table.index(&c) {
                        m[i as usize] = true;
                    }
                }
            }
            Some(m)
        };
        let weight = if layer.weight.keys.is_empty() {
            None
        } else {
            let times = layer.weight.key_times(&cp.timeline)?;
            let o = ctx.origins.intern(&layer.id, "layer", None);
            Some(time::compile_track(&layer.weight, &times, OriginId(o)))
        };
        let exempt = exempt_mask(&layer.style_exempt);
        cp.layers.push(CLayer { id: layer.id.clone(), mode: layer.mode, level: layer.level, weight, exempt, sources: Vec::new() });
        let mut list = Vec::new();
        for src in &layer.sources {
            order += 1;
            list.push(compile_source(&mut ctx, &mut cp, li, order, src, mask.as_ref())?);
        }
        masks.push(mask.clone());
        pending.push((li, list, mask));
    }
    let total = cp.duration;
    for r in cp.roots.iter_mut() {
        r.build(total);
    }

    // Gestures, now that the root is known.
    let mut gesture_constraints = Vec::new();
    for (li, list, mask) in pending {
        let mut sources = Vec::new();
        for p in list {
            match p {
                Pending::Done(s) => sources.push(s),
                Pending::Skip => {}
                Pending::Gesture(g) => {
                    let si = sources.len();
                    if let Some((s, cons)) = compile_gesture(&mut ctx, &mut cp, li, si, &g, mask.as_ref())? {
                        sources.push(s);
                        gesture_constraints.extend(cons);
                    } else if let Some(e) = cp.expansions.get(&g.id) {
                        gesture_constraints.extend(e.constraints.iter().cloned().map(|c| (c, g.id.clone())));
                    }
                }
            }
        }
        cp.layers[li].sources = sources;
    }

    // Constraints.
    if select.constraints {
        let mut all: Vec<(thrum_gen_motion::Constraint, Option<String>)> = perf.constraints.iter().cloned().map(|c| (c, None)).collect();
        all.extend(gesture_constraints.into_iter().map(|(c, g)| (c, Some(g))));
        for (c, gesture) in &all {
            compile_constraint(&mut ctx, &mut cp, c, gesture.as_deref())?;
        }
        let raw = std::mem::take(&mut ctx.raw_goals);
        for (li, si, g) in raw {
            compile_goal_track(&mut ctx, &mut cp, li, si, g);
        }
    }

    // Limit policies.
    for p in &perf.policies.limits {
        let mut bones = vec![false; rig.bones.len()];
        let mut channels = Vec::new();
        for pat in &p.channels {
            for c in ctx.binder.pattern(&p.id, pat) {
                if let Some((ctl, _)) = art.channel(&c) {
                    for b in &ctl.bones {
                        if let Some(&i) = cp.bone_index.get(b) {
                            bones[i as usize] = true;
                        }
                    }
                }
                channels.push(c);
            }
        }
        let window = match &p.span {
            Some(s) => Some(cp.timeline.span(s)?),
            None => None,
        };
        cp.limits.push(CLimit { window, mode: motion_mode(&p.mode), bones, channels });
    }

    // Dynamics.
    if select.dynamics {
        for d in &perf.dynamics {
            compile_dynamic(&mut ctx, &mut cp, d)?;
        }
    }

    // Binding.
    let report = std::mem::replace(&mut ctx.binder, Binder::new(art)).report(perf);
    if report.class == BindingClass::Invalid {
        let diags = report
            .issues
            .iter()
            .map(|i| Diagnostic::new(i.severity, "motion.binding", i.reason.clone()).subject(i.element.as_str()).subject(i.name.as_str()))
            .collect();
        return Err(OntogenError::new("motion.binding", "the body does not meet the performance's requirements")
            .subjects(report.issues.iter().filter(|i| i.required).map(|i| i.name.clone()))
            .hint("bind the performance to a body with the required controls, or change its requirements")
            .with_diagnostics(diags));
    }
    cp.binding = report;
    cp.origins = std::mem::take(&mut ctx.origins.list);

    // Order the world events and walk them.
    let n_layers = cp.layers.len();
    let mut keyed: Vec<(EventKey, usize)> = cp
        .constraints
        .iter()
        .enumerate()
        .map(|(i, c)| (EventKey { start: c.window.from, layer: n_layers, priority: c.priority, id: c.id.clone() }, i))
        .collect();
    keyed.sort_by(|a, b| a.0.order(&b.0).then(a.1.cmp(&b.1)));
    let mut events = Vec::new();
    for (rank, (key, i)) in keyed.into_iter().enumerate() {
        cp.constraints[i].rank = rank as u32 + 1;
        if cp.constraints[i].uncaptured() {
            events.push((key, WorldEvent::ConstraintStart { constraint: i }));
        }
    }
    for (i, t) in travels.iter().enumerate() {
        let Some((start, _)) = travel::start_of(t, &cp.timeline) else {
            return Err(OntogenError::new("motion.time_ref", format!("the start of `{}` does not resolve", t.id())).subject(t.id()));
        };
        events.push((EventKey { start, layer: t.layer, priority: 0, id: t.id().to_string() }, WorldEvent::Travel { travel: i }));
    }
    events.sort_by(|a, b| a.0.order(&b.0));
    cp.fold_rank = u32::MAX;
    if let Some(doc) = &perf.start_state {
        cp.opening = Some(crate::snapshot::opening(&cp, doc));
    }
    fold::walk(&mut cp, &events, &WalkInput { travels: &travels, masks: &masks, style: &style, first })?;
    if let Some(doc) = &perf.start_state {
        // Plans add tracks during the walk: the opening is taken again against the final state.
        cp.opening = None;
        cp.opening = Some(crate::snapshot::opening(&cp, doc));
    }
    checks::upper_layer_conflicts(&mut cp);
    checks::unresolved_keys(&mut cp, &travels, &pending_beats);
    let mut contact_effs = cp.supports.clone();
    for c in &cp.constraints {
        if let CKind::Plant { limb, .. } = &c.kind {
            if !contact_effs.contains(&limb.eff) {
                contact_effs.push(limb.eff);
            }
        }
    }
    cp.contact_effs = contact_effs;

    // Self-collision correction table (docs/motion-evaluation.md section 6.7): after the world
    // events are fixed, before the followers, which are stepped against the corrected poses.
    if let Some(opts) = select.collide.as_ref().filter(|o| o.active()) {
        crate::collide::tabulate(&mut cp, opts);
    }

    // Dynamics table.
    let (rows, contacts, inputs, residual) = crate::dynamics::tabulate(&cp);
    cp.follower_rows = rows;
    cp.follower_input_rows = inputs;
    cp.contact_rows = contacts;
    ctx.warnings.extend(residual);

    // Loop check.
    if cp.looping {
        if let Some(w) = checks::loop_mismatch(&cp) {
            ctx.warnings.push(w);
        }
    }
    let mut warnings = ctx.warnings;
    warnings.append(&mut cp.warnings);
    cp.warnings = warnings;
    Ok(cp)
}

/// The channels the additive style attitudes write.
fn carriage(art: &thrum_gen_rig::Articulation, table: &ChannelTable) -> Carriage {
    let mut c = Carriage::default();
    let mut put = |slot: usize, name: String, amount: f32| {
        if let Some(i) = table.index(&name) {
            c.entries[slot].push((i, amount));
        }
    };
    put(0, "attitude:posture".into(), 1.0);
    let trunk = art.trunk().map(str::to_string);
    for n in art.group("spine").iter().filter(|id| Some(id.as_str()) != trunk.as_deref()) {
        put(1, format!("{n}:lift"), 0.4);
    }
    if let Some(h) = art.head() {
        if h.kind == ControlKind::Orient {
            put(1, format!("{}:pitch", h.id), 10.0);
        }
    }
    for t in art.group("tail") {
        put(2, format!("{t}:lift"), 0.6);
    }
    for e in art.group("ears") {
        match art.control(e).map(|c| c.kind) {
            Some(ControlKind::Orient) => put(3, format!("{e}:pitch"), 20.0),
            _ => put(3, format!("{e}:lift"), 0.5),
        }
    }
    c
}

fn window_of(cp: &CompiledPerformance, span: &Option<thrum_gen_motion::Span>, bi: f32, bo: f32) -> Result<Window> {
    let (a, b) = match span {
        Some(s) => cp.timeline.span(s)?,
        None => (0.0, cp.duration),
    };
    Ok(Window::new(a, b, bi, bo))
}

/// Split keyed tracks into layer sources (masked) and root writers.
#[allow(clippy::too_many_arguments)]
fn place_tracks(
    cp: &mut CompiledPerformance,
    li: usize,
    order: usize,
    id: &str,
    kind: &'static str,
    origin: u32,
    window: Window,
    tracks: KeyedTracks,
    mask: Option<&Vec<bool>>,
) -> CSource {
    let mut channels = Vec::new();
    let mut list = Vec::new();
    for (name, tr) in tracks.tracks {
        if let Some(k) = ROOT_CHANNELS.iter().position(|r| *r == name) {
            cp.roots[k].writers.push(RootWriter { layer: li, order, source: id.to_string(), origin, window, track: tr });
            continue;
        }
        let Some(c) = cp.table.index(&name) else { continue };
        if mask.is_some_and(|m| !m[c as usize]) {
            continue;
        }
        channels.push(c);
        list.push(tr);
    }
    CSource { id: id.to_string(), kind, origin, window, channels, body: SourceBody::Tracks(list), generated: false }
}

/// Move a source's pose keys into the compiled table (offsetting the keys' indices) and report
/// channels first keyed after the source's first pose (`motion.late_first_key`).
fn adopt_keys(cp: &mut CompiledPerformance, warnings: &mut Vec<Diagnostic>, source: &str, tracks: &mut KeyedTracks) {
    let base = cp.key_info.len() as u32;
    for (_, tr) in tracks.tracks.iter_mut() {
        for k in tr.keys.iter_mut().filter(|k| k.info != time::NO_INFO) {
            k.info += base;
        }
    }
    cp.key_info.append(&mut tracks.infos);
    if !tracks.late.is_empty() {
        let mut d = Diagnostic::info(
            "motion.late_first_key",
            format!("in `{source}` these channels are first keyed after its first pose and blend in from neutral: {}", tracks.late.join(", ")),
        )
        .subject(source);
        for c in &tracks.late {
            d = d.subject(c.as_str());
        }
        warnings.push(d);
    }
}

fn keyed_input<'a>(cp: &'a CompiledPerformance, perf: &thrum_gen_motion::Performance, li: usize, source_from: f32) -> KeyedInput<'a> {
    let layer = &cp.layers[li];
    KeyedInput {
        art: &cp.art,
        table: &cp.table,
        timeline: &cp.timeline,
        style: &cp.style,
        layer_exempt: layer.exempt,
        level: layer.level,
        snap_fps: if perf.timing.snap { perf.timing.fps } else { None },
        source_from,
    }
}

fn compile_source(ctx: &mut Ctx, cp: &mut CompiledPerformance, li: usize, order: usize, src: &Source, mask: Option<&Vec<bool>>) -> Result<Pending> {
    let perf = ctx.perf;
    match src {
        Source::Poses(p) => {
            let window = window_of(cp, &p.span, p.blend_in, p.blend_out)?;
            let origin = ctx.origins.intern(&p.id, "poses", None);
            let keys = p.keys.clone();
            let of_key = move |k: usize| (keys[k].id.clone(), "pose", None);
            let tracks = {
                let input = keyed_input(cp, perf, li, window.from);
                pose_source(p, &input, &mut ctx.origins, &of_key, &mut ctx.binder, &mut ctx.warnings)?
            };
            let mut tr = tracks;
            adopt_keys(cp, &mut ctx.warnings, &p.id, &mut tr);
            let raw = std::mem::take(&mut tr.goals);
            let s = place_tracks(cp, li, order, &p.id, "poses", origin, window, tr, mask);
            Ok(Pending::Done(with_goals(ctx, li, s, raw)))
        }
        Source::Keys(k) => {
            let window = window_of(cp, &k.span, k.blend_in, k.blend_out)?;
            let origin = ctx.origins.intern(&k.id, "keys", None);
            let tracks = {
                let input = keyed_input(cp, perf, li, window.from);
                key_source(k, &input, origin, &mut ctx.binder, &mut ctx.warnings)?
            };
            Ok(Pending::Done(place_tracks(cp, li, order, &k.id, "keys", origin, window, tracks, mask)))
        }
        Source::Cycle(c) => {
            let window = window_of(cp, &c.span, c.blend_in, c.blend_out)?;
            let origin = ctx.origins.intern(&c.id, "cycle", None);
            let mut noise = Vec::new();
            for p in &c.channels {
                for ch in ctx.binder.pattern(&c.id, p) {
                    if let Some(i) = cp.table.index(&ch) {
                        if !ch.starts_with("root:") && !noise.contains(&i) {
                            noise.push(i);
                        }
                    }
                }
            }
            let input = CycleInput {
                art: &cp.art,
                table: &cp.table,
                timeline: &cp.timeline,
                style: &cp.style,
                exempt: cp.layers[li].exempt,
                window,
                perf_id: &perf.id,
                perf_seed: perf.seed,
                origin: OriginId(origin),
                noise_channels: noise,
            };
            let (mut eval, channels) = CycleEval::compile(c, &input)?;
            let keep: Vec<bool> = channels.iter().map(|&ch| mask.is_none_or(|m| m[ch as usize])).collect();
            let channels: Vec<u32> = channels.iter().zip(&keep).filter(|(_, k)| **k).map(|(c, _)| *c).collect();
            eval.outputs = eval.outputs.iter().zip(&keep).filter(|(_, k)| **k).map(|(o, _)| *o).collect();
            Ok(Pending::Done(CSource { id: c.id.clone(), kind: "cycle", origin, window, channels, body: SourceBody::Cycle(Box::new(eval)), generated: false }))
        }
        Source::Gesture(g) => Ok(Pending::Gesture(g.clone())),
        Source::Legacy(l) => Ok(legacy(ctx, cp, l, mask)?.map_or(Pending::Skip, Pending::Done)),
        Source::Locomotion(_) | Source::Steps(_) | Source::Leap(_) => Ok(Pending::Skip),
    }
}

fn with_goals(ctx: &mut Ctx, li: usize, s: CSource, raw: Vec<RawGoal>) -> CSource {
    // The source's index in its layer is fixed when the layer's list is assembled; goals keep
    // the source id and find it then.
    for g in raw {
        ctx.raw_goals.push((li, usize::MAX, RawGoal { subject: format!("{}\u{1}{}", s.id, g.subject), keys: g.keys }));
    }
    s
}

fn legacy(ctx: &mut Ctx, cp: &mut CompiledPerformance, l: &LegacySource, mask: Option<&Vec<bool>>) -> Result<Option<CSource>> {
    let window = window_of(cp, &l.span, l.blend_in, l.blend_out)?;
    let origin = ctx.origins.intern(&l.id, "legacy", None);
    let mut channels = Vec::new();
    let mut slots = Vec::new();
    for (b, bone) in cp.rig.bones.iter().enumerate().skip(1) {
        let mut comps: Vec<(&str, LegacySlot)> = match bone.joint.kind {
            thrum_gen_core::JointKind::Ball => {
                vec![("swing.x", LegacySlot::SwingX), ("swing.z", LegacySlot::SwingZ), ("twist", LegacySlot::Twist)]
            }
            thrum_gen_core::JointKind::Hinge => vec![("rx", LegacySlot::Rx)],
            thrum_gen_core::JointKind::Fixed => Vec::new(),
        };
        comps.extend([("tx", LegacySlot::T(0)), ("ty", LegacySlot::T(1)), ("tz", LegacySlot::T(2))]);
        for (c, slot) in comps {
            let Some(i) = cp.table.index(&format!("joint:{}:{c}", bone.id)) else { continue };
            if mask.is_some_and(|m| !m[i as usize]) {
                continue;
            }
            channels.push(i);
            slots.push((b, slot));
        }
    }
    let mut params = thrum_gen_animation::default_params(&cp.graph.family);
    for (k, v) in &l.params {
        params.insert(k.clone(), *v);
    }
    let emotion = l.emotion.as_ref().map(|e| thrum_gen_core::Emotion { name: e.name.clone(), intensity: e.intensity });
    let eval = LegacyEval { animation: l.animation.clone(), params, emotion, slots };
    Ok(Some(CSource { id: l.id.clone(), kind: "legacy", origin, window, channels, body: SourceBody::Legacy(Box::new(eval)), generated: false }))
}

type GestureOut = Option<(CSource, Vec<(thrum_gen_motion::Constraint, String)>)>;

fn compile_gesture(ctx: &mut Ctx, cp: &mut CompiledPerformance, li: usize, _si: usize, g: &GestureSource, mask: Option<&Vec<bool>>) -> Result<GestureOut> {
    let at = cp.timeline.seconds(&g.at)?;
    let root = cp.root_at(at);
    let rootp = (Vec3::from_array(root.translation), cp.roots[2].value(at));
    let bind = thrum_gen_rig::bind_pose(&cp.rig);
    let head = thrum_gen_rig::landmark_position(&cp.art, &cp.rig, &bind, "head").map_or(Vec3::new(0.0, cp.art.body.height, 0.0), Vec3::from_array);
    let target = g.target.as_ref().and_then(|t| target_position(t, &cp.scene, &cp.timeline, at, &cp.art, &cp.rig, rootp));
    let input = GestureInput { art: &cp.art, table: &cp.table, timeline: &cp.timeline, style: cp.style.at(at), target, root: rootp, head };
    let expansion = expand_gesture(g, &input)?;
    if let Some([nominal, room]) = expansion.compressed {
        ctx.warnings.push(
            Diagnostic::warning(
                "motion.gesture_compressed",
                format!("gesture `{}` lasts {nominal} s but only {room} s remain; its keys are compressed into them", g.id),
            )
            .subject(g.id.as_str()),
        );
    }
    let cons: Vec<(thrum_gen_motion::Constraint, String)> = expansion.constraints.iter().cloned().map(|c| (c, g.id.clone())).collect();
    let out = match &expansion.poses {
        Some(p) => {
            let window = Window::new(0.0, cp.duration, 0.0, 0.0);
            let origin = ctx.origins.intern(&g.id, "gesture", None);
            let phases = expansion.phases.clone();
            let gid = g.id.clone();
            let of_key = move |k: usize| (gid.clone(), "gesture", phases.get(k).cloned());
            let tracks = {
                let input = keyed_input(cp, ctx.perf, li, 0.0);
                pose_source(p, &input, &mut ctx.origins, &of_key, &mut ctx.binder, &mut ctx.warnings)?
            };
            let mut tracks = tracks;
            adopt_keys(cp, &mut Vec::new(), &g.id, &mut tracks);
            Some((place_tracks(cp, li, 0, &g.id, "gesture", origin, window, tracks, mask), cons))
        }
        None => None,
    };
    cp.expansions.insert(g.id.clone(), expansion);
    Ok(out)
}

fn ctarget(ctx: &mut Ctx, cp: &CompiledPerformance, element: &str, t: &TargetRef) -> Option<CTarget> {
    match t {
        TargetRef::Scene { id } => match cp.scene.targets.iter().position(|s| s.id == *id) {
            Some(i) => Some(CTarget::Scene(i)),
            None => {
                ctx.binder.landmark(element, &format!("scene:{id}"));
                None
            }
        },
        TargetRef::Point { point } => Some(CTarget::Point(Vec3::from_array(*point))),
        TargetRef::Landmark { id } => ctx.binder.landmark(element, id).then(|| CTarget::Landmark(id.clone())),
        TargetRef::Relative { anchor, offset_len } => {
            ctx.binder.landmark(element, anchor).then(|| CTarget::Relative(anchor.clone(), Vec3::from_array(*offset_len)))
        }
    }
}

/// An effector control, or the chain whose tip a landmark names.
fn limb_of(ctx: &mut Ctx, cp: &CompiledPerformance, element: &str, name: &str) -> Option<Limb> {
    let eff = |n: &str| cp.effectors.iter().position(|e| e == n).map(|i| Limb { eff: i as u32, control: n.to_string() });
    if let Some(l) = eff(name).filter(|l| cp.art.control(&l.control).is_some_and(|c| c.kind == ControlKind::Effector)) {
        return Some(l);
    }
    if let Some(chain) = name.strip_suffix(".tip") {
        if let Some(l) = eff(chain).filter(|l| cp.art.chain(&l.control).is_some()) {
            return Some(l);
        }
    }
    if cp.art.chain(name).is_some() {
        return eff(name);
    }
    ctx.binder.landmark(element, name);
    None
}

fn compile_constraint(ctx: &mut Ctx, cp: &mut CompiledPerformance, c: &thrum_gen_motion::Constraint, gesture: Option<&str>) -> Result<()> {
    let (a, b) = cp.timeline.span(&c.span)?;
    let window = Window::new(a, b, c.blend_in, c.blend_out);
    let origin = match gesture {
        Some(g) => ctx.origins.intern(g, "gesture", Some("action".into())),
        None => ctx.origins.intern(&c.id, "constraint", None),
    };
    let base = |kind: CKind| CConstraint { id: c.id.clone(), origin, window, weight: c.weight, priority: c.priority, tolerance: c.tolerance, rank: 0, kind };
    let control_bones = |cp: &CompiledPerformance, id: &str| -> Vec<usize> {
        cp.art.control(id).map(|ctl| ctl.bones.iter().filter_map(|b| cp.bone_index.get(b).map(|&i| i as usize)).collect()).unwrap_or_default()
    };
    match &c.spec {
        ConstraintSpec::Plant { effector, at, resting } => {
            for e in ctx.binder.effectors(&c.id, effector) {
                let Some(limb) = limb_of(ctx, cp, &c.id, &e) else { continue };
                let point = match at {
                    PlantAt::Current {} => None,
                    PlantAt::Point { point } => Some(Vec3::from_array(*point)),
                    PlantAt::Ground { x, z } => Some(Vec3::new(*x, cp.scene.height(*x, *z), *z)),
                };
                cp.constraints.push(base(CKind::Plant { limb, at: at.clone(), point, release: None, resting: *resting }));
            }
        }
        ConstraintSpec::Reach { effector, target, offset } => {
            if let (Some(limb), Some(t)) = (limb_of(ctx, cp, &c.id, effector), ctarget(ctx, cp, &c.id, target)) {
                cp.constraints.push(base(CKind::Reach { limb, target: t, offset: Vec3::from_array(*offset) }));
            }
        }
        ConstraintSpec::LookAt { target, head_share, eyes, lead } => {
            if let Some(t) = ctarget(ctx, cp, &c.id, target) {
                cp.constraints.push(base(CKind::LookAt { target: t, head_share: *head_share, eyes: *eyes, lead: lead.clone() }));
            }
        }
        ConstraintSpec::Keep { landmark, space } => {
            if !ctx.binder.landmark(&c.id, landmark) {
                return Ok(());
            }
            if let Space::Landmark { id } = space {
                if !ctx.binder.landmark(&c.id, id) {
                    return Ok(());
                }
            }
            let lm = cp.landmarks.iter().position(|l| l == landmark).unwrap_or(0) as u32;
            let limb = if landmark == "body" {
                None
            } else {
                match limb_of(ctx, cp, &c.id, landmark) {
                    Some(l) => Some(l),
                    None => return Ok(()),
                }
            };
            cp.constraints.push(base(CKind::Keep { landmark: lm, limb, space: space.clone(), point: None }));
        }
        ConstraintSpec::Balance { margin } => cp.constraints.push(base(CKind::Balance { margin: *margin })),
        ConstraintSpec::Rest { on, offset_len, radius_len, at } => {
            if !ctx.binder.landmark(&c.id, on) {
                return Ok(());
            }
            let l = cp.art.reference_length;
            let Some(thrum_gen_rig::LandmarkDef::Bone(b)) = cp.art.landmarks.get(on) else {
                ctx.binder.landmark(&c.id, &format!("{on} (a rest needs a landmark on a bone)"));
                return Ok(());
            };
            let Some(&bone) = cp.bone_index.get(&b.bone) else { return Ok(()) };
            let local = Vec3::from_array(b.offset) + Vec3::from_array(*offset_len) * l;
            let point = match at {
                thrum_gen_motion::RestAt::World { position } => Some(Vec3::from_array(*position)),
                _ => None,
            };
            cp.constraints.push(base(CKind::Rest { landmark: on.clone(), bone: bone as usize, local, radius: radius_len * l, at: at.clone(), point }));
        }
        ConstraintSpec::Aim { control, target, axis } => {
            if let (Some(ci), Some(t)) = (ctx.binder.control(&c.id, control), ctarget(ctx, cp, &c.id, target)) {
                let bones = control_bones(cp, control);
                cp.constraints.push(base(CKind::Aim { control: ci as u32, bones, target: t, axis: Vec3::from_array(*axis) }));
            }
        }
        ConstraintSpec::Level { control, axes } => {
            if let Some(ci) = ctx.binder.control(&c.id, control) {
                let bones = control_bones(cp, control);
                let body = control == "body";
                cp.constraints.push(base(CKind::Level { control: ci as u32, bones, axes: *axes, body, rot0: None, angles0: None }));
            }
        }
    }
    Ok(())
}

fn compile_goal_track(ctx: &mut Ctx, cp: &mut CompiledPerformance, li: usize, _si: usize, g: RawGoal) {
    let Some((source_id, subject)) = g.subject.split_once('\u{1}') else { return };
    let Some(si) = cp.layers[li].sources.iter().position(|s| s.id == source_id) else { return };
    let element = format!("{source_id}/goal");
    let Some(limb) = limb_of(ctx, cp, &element, subject) else { return };
    let mut keys = Vec::with_capacity(g.keys.len());
    for (t, interp, goal) in g.keys {
        let goal = goal.and_then(|(pg, origin)| {
            let space = match &pg.space {
                Space::World {} => CSpace::World,
                Space::Root {} => CSpace::Root,
                Space::Body {} => CSpace::Body,
                Space::Landmark { id } => CSpace::Landmark(cp.landmarks.iter().position(|l| l == id)? as u32),
            };
            let point = match &pg.target {
                TargetRef::Point { point } => Vec3::from_array(*point),
                other => {
                    let target = ctarget(ctx, cp, &element, other)?;
                    let kctx = EvalCtx::kinematic(0);
                    let cf = control_frame(cp, t, None, &kctx);
                    let r = Rigid::of(&cf.root);
                    let mut kin = Kin::new(cp, &cf.values, t);
                    let world = target_world(cp, &target, t, &r, &mut kin)?;
                    world_to_space(&space, world, &r, &mut kin)
                }
            };
            Some((space, point, pg.weight, origin))
        });
        keys.push(GoalKey { t, interp, goal });
    }
    cp.goals.push(GoalTrack { layer: li, source: si, limb, keys });
}

fn compile_dynamic(ctx: &mut Ctx, cp: &mut CompiledPerformance, d: &thrum_gen_motion::Dynamic) -> Result<()> {
    let (bones, chain): (Vec<String>, Option<String>) = if let Some(ch) = cp.art.chain(&d.target) {
        (ch.joints.clone(), Some(ch.control.clone()))
    } else if let Some(ctl) = cp.art.control(&d.target).filter(|c| matches!(c.kind, ControlKind::Orient | ControlKind::Joint)) {
        (ctl.bones.iter().take(1).cloned().collect(), None)
    } else {
        ctx.binder.control(&d.id, &d.target);
        return Ok(());
    };
    let idx: Vec<u32> = bones.iter().filter_map(|b| cp.bone_index.get(b).copied()).collect();
    if idx.is_empty() {
        return Ok(());
    }
    let n = idx.len();
    let s = (0..n).map(|i| if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 }).collect();
    let lengths = idx.iter().map(|&b| cp.rig.bones[b as usize].length).collect();
    let w = window_of(cp, &d.span, d.blend_in, d.blend_out)?;
    let origin = ctx.origins.intern(&d.id, "dynamic", None);
    cp.followers.dynamics.push(DynamicParams {
        id: d.id.clone(),
        origin: OriginId(origin),
        chain,
        bones: idx.into_iter().map(BoneId).collect(),
        s,
        lengths,
        frequency_hz: d.frequency_hz,
        damping: d.damping,
        gain: d.gain,
        falloff: d.falloff,
        drag: d.drag,
        gravity: d.gravity,
        window: [w.from, w.to, w.blend_in, w.blend_out],
    });
    Ok(())
}
