//! Plain-language directives, turned into a [`Drive`] by a deterministic lexicon.
//!
//! The lexicon is the fallback translator. It matches phrases (the longest phrase wins),
//! reads speed words and modifiers, durations (`for 5 seconds`) and until-clauses, and
//! collects target names (`the ball`) after goal verbs. Targets come back as plain words:
//! the caller resolves them against the world before the drive is installed. Words the
//! lexicon does not know are reported in `ignored`; a text with no goal, speed, manner or
//! duration at all is an error.
//!
//! The phrase table is [`PHRASES`]; `docs/directives.md` documents it for people.
use std::collections::BTreeMap;
use thrum_core::directive::{Action, Drive, DriveGoal, SpeedProfile, Until};

/// What a directive text translated to.
#[derive(Clone, Debug, PartialEq)]
pub struct Translation {
    pub drive: Drive,
    /// One-shot actions the text asks for (`jump`), in order.
    pub actions: Vec<Action>,
    /// True when the text set a goal, pace, manner or limit, so the drive should be installed.
    /// A text that only asks for an action (`jump!`) leaves the drives in force alone.
    pub sets_drive: bool,
    /// Phrases the lexicon understood, in the order they appear in the text.
    pub understood: Vec<String>,
    /// Content words the lexicon did not recognise.
    pub ignored: Vec<String>,
}

