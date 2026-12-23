//! Drives in the mind: installation, timers and end conditions, preemption by reflex, the
//! utility bias they add to policy intents, and the motor intent they set while in force.
//!
//! Every drive resolves to the same machinery whatever words produced it. A drive's goal
//! names one [`IntentKind`] to move with (`Travel` for a heading or a point, `Wander` for
//! exploring, `Approach` for a target, and so on); the policy only decides whether that
//! kind is chosen by default, through the bias.
use crate::state::{ActiveDrive, MindState};
use crate::MindCtx;
use thrum_core::def::IntentKind;
use thrum_core::directive::{Drive, DriveGoal, SpeedProfile, Until};
use thrum_core::intent::MotorIntent;
use thrum_core::trace::{Stage, TraceEvent};
use thrum_core::Vec3;

/// Utility a drive adds, per unit priority, to the policy intents it serves.
pub(crate) const BIAS: f32 = 0.9;
/// Fatigue gained per second, per unit of speed above 0.6, while a drive is in force.
const SPRINT_FATIGUE: f32 = 0.04;
/// Distance ahead of the creature used for a heading or for travelling forward (m).
const AHEAD: f32 = 10.0;

fn planar(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

fn heading_dir(yaw: f32) -> Vec3 {
    Vec3::new(yaw.sin(), 0.0, yaw.cos())
}

fn smooth(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The intent kind a goal moves with.
pub(crate) fn kind_of(goal: &DriveGoal) -> IntentKind {
    match goal {
        DriveGoal::Travel { .. } => IntentKind::Travel,
        DriveGoal::Explore { .. } => IntentKind::Wander,
        DriveGoal::Approach { .. } | DriveGoal::Play { .. } => IntentKind::Approach,
        DriveGoal::Avoid { .. } => IntentKind::Retreat,
        DriveGoal::Stay => IntentKind::Idle,
        DriveGoal::Rest => IntentKind::Rest,
    }
}

/// Short name of a goal, used in intent ids and summaries.
pub(crate) fn goal_name(goal: &DriveGoal) -> &'static str {
    match goal {
        DriveGoal::Travel { .. } => "travel",
        DriveGoal::Explore { .. } => "explore",
        DriveGoal::Approach { .. } => "approach",
        DriveGoal::Avoid { .. } => "avoid",
        DriveGoal::Play { .. } => "play",
        DriveGoal::Stay => "stay",
        DriveGoal::Rest => "rest",
    }
}

/// How strongly a goal serves an intent kind, in [0, 1]. Zero for kinds it does not serve.
fn served(goal: &DriveGoal, kind: IntentKind) -> f32 {
    use IntentKind as K;
    let table: &[(K, f32)] = match goal {
        DriveGoal::Travel { .. } => &[(K::Travel, 1.0), (K::Wander, 0.5)],
        DriveGoal::Explore { .. } => &[(K::Wander, 1.0), (K::Investigate, 0.4)],
        DriveGoal::Approach { .. } => &[(K::Approach, 1.0), (K::Investigate, 0.5), (K::Observe, 0.3)],
        DriveGoal::Avoid { .. } => &[(K::Retreat, 1.0), (K::Flee, 0.4)],
        DriveGoal::Play { .. } => &[(K::Approach, 0.8), (K::Backflip, 0.4)],
        DriveGoal::Stay => &[(K::Idle, 1.0), (K::Observe, 0.6)],
        DriveGoal::Rest => &[(K::Rest, 1.0)],
    };
    table.iter().find(|(k, _)| *k == kind).map(|(_, w)| *w).unwrap_or(0.0)
}

/// The drive that governs the body: the highest priority, the earliest installed on a tie.
pub(crate) fn lead(drives: &[ActiveDrive]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, d) in drives.iter().enumerate() {
        match best {
            None => best = Some(i),
            Some(b) if d.drive.priority > drives[b].drive.priority => best = Some(i),
            _ => {}
        }
    }
    best
}

