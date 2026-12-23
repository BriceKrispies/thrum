//! Perception with explicit limits, memory, appraisal and attention.
use crate::state::{MemoryEntry, MindState, Percept, PerceptClass};
use crate::MindCtx;
use std::collections::BTreeSet;
use thrum_core::def::{PerceptionDef, Personality};
use thrum_core::intent::SenseEvent;
use thrum_core::math::{decay, lerp};
use thrum_core::trace::{Stage, TraceEvent};
use thrum_core::Vec3;

/// Seconds a heard sound stays as a (remembered) percept.
const SOUND_LIFETIME: f32 = 2.0;
/// Margin a challenger must beat the current focus by.
const FOCUS_MARGIN: f32 = 0.15;

/// Event-driven impulses gathered while sensing this tick.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Impulses {
    /// Raw startle strength in [0, 1] (startle, loud sound, rough touch).
    pub startle: f32,
    /// Gentle touch strength in [0, 1].
    pub gentle: f32,
}

fn segment_hits_sphere(a: Vec3, b: Vec3, c: Vec3, r: f32) -> bool {
    let ab = b - a;
    let len2 = ab.length_squared();
    let t = if len2 < 1e-12 { 0.0 } else { ((c - a).dot(ab) / len2).clamp(0.0, 1.0) };
    (a + ab * t - c).length() < r
}

fn visible_to(ctx: &MindCtx, per: &PerceptionDef, id: &str, pos: Vec3) -> bool {
    let body = ctx.body;
    if (pos - body.pos).length() <= per.near_sense {
        return true;
    }
    let to = pos - body.eye_pos;
    let range = per.view_range * lerp(0.35, 1.0, ctx.env.light.clamp(0.0, 1.0));
    if to.length() > range {
        return false;
    }
    let h = Vec3::new(to.x, 0.0, to.z);
    let hd = Vec3::new(body.head_dir.x, 0.0, body.head_dir.z);
    if h.length() > 1e-4 && hd.length() > 1e-4 {
        let cos = h.normalize().dot(hd.normalize()).clamp(-1.0, 1.0);
        if cos.acos() > (per.fov_deg * 0.5).to_radians() {
            return false;
        }
    }
    !ctx.objects.iter().any(|o| o.solid && o.id != id && segment_hits_sphere(body.eye_pos, pos, o.pos, o.radius))
}

fn bump_valence(st: &mut MindState, id: &str, delta: f32) {
    let m = st.memory.entry(id.to_string()).or_default();
    m.valence = (m.valence + delta).clamp(-1.0, 1.0);
}

/// The non-sound percept nearest to `pos` within `radius`.
fn nearest_thing(st: &MindState, pos: Vec3, radius: f32) -> Option<String> {
    let mut best: Option<(f32, &str)> = None;
    for p in st.percepts.values() {
        if p.class == PerceptClass::Sound {
            continue;
        }
        let d = (p.pos - pos).length();
        if d <= radius && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, p.id.as_str()));
        }
    }
    best.map(|(_, id)| id.to_string())
}

struct Sighting<'a> {
    id: &'a str,
    class: PerceptClass,
    pos: Vec3,
    radius: f32,
}

fn observe(st: &mut MindState, ctx: &MindCtx, s: &Sighting, out: &mut Vec<TraceEvent>) {
    let body = ctx.body;
    let d = (s.pos - body.pos).length();
    let dir = (s.pos - body.pos).normalize_or_zero();
    if let Some(p) = st.percepts.get_mut(s.id) {
        if p.visible {
            let v_obs = (s.pos - p.pos) / ctx.dt;
            p.vel += (v_obs - p.vel) * decay(0.2, ctx.dt);
        } else {
            p.vel = Vec3::ZERO;
        }
        p.pos = s.pos;
        p.radius = s.radius;
        p.visible = true;
        p.unseen = 0.0;
        p.last_seen = ctx.tick;
        p.distance = d;
        p.closing_speed = -p.vel.dot(dir);
    } else {
        let first_ever = !st.memory.contains_key(s.id);
        st.percepts.insert(
            s.id.to_string(),
            Percept {
                id: s.id.to_string(),
                class: s.class,
                pos: s.pos,
                vel: Vec3::ZERO,
                distance: d,
                visible: true,
                first_seen: ctx.tick,
                last_seen: ctx.tick,
                closing_speed: 0.0,
                radius: s.radius,
                unseen: 0.0,
                familiarity: 0.0,
                valence: 0.0,
                novelty: 1.0,
                threat: 0.0,
                interest: 0.0,
                salience: 0.0,
            },
        );
        if first_ever && s.class != PerceptClass::Sound {
            let kind = if s.class == PerceptClass::Creature { "creature" } else { "object" };
            out.push(
                TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Perception, "perception.appear", format!("noticed {kind} {} at {d:.2} m", s.id))
                    .cause(s.id)
                    .data(serde_json::json!({ "distance": d, "class": s.class })),
            );
            st.note(ctx.tick, "appear", s.id);
        }
    }
}

