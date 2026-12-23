//! How a character looks doing what its actor does.
//!
//! The stage says "airborne" or "at a spot: chop"; the character has a clip for that name. A
//! character without one just stands there, so any character can play any actor.
use crate::wardrobe::Wardrobe;
use serde_json::Value;
use std::collections::BTreeMap;
use std::rc::Rc;
use thrum_beast::clip::{length, mix, sample};
use thrum_core::glam::Vec2;
use thrum_core::math::{smoothstep, two_bone_mid, Xf};
use thrum_core::skeleton::{Pose, Skeleton};
use thrum_core::{Mat4, Quat, Vec3};
use thrum_gltf::Clip;
use thrum_render::{CreatureLook, Renderer};
use thrum_stage::{Actor, Deed, Kit, Showing, World};

/// Seconds one thing takes to fade into the next.
const FADE: f32 = 0.2;
/// Seconds before a weapon is put away.
const SHEATHE: f32 = 8.0;

/// A rig with its moves, and all it can wear.
pub struct Body {
    pub skel: Skeleton,
    clips: BTreeMap<String, Clip>,
    pub wardrobe: Wardrobe,
    /// Thigh, calf and foot of each leg.
    legs: [[usize; 3]; 2],
    hips: usize,
}

impl Body {
    pub fn read(rig: &[u8], parts: &[u8]) -> Result<Body, String> {
        let asset = thrum_gltf::import_glb(rig).map_err(|e| e.to_string())?;
        let skel = asset.skeleton.ok_or("the body has no skeleton")?;
        let clips = asset.clips.into_iter().filter(|c| !c.poses.is_empty()).map(|c| (c.name.clone(), c)).collect();
        let bone = |n: &str| skel.bone_index(n).ok_or_else(|| format!("the rig has no bone `{n}`"));
        let leg = |s: &str| Ok::<_, String>([bone(&format!("thigh_{s}"))?, bone(&format!("calf_{s}"))?, bone(&format!("foot_{s}"))?]);
        Ok(Body { wardrobe: Wardrobe::read(parts, &skel)?, legs: [leg("l")?, leg("r")?], hips: bone("pelvis")?, clips, skel })
    }

    fn clip(&self, id: &str) -> Result<&Clip, String> {
        self.clips.get(id).ok_or_else(|| format!("no clip `{id}`"))
    }

    /// Where in a stride the left foot is furthest forward, so that strides can be laid over each other.
    fn forward(&self, clip: &Clip) -> f32 {
        let reach = |p: &Pose| {
            let w = p.world(&self.skel);
            w[self.legs[0][2]].t.z - w[self.legs[1][2]].t.z
        };
        let n = clip.poses.len().saturating_sub(1).max(1);
        let best = (0..n).max_by(|a, b| reach(&clip.poses[*a]).total_cmp(&reach(&clip.poses[*b]))).unwrap_or(0);
        best as f32 / n as f32
    }
}

/// A character's clip for a named move.
struct Move {
    clip: String,
    enter: Option<String>,
    exit: Option<String>,
    /// The clip ends where it begins.
    seamless: bool,
    /// What it takes in hand.
    items: Vec<String>,
}

/// One gait: its clip, metres covered by one round of it, and where in it the left foot leads.
struct Gait {
    clip: String,
    stride: f32,
    lead: f32,
}