/// Speed fraction of a drive now. Ramps interpolate by `active_time`; when tired the
/// creature slows, unless the drive's urgency is high.
pub(crate) fn speed_now(d: &ActiveDrive, fatigue: f32) -> f32 {
    let base = match d.drive.speed {
        SpeedProfile::Fixed(v) => v,
        SpeedProfile::Ramp { from, to, seconds } => {
            let t = if seconds > 0.0 { (d.active_time / seconds).clamp(0.0, 1.0) } else { 1.0 };
            // Written so that t == 1 yields exactly `to`.
            from * (1.0 - t) + to * t
        }
        SpeedProfile::Max => 1.0,
    };
    let urgency = d.drive.manner_or("urgency", 0.5);
    let tired = smooth(0.6, 0.95, fatigue) * (1.0 - urgency);
    (base * (1.0 - 0.5 * tired)).clamp(0.0, 1.0)
}

/// The world point a goal moves towards, if it has one.
fn goal_point(goal: &DriveGoal, ctx: &MindCtx) -> Option<Vec3> {
    match goal {
        DriveGoal::Travel { to: Some(p), .. } => Some(*p),
        DriveGoal::Travel { toward: Some(t), .. } => target_position(t, ctx),
        DriveGoal::Approach { target } | DriveGoal::Avoid { target } | DriveGoal::Play { target } => target_position(target, ctx),
        _ => None,
    }
}

/// The named target a goal refers to, if any (not the `here` point).
fn named_target(goal: &DriveGoal) -> Option<&str> {
    match goal {
        DriveGoal::Travel { toward: Some(t), .. } => Some(t.as_str()),
        DriveGoal::Approach { target } | DriveGoal::Avoid { target } | DriveGoal::Play { target } => Some(target.as_str()),
        _ => None,
    }
}

/// Where a named target is now: an object or creature by id, or `here` for the world origin.
fn target_position(id: &str, ctx: &MindCtx) -> Option<Vec3> {
    if id == "here" {
        return Some(Vec3::ZERO);
    }
    ctx.objects.iter().find(|o| o.id == id).map(|o| o.pos).or_else(|| ctx.others.iter().find(|o| o.id == id).map(|o| o.pos))
}

fn arrive_radius(goal: &DriveGoal) -> f32 {
    match goal {
        DriveGoal::Travel { .. } => 0.35,
        _ => 0.6,
    }
}

fn describe(d: &Drive) -> String {
    let speed = match d.speed {
        SpeedProfile::Fixed(v) => format!("at {v:.2}"),
        SpeedProfile::Ramp { from, to, seconds } => format!("ramping {from:.2} to {to:.2} over {seconds:.1} s"),
        SpeedProfile::Max => "at full speed".to_string(),
    };
    format!("{} {speed}", goal_name(&d.goal))
}

/// Install (`Some`, replacing a drive with the same id) or clear (`None`, all drives).
pub(crate) fn install(st: &mut MindState, creature: &str, drive: Option<Drive>, tick: u64, out: &mut Vec<TraceEvent>) -> Result<(), String> {
    match drive {
        None => {
            for a in st.drives.drain(..) {
                out.push(
                    TraceEvent::new(tick, creature, Stage::Intent, "drive.done", format!("drive `{}` cleared", a.drive.id))
                        .cause(a.drive.id.clone())
                        .data(serde_json::json!({"drive": a.drive.id, "reason": "cleared"})),
                );
            }
            st.drive_preempted = false;
        }
        Some(d) => {
            d.validate()?;
            if matches!(d.goal, DriveGoal::Explore { .. }) {
                // Explore wanders around the spot where it starts.
                st.wander_origin = None;
                st.wander_target = None;
                st.wander_time = 0.0;
            }
            let summary = format!("drive `{}` starts: {}", d.id, describe(&d));
            let data = serde_json::to_value(&d).unwrap_or_default();
            out.push(TraceEvent::new(tick, creature, Stage::Intent, "drive.start", summary).cause(d.id.clone()).data(data));
            st.drives.retain(|a| a.drive.id != d.id);
            st.drives.push(ActiveDrive { drive: d, start_tick: tick, active_time: 0.0 });
        }
    }
    Ok(())
}