/// One meaning a phrase carries. Target-taking acts consume the words after them as a target.
#[derive(Clone, Copy, Debug)]
enum Act {
    /// `come here`: approach the origin.
    Come,
    /// `go to X`, `run to X`: travel towards a named target, at `speed` when the verb sets one.
    Go { speed: Option<f32> },
    /// `sneak up on X`, `stalk X`, `approach X`: walk up to a target, quietly when `stealth`.
    Approach { speed: f32, stealth: bool },
    /// `sneak`, `creep` on their own: a slow, quiet pace.
    Sneak,
    /// `wander`, `explore`, `sniff around`: explore within a radius (m).
    Explore(f32),
    /// `stop`, `stay`, `sit`: stand still.
    Stop,
    /// `calm down`, `rest`: settle.
    Rest,
    /// `pick up speed`, `speed up`: ramp up from a walk to a fast pace.
    RampUp,
    /// `slow down`: ramp down to a walk.
    RampDown,
    /// A speed word, as a fraction of top speed.
    Speed(f32),
    /// `full sprint`, `flat out`: full speed.
    Max,
    /// `slowly`, `gently`: half the pace.
    Slowly,
    /// `quickly`, `fast`: at least a brisk pace.
    Quickly,
    /// `play with X`, `fetch X`, `chase X`: play with a target at `speed`.
    Play { speed: f32 },
    /// `run away from X`, `avoid X`: back away from a target.
    Avoid,
    /// A manner word setting one manner key.
    Manner(&'static str, f32),
    /// An until-clause.
    Until(Until),
    /// `jump`, `leap`, `hop`: a one-shot action.
    Do(Action),
}

impl Act {
    fn takes_target(self) -> bool {
        matches!(self, Act::Go { .. } | Act::Approach { .. } | Act::Play { .. } | Act::Avoid)
    }
}

/// The phrase table. Each entry is a sequence of lower-case words and the act it means.
const PHRASES: &[(&[&str], Act)] = &[
    (&["come", "here"], Act::Come),
    (&["go", "to"], Act::Go { speed: None }),
    (&["go", "towards"], Act::Go { speed: None }),
    (&["go", "toward"], Act::Go { speed: None }),
    (&["head", "to"], Act::Go { speed: None }),
    (&["head", "towards"], Act::Go { speed: None }),
    (&["move", "to"], Act::Go { speed: None }),
    (&["move", "towards"], Act::Go { speed: None }),
    (&["walk", "to"], Act::Go { speed: Some(0.35) }),
    (&["walk", "towards"], Act::Go { speed: Some(0.35) }),
    (&["trot", "to"], Act::Go { speed: Some(0.55) }),
    (&["run", "to"], Act::Go { speed: Some(0.75) }),
    (&["race", "to"], Act::Go { speed: Some(0.9) }),
    (&["dash", "to"], Act::Go { speed: Some(0.9) }),
    (&["sprint", "to"], Act::Go { speed: Some(0.9) }),
    (&["gallop", "to"], Act::Go { speed: Some(0.9) }),
    (&["sneak", "up", "on"], Act::Approach { speed: 0.2, stealth: true }),
    (&["creep", "up", "on"], Act::Approach { speed: 0.2, stealth: true }),
    (&["stalk"], Act::Approach { speed: 0.2, stealth: true }),
    (&["approach"], Act::Approach { speed: 0.45, stealth: false }),
    (&["sneak"], Act::Sneak),
    (&["creep"], Act::Sneak),
    (&["wander"], Act::Explore(4.0)),
    (&["explore"], Act::Explore(4.0)),
    (&["roam"], Act::Explore(4.0)),
    (&["sniff", "around"], Act::Explore(1.5)),
    (&["look", "around"], Act::Explore(2.0)),
    (&["stop"], Act::Stop),
    (&["stay"], Act::Stop),
    (&["sit"], Act::Stop),
    (&["freeze"], Act::Stop),
    (&["calm", "down"], Act::Rest),
    (&["relax"], Act::Rest),
    (&["rest"], Act::Rest),
    (&["slow", "down"], Act::RampDown),
    (&["pick", "up", "speed"], Act::RampUp),
    (&["speed", "up"], Act::RampUp),
    (&["accelerate"], Act::RampUp),
    (&["sprint"], Act::Speed(0.9)),
    (&["dash"], Act::Speed(0.9)),
    (&["race"], Act::Speed(0.9)),
    (&["gallop"], Act::Speed(0.9)),
    (&["bolt"], Act::Speed(0.9)),
    (&["run"], Act::Speed(0.75)),
    (&["jog"], Act::Speed(0.6)),
    (&["trot"], Act::Speed(0.55)),
    (&["walk"], Act::Speed(0.35)),
    (&["full", "sprint"], Act::Max),
    (&["full", "speed"], Act::Max),
    (&["flat", "out"], Act::Max),
    (&["play", "with"], Act::Play { speed: 0.6 }),
    (&["play"], Act::Play { speed: 0.6 }),
    (&["fetch"], Act::Play { speed: 0.6 }),
    (&["chase"], Act::Play { speed: 0.9 }),
    (&["run", "away", "from"], Act::Avoid),
    (&["back", "away", "from"], Act::Avoid),
    (&["keep", "away", "from"], Act::Avoid),
    (&["move", "away", "from"], Act::Avoid),
    (&["avoid"], Act::Avoid),
    (&["slowly"], Act::Slowly),
    (&["gently"], Act::Slowly),
    (&["quickly"], Act::Quickly),
    (&["fast"], Act::Quickly),
    (&["quietly"], Act::Manner("stealth", 0.8)),
    (&["sneakily"], Act::Manner("stealth", 0.8)),
    (&["happily"], Act::Manner("playfulness", 0.8)),
    (&["playfully"], Act::Manner("playfulness", 0.8)),
    (&["urgently"], Act::Manner("urgency", 0.9)),
    (&["carefully"], Act::Manner("caution", 0.8)),
    (&["cautiously"], Act::Manner("caution", 0.8)),
    (&["lazily"], Act::Manner("energy", 0.2)),
    (&["jump"], Act::Do(Action::Leap)),
    (&["jumps"], Act::Do(Action::Leap)),
    (&["leap"], Act::Do(Action::Leap)),
    (&["hop"], Act::Do(Action::Leap)),
    (&["bound"], Act::Do(Action::Leap)),
    (&["until", "tired"], Act::Until(Until::Tired(0.8))),
    (&["until", "arrived"], Act::Until(Until::Arrived)),
    (&["until", "you", "get", "there"], Act::Until(Until::Arrived)),
    (&["until", "there"], Act::Until(Until::Arrived)),
];

/// Words that end a target name.
const STOP: &[&str] = &[
    "and",
    "then",
    "until",
    "for",
    "while",
    "but",
    "so",
    "slowly",
    "gently",
    "quickly",
    "fast",
    "quietly",
    "happily",
    "playfully",
    "carefully",
    "cautiously",
    "urgently",
    "lazily",
    "sneakily",
    "flat",
    "full",
];

/// Articles and possessives dropped from the front of a target name.
const DETERMINERS: &[&str] = &["the", "a", "an", "my", "your", "its", "his", "her", "their", "this", "that", "some", "our"];

/// Words that carry no meaning here and are not reported as ignored.
const FILLER: &[&str] = &[
    "and", "then", "until", "for", "while", "but", "so", "a", "an", "the", "in", "on", "at", "it", "is", "be", "just", "please", "you", "re", "to", "up",
    "now", "into", "of", "with", "go", "off", "i", "we", "let", "me", "us", "do", "can", "will", "would", "should", "get", "there", "towards", "toward",
    "around", "out", "from", "away", "down", "speed", "seconds", "second", "secs", "sec", "s",
];

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !(c.is_alphanumeric() || c == '.')).map(|w| w.trim_matches('.')).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The longest phrase starting at `i`, if any.
fn phrase_at(toks: &[String], i: usize) -> Option<(Act, usize)> {
    let mut best: Option<(Act, usize)> = None;
    for (words, act) in PHRASES {
        let n = words.len();
        if i + n <= toks.len() && words.iter().zip(&toks[i..i + n]).all(|(w, t)| *w == t.as_str()) && best.is_none_or(|(_, b)| n > b) {
            best = Some((*act, n));
        }
    }
    best
}