/// A character: a body, what it wears, and a clip for each thing an actor may do.
pub struct Cast {
    pub body: Rc<Body>,
    pub kit: Kit,
    wear: Vec<String>,
    /// The texture each material is painted with.
    paint: BTreeMap<String, String>,
    stand: String,
    walk: Gait,
    run: Gait,
    moves: BTreeMap<String, Move>,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn texts(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(text).collect()
}

impl Cast {
    /// From JSON: `body`, `wear` (parts), `paint` (texture by material), `top` (m/s), `jumps`,
    /// `stand` (a clip), `walk` and `run` (`clip`, `speed`), and `moves` by name (`clip`, `enter`,
    /// `exit`, `travel`, `items`, `seamless`, `open`, `next`).
    pub fn read(json: &str, bodies: &BTreeMap<String, Rc<Body>>) -> Result<Cast, String> {
        let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let id = text(&v["body"]).unwrap_or_default();
        let body = bodies.get(&id).ok_or_else(|| format!("no body `{id}`"))?.clone();
        let gait = |g: &Value| {
            let clip = text(&g["clip"]).ok_or("a gait without a clip")?;
            let c = body.clip(&clip)?;
            let stride = g["speed"].as_f64().unwrap_or(1.0) as f32 * length(c);
            Ok::<_, String>(Gait { stride: stride.max(0.1), lead: body.forward(c), clip })
        };
        let (mut moves, mut deeds) = (BTreeMap::new(), BTreeMap::new());
        for (name, m) in v["moves"].as_object().into_iter().flatten() {
            let clip = text(&m["clip"]).ok_or_else(|| format!("the move `{name}` has no clip"))?;
            let long = |id: &Option<String>| id.as_ref().map_or(Ok(0.0), |c| body.clip(c).map(length));
            let (enter, exit) = (text(&m["enter"]), text(&m["exit"]));
            let travel = m["travel"].as_array().into_iter().flatten().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect();
            deeds.insert(
                name.clone(),
                Deed {
                    seconds: length(body.clip(&clip)?),
                    travel,
                    open: m["open"].as_f64().map(|x| x as f32),
                    next: text(&m["next"]),
                    enter: long(&enter)?,
                    exit: long(&exit)?,
                },
            );
            moves.insert(name.clone(), Move { clip, enter, exit, seamless: m["seamless"] == true, items: texts(&m["items"]) });
        }
        let stand = text(&v["stand"]).unwrap_or_default();
        body.clip(&stand)?;
        Ok(Cast {
            kit: Kit { top: v["top"].as_f64().unwrap_or(5.0) as f32, jumps: v["jumps"] != false, deeds },
            wear: texts(&v["wear"]),
            paint: v["paint"].as_object().into_iter().flatten().filter_map(|(k, t)| Some((k.clone(), text(t)?))).collect(),
            stand,
            walk: gait(&v["walk"])?,
            run: gait(&v["run"])?,
            moves,
            body,
        })
    }
}

/// A character playing an actor.
pub struct Performer {
    id: String,
    pub cast: Rc<Cast>,
    /// What is being shown, and for how many seconds.
    now: String,
    t: f32,
    /// Position in the stride, 0 to 1 from the left foot leading.
    stride: f32,
    /// The speed the legs are at (m/s).
    pace: f32,
    /// The pose being left, and how much of it still shows.
    from: Option<(Pose, f32)>,
    pose: Option<Pose>,
    /// The pose on screen, and for how many seconds it has been.
    shown: Option<Pose>,
    held: f32,
    /// The pose in the character's own frame, and its skinning matrices in the world.
    pub world: Vec<Xf>,
    pub joints: Vec<Mat4>,
    items: Vec<String>,
    /// Seconds what is in hand stays there after its move.
    drawn_for: f32,
    /// Meshes on the GPU: what each is made of.
    pub drawn: BTreeMap<String, Vec<usize>>,
}

impl Performer {
    pub fn new(id: &str, cast: Rc<Cast>) -> Performer {
        Performer {
            id: id.to_string(),
            cast,
            now: String::new(),
            t: 0.0,
            stride: 0.0,
            pace: 0.0,
            from: None,
            pose: None,
            shown: None,
            held: 0.0,
            world: Vec::new(),
            joints: Vec::new(),
            items: Vec::new(),
            drawn_for: 0.0,
            drawn: BTreeMap::new(),
        }
    }

    pub fn keys(&self) -> Vec<String> {
        self.drawn.keys().cloned().collect()
    }