/// Advance the drives one tick: preemption by reflex, timers, fatigue from sprinting, and the
/// end conditions. `reactive` is the policy intent chosen last tick.
pub(crate) fn advance(st: &mut MindState, ctx: &MindCtx, fear: f32, startle: f32, reactive: IntentKind, out: &mut Vec<TraceEvent>) {
    let Some(li) = lead(&st.drives) else {
        st.drive_preempted = false;
        return;
    };
    let dt = ctx.dt;
    let body = ctx.body;
    let (p, goal) = (st.drives[li].drive.priority, st.drives[li].drive.goal.clone());
    let yields = matches!(reactive, IntentKind::Retreat | IntentKind::Flee | IntentKind::Backflip) && served(&goal, reactive) <= 0.0;
    let want = fear >= p || startle >= p || yields;
    let resume_ok = fear < 0.7 * p && startle < p && !yields;
    let id = st.drives[li].drive.id.clone();
    if !st.drive_preempted && want {
        st.drive_preempted = true;
        let cause = if startle >= p {
            "startle"
        } else if fear >= p {
            "fear"
        } else {
            "reflex"
        };
        out.push(
            TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Intent, "drive.preempted", format!("a {cause} pauses drive `{id}`"))
                .cause(cause)
                .data(serde_json::json!({"drive": id, "cause": cause})),
        );
    } else if st.drive_preempted && resume_ok {
        st.drive_preempted = false;
        out.push(
            TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Intent, "drive.resumed", format!("drive `{id}` resumes"))
                .cause(id.clone())
                .data(serde_json::json!({"drive": id})),
        );
    }

    if !st.drive_preempted {
        for d in &mut st.drives {
            d.active_time += dt;
        }
        let spd = speed_now(&st.drives[li], st.fatigue);
        st.fatigue = (st.fatigue + dt * SPRINT_FATIGUE * (spd - 0.6).max(0.0)).min(1.0);
    }

    // End conditions, checked whether or not the drive is preempted.
    let mut ended: Vec<(usize, &'static str, bool)> = Vec::new();
    for (i, a) in st.drives.iter().enumerate() {
        let goal = &a.drive.goal;
        let end = match a.drive.until {
            Until::Seconds(s) if a.active_time >= s => Some(("time", true)),
            Until::Tired(f) if st.fatigue >= f => Some(("tired", true)),
            Until::Arrived => match goal_point(goal, ctx) {
                Some(pt) if planar(body.pos - pt).length() <= arrive_radius(goal) => Some(("arrived", false)),
                _ => None,
            },
            _ => None,
        };
        let end = end.or_else(|| match named_target(goal) {
            Some(t) if target_position(t, ctx).is_none() => Some(("target_gone", false)),
            _ => None,
        });
        if let Some((reason, expired)) = end {
            ended.push((i, reason, expired));
        }
    }
    for (i, reason, expired) in ended.into_iter().rev() {
        let a = st.drives.remove(i);
        let (kind, verb) = if expired { ("drive.expired", "expired") } else { ("drive.done", "finished") };
        out.push(
            TraceEvent::new(ctx.tick, ctx.creature_id, Stage::Intent, kind, format!("drive `{}` {verb}: {reason}", a.drive.id))
                .cause(a.drive.id.clone())
                .data(serde_json::json!({"drive": a.drive.id, "reason": reason})),
        );
    }
    if st.drives.is_empty() {
        st.drive_preempted = false;
    }
}

/// The utility a drive adds to a policy intent of `kind` this tick (zero while preempted).
pub(crate) fn bias(st: &MindState, kind: IntentKind) -> f32 {
    if st.drive_preempted {
        return 0.0;
    }
    st.drives.iter().map(|a| BIAS * a.drive.priority * served(&a.drive.goal, kind)).fold(0.0, f32::max)
}

/// What the drive in force asks of the motor this tick, before the motor's own build.
pub(crate) struct DriveMotor {
    pub kind: IntentKind,
    pub intent_id: String,
    pub speed: f32,
    pub move_target: Option<Vec3>,
    pub focus: Option<(Vec3, String)>,
    pub standoff: f32,
    pub face_focus: bool,
    pub radius: Option<f32>,
    pub urgency: f32,
    pub energy: f32,
    pub stealth: f32,
    pub playfulness: f32,
    pub caution: f32,
}