/// `for 5 seconds`, `5 seconds`: a duration, with the number of tokens it used.
fn duration_at(toks: &[String], i: usize) -> Option<(f32, usize)> {
    let (num_at, skip) = if toks[i] == "for" { (i + 1, 1) } else { (i, 0) };
    let value: f32 = toks.get(num_at)?.parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let unit = toks.get(num_at + 1)?;
    if matches!(unit.as_str(), "seconds" | "second" | "secs" | "sec" | "s") {
        Some((value, skip + 2))
    } else {
        None
    }
}

/// The target name starting at `i`: the words up to a stop word, without leading articles.
fn target_at(toks: &[String], i: usize) -> (String, usize) {
    let mut words: Vec<&str> = Vec::new();
    let mut j = i;
    while j < toks.len() && !STOP.contains(&toks[j].as_str()) {
        words.push(toks[j].as_str());
        j += 1;
    }
    while words.first().is_some_and(|w| DETERMINERS.contains(w)) {
        words.remove(0);
    }
    (words.join(" "), j)
}

#[derive(Default)]
struct Parts {
    goal: Option<DriveGoal>,
    speed: Option<f32>,
    ramp: Option<(f32, f32, f32)>,
    max: bool,
    slow: bool,
    quick: bool,
    manner: BTreeMap<String, f32>,
    until: Option<Until>,
    actions: Vec<Action>,
    understood: Vec<String>,
    ignored: Vec<String>,
}

impl Parts {
    /// Set the goal if none is set yet; otherwise the phrase is ignored (one goal at a time).
    fn set_goal(&mut self, goal: DriveGoal, phrase: &str) {
        if self.goal.is_none() {
            self.goal = Some(goal);
            self.understood.push(phrase.to_string());
        } else {
            self.ignored.push(phrase.to_string());
        }
    }

    fn apply(&mut self, act: Act, phrase: &str, target: Option<String>) {
        let t = target.clone().unwrap_or_default();
        let shown = if t.is_empty() { phrase.to_string() } else { format!("{phrase} {t}") };
        match act {
            Act::Come => self.set_goal(DriveGoal::Approach { target: "here".into() }, phrase),
            Act::Go { speed } => {
                self.set_goal(DriveGoal::Travel { to: None, heading: None, toward: Some(t) }, &shown);
                if let Some(v) = speed {
                    self.speed.get_or_insert(v);
                }
            }
            Act::Approach { speed, stealth } => {
                self.set_goal(DriveGoal::Approach { target: t }, &shown);
                self.speed.get_or_insert(speed);
                if stealth {
                    self.manner.entry("stealth".into()).or_insert(0.9);
                }
            }
            Act::Sneak => {
                self.speed.get_or_insert(0.2);
                self.manner.entry("stealth".into()).or_insert(0.9);
                self.understood.push(phrase.to_string());
            }
            Act::Explore(r) => {
                if self.goal.is_none() {
                    self.goal = Some(DriveGoal::Explore { radius: r });
                    self.understood.push(phrase.to_string());
                } else if let Some(DriveGoal::Explore { radius }) = self.goal.as_mut() {
                    // Several explore phrases in one text widen the same exploration.
                    *radius = radius.max(r);
                    self.understood.push(phrase.to_string());
                } else {
                    self.ignored.push(phrase.to_string());
                }
            }
            Act::Stop => self.set_goal(DriveGoal::Stay, phrase),
            Act::Rest => self.set_goal(DriveGoal::Rest, phrase),
            Act::RampUp => {
                // From a near standstill: a ramp that starts at a third of top speed is a lunge, and
                // the feet cannot get into rhythm (WG-4807 footfall diagram).
                self.ramp.get_or_insert((0.05, 0.8, 4.0));
                self.understood.push(phrase.to_string());
            }
            Act::RampDown => {
                self.ramp.get_or_insert((0.7, 0.2, 3.0));
                self.understood.push(phrase.to_string());
            }
            Act::Speed(v) => {
                self.speed.get_or_insert(v);
                self.understood.push(phrase.to_string());
            }
            Act::Max => {
                self.max = true;
                self.understood.push(phrase.to_string());
            }
            Act::Slowly => {
                self.slow = true;
                self.understood.push(phrase.to_string());
            }
            Act::Quickly => {
                self.quick = true;
                self.understood.push(phrase.to_string());
            }
            Act::Play { speed } => {
                self.set_goal(DriveGoal::Play { target: t }, &shown);
                self.speed.get_or_insert(speed);
                self.manner.entry("playfulness".into()).or_insert(0.8);
            }
            Act::Avoid => {
                self.set_goal(DriveGoal::Avoid { target: t }, &shown);
            }
            Act::Manner(key, v) => {
                self.manner.insert(key.to_string(), v);
                self.understood.push(phrase.to_string());
            }
            Act::Do(a) => {
                self.actions.push(a);
                self.understood.push(phrase.to_string());
            }
            Act::Until(u) => {
                if self.until.is_none() {
                    self.until = Some(u);
                    self.understood.push(phrase.to_string());
                } else {
                    self.ignored.push(phrase.to_string());
                }
            }
        }
    }
}