/// Heard sound or startle: create or refresh the short-lived sound percept.
fn hear(st: &mut MindState, ctx: &MindCtx, id: &str, pos: Vec3, loudness: f32) {
    let radius = 0.1 + 0.25 * loudness.clamp(0.0, 1.0);
    let s = Sighting { id, class: PerceptClass::Sound, pos, radius };
    let mut sink = Vec::new();
    observe(st, ctx, &s, &mut sink);
    // Sounds do not move: no velocity estimate.
    if let Some(p) = st.percepts.get_mut(id) {
        p.vel = Vec3::ZERO;
        p.closing_speed = 0.0;
    }
}

/// Take in objects, creatures and events; age and drop what is no longer sensed.
pub(crate) fn sense(st: &mut MindState, ctx: &MindCtx, per: &PerceptionDef, out: &mut Vec<TraceEvent>) -> Impulses {
    let body = ctx.body;
    let mut imp = Impulses::default();
    let mut seen_now: BTreeSet<String> = BTreeSet::new();

    let mut sightings: Vec<Sighting> = Vec::new();
    for o in ctx.objects {
        if o.id != ctx.creature_id && visible_to(ctx, per, &o.id, o.pos) {
            sightings.push(Sighting { id: &o.id, class: PerceptClass::Object, pos: o.pos, radius: o.radius });
        }
    }
    for c in ctx.others {
        if c.id != ctx.creature_id && visible_to(ctx, per, &c.id, c.pos) {
            sightings.push(Sighting { id: &c.id, class: PerceptClass::Creature, pos: c.pos, radius: c.radius });
        }
    }
    for s in &sightings {
        observe(st, ctx, s, out);
        seen_now.insert(s.id.to_string());
    }

    for e in ctx.events {
        match e {
            SenseEvent::Sound { pos, loudness, label } => {
                let d = (*pos - body.pos).length();
                let audible = *loudness * per.hearing_range * (1.0 - 0.6 * ctx.env.noise.clamp(0.0, 1.0));
                if d <= audible {
                    let id = format!("sound:{label}");
                    hear(st, ctx, &id, *pos, *loudness);
                    seen_now.insert(id.clone());
                    out.push(
                        TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Perception, "perception.heard", format!("heard {label} at {d:.2} m"))
                            .cause(&id)
                            .data(serde_json::json!({ "loudness": loudness, "distance": d })),
                    );
                    st.note(ctx.tick, "heard", &id);
                    if *loudness >= 0.8 {
                        imp.startle = imp.startle.max(loudness.clamp(0.0, 1.0));
                        if let Some(near) = nearest_thing(st, *pos, 1.0) {
                            bump_valence(st, &near, -0.3 * loudness.clamp(0.0, 1.0));
                        }
                    }
                }
            }
            SenseEvent::Startle { pos, intensity } => {
                let d = (*pos - body.pos).length();
                if d <= 2.0 * per.hearing_range {
                    let id = "sound:startle".to_string();
                    hear(st, ctx, &id, *pos, *intensity);
                    seen_now.insert(id.clone());
                    out.push(
                        TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Perception, "perception.startle", format!("startled at {d:.2} m"))
                            .cause(&id)
                            .data(serde_json::json!({ "intensity": intensity, "distance": d })),
                    );
                    st.note(ctx.tick, "startle", &id);
                    imp.startle = imp.startle.max(intensity.clamp(0.0, 1.0));
                    if let Some(near) = nearest_thing(st, *pos, 1.5) {
                        bump_valence(st, &near, -0.5 * intensity.clamp(0.0, 1.0));
                    }
                }
            }
            SenseEvent::Touch { part, intensity, gentle } => {
                let i = intensity.clamp(0.0, 1.0);
                out.push(
                    TraceEvent::new(
                        ctx.tick,
                        ctx.creature_id,
                        Stage::Perception,
                        "perception.touch",
                        format!("{} touch on {part}", if *gentle { "gentle" } else { "rough" }),
                    )
                    .cause(part)
                    .data(serde_json::json!({ "intensity": i, "gentle": gentle })),
                );
                st.note(ctx.tick, if *gentle { "pat" } else { "poke" }, part);
                if *gentle {
                    imp.gentle = imp.gentle.max(i);
                } else {
                    imp.startle = imp.startle.max(i);
                }
                if let Some(f) = st.focus.clone() {
                    bump_valence(st, &f, if *gentle { 0.4 * i } else { -0.6 * i });
                }
            }
        }
    }

    // Age and drop what was not sensed this tick.
    let mut lost: Vec<String> = Vec::new();
    for p in st.percepts.values_mut() {
        if seen_now.contains(&p.id) {
            continue;
        }
        p.visible = false;
        p.unseen += ctx.dt;
        p.distance = (p.pos - body.pos).length();
        p.closing_speed = 0.0;
        let limit = if p.class == PerceptClass::Sound { SOUND_LIFETIME } else { per.memory_span };
        if p.unseen > limit {
            lost.push(p.id.clone());
        }
    }
    for id in lost {
        st.percepts.remove(&id);
        out.push(TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Perception, "perception.lost", format!("lost track of {id}")).cause(&id));
        st.note(ctx.tick, "lost", &id);
    }
    imp
}