/// The motor request of the lead drive, or `None` when there is no drive or it is preempted.
pub(crate) fn motor(st: &MindState, ctx: &MindCtx) -> Option<DriveMotor> {
    if st.drive_preempted {
        return None;
    }
    let li = lead(&st.drives)?;
    let a = &st.drives[li];
    let d = &a.drive;
    let body = ctx.body;
    let speed = speed_now(a, st.fatigue);
    let ground = |p: Vec3| Vec3::new(p.x, body.pos.y, p.z);
    let ahead = body.pos + heading_dir(body.yaw) * AHEAD;
    let mut dm = DriveMotor {
        kind: kind_of(&d.goal),
        intent_id: format!("drive.{}", goal_name(&d.goal)),
        speed,
        move_target: None,
        focus: None,
        standoff: 0.3,
        face_focus: false,
        radius: None,
        urgency: d.manner_or("urgency", 0.5),
        energy: d.manner_or("energy", 0.5),
        stealth: d.manner_or("stealth", 0.0),
        playfulness: d.manner_or("playfulness", 0.0),
        caution: d.manner_or("caution", 0.0),
    };
    match &d.goal {
        DriveGoal::Travel { to, heading, toward } => {
            dm.move_target = Some(match (to, heading, toward) {
                (Some(p), _, _) => ground(*p),
                (None, Some(h), _) => body.pos + heading_dir(*h) * AHEAD,
                (None, None, Some(t)) => target_position(t, ctx).map(ground).unwrap_or(ahead),
                (None, None, None) => ahead,
            });
        }
        DriveGoal::Explore { radius } => {
            dm.radius = Some(*radius);
            dm.standoff = 0.2;
        }
        DriveGoal::Approach { target } | DriveGoal::Play { target } => {
            dm.standoff = if matches!(d.goal, DriveGoal::Play { .. }) { 0.5 } else { 0.45 };
            if let Some(p) = target_position(target, ctx) {
                dm.move_target = Some(ground(p));
                dm.focus = Some((p, target.clone()));
            }
        }
        DriveGoal::Avoid { target } => {
            dm.face_focus = true;
            dm.standoff = 0.0;
            if let Some(p) = target_position(target, ctx) {
                let away = planar(body.pos - p).normalize_or_zero();
                let away = if away == Vec3::ZERO { Vec3::NEG_Z } else { away };
                dm.move_target = Some(body.pos + away * 1.5);
                dm.focus = Some((p, target.clone()));
            }
        }
        DriveGoal::Stay | DriveGoal::Rest => {
            dm.speed = 0.0;
        }
    }
    Some(dm)
}

/// Apply a drive's motor request on top of the motor intent the policy built.
pub(crate) fn apply(mi: &mut MotorIntent, dm: &DriveMotor) {
    mi.kind = dm.kind;
    mi.intent_id = dm.intent_id.clone();
    // An explored wander keeps the target the motor chose; every other goal sets its own.
    let keep = if dm.kind == IntentKind::Wander { mi.move_target } else { None };
    mi.move_target = dm.move_target.or(keep);
    mi.speed = if mi.move_target.is_some() { dm.speed.clamp(0.0, 1.0) } else { 0.0 };
    mi.standoff = dm.standoff;
    mi.face_focus = dm.face_focus;
    if let Some((p, id)) = &dm.focus {
        mi.focus = Some(*p);
        mi.focus_id = Some(id.clone());
    }
    mi.urgency = dm.urgency.clamp(0.0, 1.0);
    mi.energy = dm.energy.clamp(0.0, 1.0);
    mi.stealth = dm.stealth.clamp(0.0, 1.0);
    mi.tail_wag = mi.tail_wag.max(0.6 * dm.playfulness).clamp(0.0, 1.0);
    mi.crouch = mi.crouch.max(0.4 * dm.caution).clamp(0.0, 1.0);
}