    /// Take up the pose for what the actor is doing.
    /// It is held for `hold` seconds before the next one is taken.
    pub fn perform(&mut self, actor: &Actor, stage: &World, place: &Xf, dt: f32, hold: f32) {
        let cast = self.cast.clone();
        let (body, clips) = (&cast.body, &cast.body.clips);
        let showing = actor.showing(stage);
        let named = |n: &str| cast.moves.get(n);
        // Which clip, by the name of the move; `None` is standing and walking.
        let (clip, looped, m): (Option<&str>, bool, Option<&Move>) = match showing {
            Showing::Going => (None, true, None),
            Showing::Airborne if self.t < length(&clips["jump_start"]) || self.now != "jump_start" && self.now != "falling" => {
                (Some("jump_start"), false, None)
            }
            Showing::Airborne => (Some("falling"), true, None),
            Showing::Landing => (Some("jump_land"), false, None),
            Showing::Once(n, _) => (named(n).map(|m| m.clip.as_str()), false, named(n)),
            Showing::Gesture(n) | Showing::During(n) => (named(n).map(|m| m.clip.as_str()), true, named(n)),
            Showing::Enter(n) => (named(n).and_then(|m| m.enter.as_deref()), false, named(n)),
            Showing::Exit(n) => (named(n).and_then(|m| m.exit.as_deref()), false, named(n)),
        };
        // What was drawn for a move stays in hand for a while, unless the hands are needed.
        self.drawn_for -= dt;
        match m {
            Some(m) if !m.items.is_empty() => {
                self.items = m.items.clone();
                self.drawn_for = if matches!(showing, Showing::Once(..)) { SHEATHE } else { 0.0 };
            }
            _ if self.drawn_for <= 0.0 || m.is_some() && !matches!(showing, Showing::Once(..)) => self.items.clear(),
            _ => {}
        }
        let id = clip.unwrap_or_default();
        self.t += dt;
        let whole = clips.get(id).map_or(f32::MAX, length);
        let again = looped && self.now == id && self.t >= whole;
        // The same one-off move over again begins anew.
        let anew = matches!(showing, Showing::Once(_, t) if t + dt < self.t - 0.1);
        if self.now != id || again || anew {
            // What does not end where it began is faded into its own beginning.
            if !again || m.is_some_and(|m| !m.seamless) {
                self.from = self.pose.take().map(|p| (p, 1.0));
            }
            self.t = if again { self.t - whole } else { 0.0 };
            self.now = id.to_string();
        }
        if let Showing::Once(_, t) = showing {
            self.t = t;
        }
        let mut pose = match clips.get(id) {
            Some(c) => sample(c, self.t / whole),
            None => self.going(actor.vel.length(), dt),
        };
        if let Some((p, w)) = &mut self.from {
            *w -= dt / FADE;
            if *w > 0.0 {
                pose = mix(&pose, p, *w * *w * (3.0 - 2.0 * *w));
            } else {
                self.from = None;
            }
        }
        // The fade starts again from what was on screen, before the feet are fitted to the ground.
        self.pose = Some(pose.clone());
        let flat = Vec2::new(place.t.x, place.t.z);
        if clip.is_none() && (place.t.y - stage.ground(flat)).abs() < 0.05 {
            self.stand_on(&mut pose, stage, place);
        }
        self.held += dt;
        if self.held >= hold || self.shown.is_none() {
            self.held = if hold > 0.0 { self.held % hold } else { 0.0 };
            self.shown = Some(pose);
        }
        if let Some(pose) = &self.shown {
            self.world = pose.world(&body.skel);
            self.joints = pose.skin_matrices(&body.skel, &place.to_mat4());
        }
    }