/// Familiarity grows while observed and decays slowly otherwise; entries expire after
/// six memory spans.
pub(crate) fn update_memory(st: &mut MindState, ctx: &MindCtx, per: &PerceptionDef, pers: &Personality) {
    for id in st.percepts.keys() {
        if !st.memory.contains_key(id) {
            st.memory.insert(id.clone(), MemoryEntry::default());
        }
    }
    let span = per.memory_span.max(0.1);
    let dt = ctx.dt;
    let percepts = &st.percepts;
    for (id, m) in st.memory.iter_mut() {
        match percepts.get(id) {
            Some(p) if p.visible => {
                let closeness = 1.0 - (p.distance / per.view_range.max(0.1)).clamp(0.0, 1.0);
                let rate = (0.04 + 0.12 * pers.curiosity) * (0.5 + 0.5 * closeness);
                m.familiarity = 1.0 - (1.0 - m.familiarity) * (-rate * dt).exp();
                m.unobserved = 0.0;
            }
            _ => {
                m.unobserved += dt;
                m.familiarity -= m.familiarity * decay(4.0 * span, dt);
                m.valence -= m.valence * decay(8.0 * span, dt);
            }
        }
    }
    st.memory.retain(|_, m| m.unobserved <= 6.0 * span);
    for (id, p) in st.percepts.iter_mut() {
        if let Some(m) = st.memory.get(id) {
            p.familiarity = m.familiarity.clamp(0.0, 1.0);
            p.valence = m.valence;
        }
    }
}

/// Personality-dependent interpretation of every percept.
pub(crate) fn appraise(st: &mut MindState, per: &PerceptionDef, pers: &Personality) {
    for p in st.percepts.values_mut() {
        let novelty = (1.0 - p.familiarity).clamp(0.0, 1.0);
        let speed_term = (p.closing_speed.max(0.0) / 0.6).clamp(0.0, 1.0);
        let prox0 = (1.0 - p.distance / 2.0).clamp(0.0, 1.0);
        let prox = prox0 * prox0.sqrt();
        let size = (p.radius / 0.3).clamp(0.0, 1.0);
        let neg = (-p.valence).max(0.0);
        let base = 0.30 * speed_term + 0.30 * prox + 0.10 * size + 0.15 * novelty * (0.4 + 0.6 * prox) + 0.25 * neg;
        let scale = (0.5 + pers.caution) * (1.3 - 0.6 * pers.confidence);
        let seen = if p.visible { 1.0 } else { 0.6 };
        let threat = (base * scale * seen).clamp(0.0, 1.0);

        let motion = (p.vel.length() / 0.5).clamp(0.0, 1.0);
        let mut interest = (0.6 * novelty + 0.4 * motion) * (0.3 + 0.9 * pers.curiosity);
        if p.class == PerceptClass::Creature {
            interest += 0.35 * pers.sociability;
        }
        interest *= 0.4 + 0.6 * (1.0 - (p.distance / per.view_range.max(0.1)).clamp(0.0, 1.0));
        let interest = interest.clamp(0.0, 1.0);

        let mut sal = 0.7 * threat.max(interest) + 0.15 * (threat + interest) + 0.15 * prox;
        if !p.visible {
            sal *= 0.6;
        }
        if p.class == PerceptClass::Sound {
            sal *= (1.0 - p.unseen / SOUND_LIFETIME).clamp(0.0, 1.0);
        }
        p.novelty = novelty;
        p.threat = threat;
        p.interest = interest;
        p.salience = sal.clamp(0.0, 1.0);
    }
}

/// Pick the attended percept with stickiness; emit `attention.shift` on change.
pub(crate) fn choose_focus(st: &mut MindState, ctx: &MindCtx, out: &mut Vec<TraceEvent>) {
    let mut best: Option<(&str, f32)> = None;
    for p in st.percepts.values() {
        if p.salience >= 0.05 && best.is_none_or(|(_, s)| p.salience > s) {
            best = Some((p.id.as_str(), p.salience));
        }
    }
    let cur = st.focus.as_deref().and_then(|id| st.percepts.get(id)).map(|p| (p.id.as_str(), p.salience));
    let next: Option<String> = match (cur, best) {
        (Some((cid, cs)), Some((bid, bs))) => {
            if bid != cid && bs > cs + FOCUS_MARGIN {
                Some(bid.to_string())
            } else if cs >= 0.03 {
                Some(cid.to_string())
            } else {
                Some(bid.to_string())
            }
        }
        (Some((cid, cs)), None) => (cs >= 0.03).then(|| cid.to_string()),
        (None, Some((bid, _))) => Some(bid.to_string()),
        (None, None) => None,
    };
    if next != st.focus {
        let from = st.focus.clone();
        let summary = match &next {
            Some(n) => format!("attention shifted to {n}"),
            None => "attention released".to_string(),
        };
        let mut ev =
            TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Intent, "attention.shift", summary).data(serde_json::json!({ "from": from, "to": next }));
        if let Some(n) = &next {
            ev = ev.cause(n);
        }
        out.push(ev);
        st.focus = next;
    }
}