/// The pace a goal moves at when the text names no speed.
fn default_speed(goal: &DriveGoal) -> f32 {
    match goal {
        DriveGoal::Travel { .. } => 0.5,
        DriveGoal::Explore { .. } => 0.35,
        DriveGoal::Approach { .. } => 0.45,
        DriveGoal::Avoid { .. } => 0.8,
        DriveGoal::Play { .. } => 0.6,
        DriveGoal::Stay | DriveGoal::Rest => 0.0,
    }
}

/// Translate a directive text into a drive, with the lexicon. Targets are returned as the
/// words the text used (`"ball"`, `"here"`); resolve them against the world before installing.
pub fn translate(text: &str) -> Result<Translation, String> {
    let toks = tokens(text);
    if toks.is_empty() {
        return Err("the directive is empty".into());
    }
    let mut p = Parts::default();
    let mut i = 0;
    while i < toks.len() {
        if let Some((secs, used)) = duration_at(&toks, i) {
            if p.until.is_none() {
                p.until = Some(Until::Seconds(secs));
                p.understood.push(toks[i..i + used].join(" "));
            } else {
                p.ignored.push(toks[i..i + used].join(" "));
            }
            i += used;
            continue;
        }
        if let Some((act, len)) = phrase_at(&toks, i) {
            let phrase = toks[i..i + len].join(" ");
            i += len;
            if act.takes_target() {
                let (target, end) = target_at(&toks, i);
                if target.is_empty() {
                    return Err(format!("`{phrase}` needs a target: name an object or creature, for example `{phrase} the ball`"));
                }
                i = end;
                p.apply(act, &phrase, Some(target));
            } else {
                p.apply(act, &phrase, None);
            }
            continue;
        }
        if !FILLER.contains(&toks[i].as_str()) && !DETERMINERS.contains(&toks[i].as_str()) {
            p.ignored.push(toks[i].clone());
        }
        i += 1;
    }
    if p.understood.is_empty() {
        return Err(format!("no part of the directive was understood (ignored: {})", p.ignored.join(", ")));
    }

    let sets_drive = p.goal.is_some() || p.speed.is_some() || p.ramp.is_some() || p.max || p.slow || p.quick || !p.manner.is_empty() || p.until.is_some();
    // Goal: when the text names none, keep going straight ahead.
    let goal = p.goal.clone().unwrap_or(DriveGoal::Travel { to: None, heading: None, toward: None });
    let speed = match goal {
        DriveGoal::Stay | DriveGoal::Rest => SpeedProfile::Fixed(0.0),
        _ => match p.ramp {
            Some((from, to, seconds)) => {
                let (mut from, mut to) = (from, if p.max { 1.0 } else { to });
                if p.slow && !p.max {
                    from *= 0.5;
                    to *= 0.5;
                }
                if p.quick {
                    to = to.max(0.8);
                }
                SpeedProfile::Ramp { from, to, seconds }
            }
            None if p.max => SpeedProfile::Max,
            None => {
                let base = p.speed.unwrap_or_else(|| default_speed(&goal));
                let mut v = if p.slow { base * 0.5 } else { base };
                if p.quick {
                    v = v.max(0.8);
                }
                SpeedProfile::Fixed(v.clamp(0.0, 1.0))
            }
        },
    };
    let drive = Drive { id: "drive".into(), goal, speed, manner: p.manner, until: p.until.unwrap_or(Until::Forever), priority: 0.5 };
    drive.validate()?;
    Ok(Translation { drive, actions: p.actions, sets_drive, understood: p.understood, ignored: p.ignored })
}