    /// Standing, walking or running, by speed. The strides are laid foot over foot and played at the
    /// rate at which the feet stay put.
    fn going(&mut self, speed: f32, dt: f32) -> Pose {
        let (cast, clips) = (&self.cast, &self.cast.body.clips);
        // Speed may change at a stroke; the body follows within a few pictures.
        self.pace += (speed - self.pace) * (1.0 - (-dt / 0.045).exp());
        let moving = smoothstep(0.05, 0.7, self.pace);
        let running = smoothstep(1.5, 4.0, self.pace);
        let stride = cast.walk.stride + (cast.run.stride - cast.walk.stride) * running;
        self.stride = (self.stride + speed * dt / stride).fract();
        let stand = sample(&clips[&cast.stand], (self.t / length(&clips[&cast.stand])).fract());
        if moving <= 0.0 {
            return stand;
        }
        let step = |g: &Gait| sample(&clips[&g.clip], (self.stride + g.lead).fract());
        let mut going = step(&cast.walk);
        if running > 0.0 {
            going = mix(&going, &step(&cast.run), running);
        }
        mix(&stand, &going, moving)
    }

    /// Fit the feet to uneven ground: down with the hips for the lower one, then bend each knee.
    fn stand_on(&self, pose: &mut Pose, stage: &World, place: &Xf) {
        let (body, skel) = (&self.cast.body, &self.cast.body.skel);
        let mut world = pose.world(skel);
        let rise = body.legs.map(|[_, _, foot]| {
            let p = place.point(world[foot].t);
            (stage.ground(Vec2::new(p.x, p.z)) - place.t.y).clamp(-0.35, 0.35)
        });
        if rise.iter().all(|r| r.abs() < 0.004) {
            return;
        }
        let set = |pose: &mut Pose, bone: usize, world: &mut [Xf], to: Xf| {
            world[bone] = to;
            pose.local[bone] = skel.bones[bone].parent.map_or(to, |p| world[p as usize].inverse().mul(&to));
        };
        let drop = rise[0].min(rise[1]).min(0.0);
        let hips = world[body.hips];
        set(pose, body.hips, &mut world, Xf::new(hips.t + Vec3::Y * drop, hips.r));
        for (leg, rise) in body.legs.iter().zip(rise) {
            let [thigh, calf, foot] = *leg;
            let (a, k, e) = (world[thigh], world[calf], world[foot]);
            let down = Vec3::Y * drop;
            let (hip, goal) = (a.t + down, e.t + Vec3::Y * rise);
            let (l1, l2) = (a.t.distance(k.t), k.t.distance(e.t));
            let straight = (e.t - a.t).normalize_or(Vec3::NEG_Y);
            let bend = (k.t - a.t) - straight * (k.t - a.t).dot(straight);
            let (knee, _) = two_bone_mid(hip, goal, l1, l2, if bend.length() > 1e-3 { bend } else { Vec3::Z });
            let ankle = knee + (goal - knee).normalize_or(Vec3::NEG_Y) * l2;
            let arc = |from: Vec3, to: Vec3| Quat::from_rotation_arc(from.normalize_or(Vec3::Y), to.normalize_or(Vec3::Y));
            set(pose, thigh, &mut world, Xf::new(hip, arc(k.t - a.t, knee - hip) * a.r));
            set(pose, calf, &mut world, Xf::new(knee, arc(e.t - k.t, ankle - knee) * k.r));
            set(pose, foot, &mut world, Xf::new(ankle, e.r));
        }
    }

    /// Bring the meshes on the GPU up to date with what is worn and held.
    pub fn dress(&mut self, renderer: &mut Renderer, inside: bool) {
        let w = &self.cast.body.wardrobe;
        let worn: Vec<String> = self.cast.wear.iter().chain(&self.items).cloned().collect();
        let mut wanted = BTreeMap::new();
        for (material, mut parts) in w.by_material(&worn, inside) {
            parts.push(usize::MAX - usize::from(inside));
            let key = format!("{}/{material}", self.id);
            if self.drawn.get(&key) != Some(&parts) {
                renderer.upload_creature(&key, &w.mesh(&material, &worn, inside), CreatureLook::default());
                renderer.borrow_textures(&key, self.cast.paint.get(&material).unwrap_or(&material));
            }
            wanted.insert(key, parts);
        }
        for key in self.drawn.keys().filter(|k| !wanted.contains_key(*k)) {
            renderer.remove_creature(key);
        }
        self.drawn = wanted;
    }
}
