//! Selectors (docs/performance-graph.md section 1.1): parsed once into a typed value, printed
//! back in one canonical form, checked against the domain of the field they sit in, and
//! resolved against an articulation into concrete ids.

use crate::util::{glob, is_graph_slug};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use thrum_gen_core::{OntogenError, Result, Side};
use thrum_gen_motion::nearest_ids;
use thrum_gen_rig::Articulation;

/// Which girdle `girdle:` names. Indexed from the front: `0` is the foremost girdle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GirdleRef {
    Index(u32),
    Last,
}

/// A group of supports by role in one synthesis (`set:kept`, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanSet {
    Kept,
    Moved,
    Freed,
    Landing,
}

impl PlanSet {
    fn name(self) -> &'static str {
        match self {
            PlanSet::Kept => "kept",
            PlanSet::Moved => "moved",
            PlanSet::Freed => "freed",
            PlanSet::Landing => "landing",
        }
    }
}

/// A typed selector. In JSON it is its canonical string.
///
/// Values read from text are always in canonical form (operands sorted bytewise by their text
/// and deduplicated, negations pushed to the atoms, no nested unions or intersections that the
/// text could not express). A value built by hand in another shape prints as its canonical
/// equivalent; [`Selector::normalised`] returns that equivalent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Selector {
    /// `*`
    Any,
    /// `sit`, `stand_idle`, `leg.hind.right/foot`; `*` inside matches any run of characters.
    Id(String),
    /// `family:seated`
    Family(String),
    /// `@supports`
    Group(String),
    /// `girdle:0`, `girdle:last`
    Girdle(GirdleRef),
    /// `side:left`
    Side(Side),
    /// `rest:haunch_left`: a rest patch id.
    Rest(String),
    /// `landmark:body`: an articulation landmark.
    Landmark(String),
    /// `bone:<bone id>`
    Bone(String),
    /// `goal:look`: a goal resource.
    Goal(String),
    /// `bridge:sit_down`: a state part-way through a bridge of that relationship.
    Bridge(String),
    /// `phase:sit_down.lower`: a state in that phase.
    Phase { relationship: String, phase: String },
    /// `set:kept`: supports by role in one synthesis (relationships only).
    PlanSet(PlanSet),
    /// `entry`: where the performance began (exits only).
    Entry,
    /// `destination`: the realised destination posture (relationships only).
    Destination,
    /// `!a`
    Not(Box<Selector>),
    /// `a&b`
    All(Vec<Selector>),
    /// `a|b`
    Union(Vec<Selector>),
}

fn is_id_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'/' | b'_' | b'-')
}

const ATOM_HELP: &str = "atoms are `*`, `entry`, `destination`, an id, `@group`, `family:<name>`, `side:left|right|center`, \
                         `girdle:<n>|last`, `rest:<id>`, `landmark:<id>`, `bone:<id>`, `goal:<name>`, `bridge:<id>`, \
                         `phase:<relationship>.<phase>` and `set:kept|moved|freed|landing`; join with `&` and `|`, negate with `!`";

fn syntax(text: &str, message: impl Into<String>) -> OntogenError {
    OntogenError::new("graph.selector", message).subject(text).hint(ATOM_HELP)
}

fn name_of(text: &str, what: &str, value: &str) -> Result<String> {
    if !value.is_empty() && value.bytes().all(is_id_char) {
        Ok(value.to_string())
    } else {
        Err(syntax(text, format!("`{text}`: `{value}` is not {what}")))
    }
}

fn slug_of(text: &str, what: &str, value: &str) -> Result<String> {
    if is_graph_slug(value) {
        Ok(value.to_string())
    } else {
        Err(syntax(text, format!("`{text}`: `{value}` is not {what} (lowercase letters, digits, `_` and `-`)")))
    }
}

fn parse_atom(text: &str, atom: &str) -> Result<Selector> {
    match atom {
        "" => return Err(syntax(text, format!("`{text}` has an empty operand"))),
        "*" => return Ok(Selector::Any),
        "entry" => return Ok(Selector::Entry),
        "destination" => return Ok(Selector::Destination),
        _ => {}
    }
    if let Some(group) = atom.strip_prefix('@') {
        return Ok(Selector::Group(name_of(text, "a group name", group)?));
    }
    if let Some((prefix, rest)) = atom.split_once(':') {
        return match prefix {
            "family" => Ok(Selector::Family(name_of(text, "a family name", rest)?)),
            "side" => match rest {
                "left" => Ok(Selector::Side(Side::Left)),
                "right" => Ok(Selector::Side(Side::Right)),
                "center" => Ok(Selector::Side(Side::Center)),
                _ => Err(syntax(text, format!("`{text}`: `{rest}` is not a side"))),
            },
            "girdle" => {
                if rest == "last" {
                    Ok(Selector::Girdle(GirdleRef::Last))
                } else if rest.starts_with('-') {
                    Err(syntax(text, format!("`{text}`: girdle indices are counted from the front and are not negative; `girdle:-1` does not exist"))
                        .hint("use `girdle:last` for the rearmost girdle"))
                } else if !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit()) {
                    rest.parse::<u32>()
                        .map(|i| Selector::Girdle(GirdleRef::Index(i)))
                        .map_err(|_| syntax(text, format!("`{text}`: `{rest}` is not a girdle index")))
                } else {
                    Err(syntax(text, format!("`{text}`: `{rest}` is not a girdle index or `last`")))
                }
            }
            "rest" => Ok(Selector::Rest(slug_of(text, "a rest id", rest)?)),
            "landmark" => Ok(Selector::Landmark(name_of(text, "a landmark id", rest)?)),
            "bone" => Ok(Selector::Bone(name_of(text, "a bone id", rest)?)),
            "goal" => Ok(Selector::Goal(slug_of(text, "a goal name", rest)?)),
            "bridge" => Ok(Selector::Bridge(slug_of(text, "a relationship id", rest)?)),
            "phase" => {
                let Some((relationship, phase)) = rest.split_once('.') else {
                    return Err(syntax(text, format!("`{text}`: a phase origin is `phase:<relationship>.<phase>`")));
                };
                Ok(Selector::Phase { relationship: slug_of(text, "a relationship id", relationship)?, phase: slug_of(text, "a phase id", phase)? })
            }
            "set" => match rest {
                "kept" => Ok(Selector::PlanSet(PlanSet::Kept)),
                "moved" => Ok(Selector::PlanSet(PlanSet::Moved)),
                "freed" => Ok(Selector::PlanSet(PlanSet::Freed)),
                "landing" => Ok(Selector::PlanSet(PlanSet::Landing)),
                _ => Err(syntax(text, format!("`{text}`: `{rest}` is not a plan set (kept, moved, freed, landing)"))),
            },
            _ => Err(syntax(text, format!("`{text}`: `{prefix}:` is not a selector prefix"))),
        };
    }
    if atom.bytes().all(|c| is_id_char(c) || c == b'*') {
        Ok(Selector::Id(atom.to_string()))
    } else {
        let bad = atom.chars().find(|c| !(c.is_ascii() && (is_id_char(*c as u8) || *c == '*'))).unwrap_or(' ');
        Err(syntax(text, format!("`{text}`: `{atom}` holds `{bad}`, which no selector uses")))
    }
}

/// A literal of the normal form: an atom, or the negation of one.
#[derive(Clone)]
struct Lit {
    negated: bool,
    atom: Selector,
}

type Conj = Vec<Lit>;

fn product(a: &[Conj], b: &[Conj]) -> Vec<Conj> {
    let mut out = Vec::with_capacity(a.len() * b.len());
    for x in a {
        for y in b {
            let mut c = x.clone();
            c.extend(y.iter().cloned());
            out.push(c);
        }
    }
    out
}

/// Disjunctive normal form of `sel` (negated when `neg`), negation only on atoms.
fn dnf(sel: &Selector, neg: bool) -> Vec<Conj> {
    match sel {
        Selector::Not(inner) => dnf(inner, !neg),
        Selector::Union(v) if !neg => v.iter().flat_map(|s| dnf(s, false)).collect(),
        Selector::All(v) if neg => v.iter().flat_map(|s| dnf(s, true)).collect(),
        Selector::All(v) => v.iter().fold(vec![Vec::new()], |acc, s| product(&acc, &dnf(s, false))),
        Selector::Union(v) => v.iter().fold(vec![Vec::new()], |acc, s| product(&acc, &dnf(s, true))),
        atom => vec![vec![Lit { negated: neg, atom: atom.clone() }]],
    }
}

fn lit_selector(l: &Lit) -> Selector {
    if l.negated {
        Selector::Not(Box::new(l.atom.clone()))
    } else {
        l.atom.clone()
    }
}

fn sorted_unique(mut v: Vec<Selector>) -> Vec<Selector> {
    v.sort_by_cached_key(|s| s.to_string());
    v.dedup_by(|a, b| a.to_string() == b.to_string());
    v
}

impl Selector {
    /// Parse selector text. Errors are `graph.selector`.
    pub fn parse(text: &str) -> Result<Selector> {
        if text.is_empty() {
            return Err(syntax(text, "a selector is not empty"));
        }
        if let Some(c) = text.chars().find(|c| c.is_whitespace()) {
            return Err(syntax(text, format!("`{text}` holds whitespace ({c:?}); selectors have none")));
        }
        if text.contains('(') || text.contains(')') {
            return Err(syntax(text, format!("`{text}` holds parentheses; a selector needing them is two selectors")));
        }
        let mut union = Vec::new();
        for inter in text.split('|') {
            let mut operands = Vec::new();
            for unary in inter.split('&') {
                let bangs = unary.bytes().take_while(|b| *b == b'!').count();
                let mut s = parse_atom(text, &unary[bangs..])?;
                for _ in 0..bangs {
                    s = Selector::Not(Box::new(s));
                }
                operands.push(s);
            }
            union.push(if operands.len() == 1 { operands.remove(0) } else { Selector::All(operands) });
        }
        let raw = if union.len() == 1 { union.remove(0) } else { Selector::Union(union) };
        Ok(raw.normalised())
    }

    /// Union of `parts` in canonical form.
    pub fn union(parts: Vec<Selector>) -> Selector {
        Selector::Union(parts).normalised()
    }

    /// Intersection of `parts` in canonical form.
    pub fn all(parts: Vec<Selector>) -> Selector {
        Selector::All(parts).normalised()
    }

    /// The canonical equivalent: negations on atoms only, intersections inside one union,
    /// operands sorted bytewise by text and deduplicated, single operands unwrapped.
    pub fn normalised(&self) -> Selector {
        let mut terms = Vec::new();
        for conj in dnf(self, false) {
            let lits: Vec<Selector> = conj.iter().map(lit_selector).collect();
            let mut lits = sorted_unique(lits);
            terms.push(match lits.len() {
                0 => Selector::Any,
                1 => lits.remove(0),
                _ => Selector::All(lits),
            });
        }
        let mut terms = sorted_unique(terms);
        match terms.len() {
            0 => Selector::Not(Box::new(Selector::Any)),
            1 => terms.remove(0),
            _ => Selector::Union(terms),
        }
    }

    /// The atoms of the selector (everything that is not `!`, `&` or `|`), with whether each
    /// sits under an odd number of negations.
    pub fn atoms(&self) -> Vec<(&Selector, bool)> {
        fn go<'a>(s: &'a Selector, neg: bool, out: &mut Vec<(&'a Selector, bool)>) {
            match s {
                Selector::Not(i) => go(i, !neg, out),
                Selector::All(v) | Selector::Union(v) => v.iter().for_each(|x| go(x, neg, out)),
                a => out.push((a, neg)),
            }
        }
        let mut out = Vec::new();
        go(self, false, &mut out);
        out
    }

    /// True for a plain `Id` with no `*` wildcard.
    pub fn is_plain_id(&self) -> Option<&str> {
        match self {
            Selector::Id(s) if !s.contains('*') => Some(s),
            _ => None,
        }
    }

    /// True when the selector selects a posture or node with this id and family. Atoms that do
    /// not name a posture or node (`@group`, `rest:`, `entry`, ...) select nothing.
    pub fn matches_named(&self, id: &str, family: Option<&str>) -> bool {
        match self {
            Selector::Any => true,
            Selector::Id(p) => glob(p, id),
            Selector::Family(f) => family == Some(f.as_str()),
            Selector::Not(i) => !i.matches_named(id, family),
            Selector::All(v) => v.iter().all(|s| s.matches_named(id, family)),
            Selector::Union(v) => v.iter().any(|s| s.matches_named(id, family)),
            _ => false,
        }
    }

    fn write(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Selector::Any => f.write_str("*"),
            Selector::Id(s) => f.write_str(s),
            Selector::Family(s) => write!(f, "family:{s}"),
            Selector::Group(s) => write!(f, "@{s}"),
            Selector::Girdle(GirdleRef::Index(i)) => write!(f, "girdle:{i}"),
            Selector::Girdle(GirdleRef::Last) => f.write_str("girdle:last"),
            Selector::Side(Side::Left) => f.write_str("side:left"),
            Selector::Side(Side::Right) => f.write_str("side:right"),
            Selector::Side(Side::Center) => f.write_str("side:center"),
            Selector::Rest(s) => write!(f, "rest:{s}"),
            Selector::Landmark(s) => write!(f, "landmark:{s}"),
            Selector::Bone(s) => write!(f, "bone:{s}"),
            Selector::Goal(s) => write!(f, "goal:{s}"),
            Selector::Bridge(s) => write!(f, "bridge:{s}"),
            Selector::Phase { relationship, phase } => write!(f, "phase:{relationship}.{phase}"),
            Selector::PlanSet(p) => write!(f, "set:{}", p.name()),
            Selector::Entry => f.write_str("entry"),
            Selector::Destination => f.write_str("destination"),
            Selector::Not(i) => {
                f.write_str("!")?;
                i.write(f)
            }
            Selector::All(v) => join(f, v, "&"),
            Selector::Union(v) => join(f, v, "|"),
        }
    }
}

fn join(f: &mut fmt::Formatter<'_>, v: &[Selector], sep: &str) -> fmt::Result {
    for (i, s) in v.iter().enumerate() {
        if i > 0 {
            f.write_str(sep)?;
        }
        s.write(f)?;
    }
    Ok(())
}

impl fmt::Display for Selector {
    /// The canonical text of the selector.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.normalised();
        n.write(f)
    }
}

impl TryFrom<String> for Selector {
    type Error = OntogenError;
    fn try_from(s: String) -> Result<Self> {
        Selector::parse(&s)
    }
}

impl TryFrom<&str> for Selector {
    type Error = OntogenError;
    fn try_from(s: &str) -> Result<Self> {
        Selector::parse(s)
    }
}

impl From<Selector> for String {
    fn from(s: Selector) -> String {
        s.to_string()
    }
}

impl From<&Selector> for String {
    fn from(s: &Selector) -> String {
        s.to_string()
    }
}

impl std::str::FromStr for Selector {
    type Err = OntogenError;
    fn from_str(s: &str) -> Result<Self> {
        Selector::parse(s)
    }
}

// ------------------------------------------------------------------ domains

/// What a selector selects in the field it sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomainKind {
    /// Postures: `*`, an id, `family:`.
    Posture,
    /// A posture, or `destination` inside a relationship (`SupportAt.of`).
    PostureOrDestination,
    /// An exit posture: a posture, or `entry`.
    ExitPosture,
    /// The start of a relationship: a posture, node, `family:`, or an origin (`bridge:`, `phase:`).
    Origin,
    /// Performances (compatibility rules): `*`, an id, `family:`.
    Node,
    /// Supports: `*`, an id, `@group`, `girdle:`, `side:`, `set:`.
    Support,
    /// Supports and rest patches: a support selector plus `rest:`.
    Contact,
    /// Controls (chains and the like): an id, `@group`, `girdle:`, `side:`, `set:`.
    Control,
    /// What a claim names: a control, group, support, `root`, `posture`, `goal:`, `landmark:`, `bone:`.
    Resource,
}

/// The field a selector sits in: its kind, and whether the field is inside a relationship.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Domain {
    pub kind: DomainKind,
    pub in_relationship: bool,
}

impl Domain {
    pub const fn new(kind: DomainKind) -> Domain {
        Domain { kind, in_relationship: false }
    }
    pub const fn in_relationship(kind: DomainKind) -> Domain {
        Domain { kind, in_relationship: true }
    }
}

fn atom_class(a: &Selector) -> &'static str {
    match a {
        Selector::Any => "`*`",
        Selector::Id(_) => "an id",
        Selector::Family(_) => "`family:`",
        Selector::Group(_) => "`@group`",
        Selector::Girdle(_) => "`girdle:`",
        Selector::Side(_) => "`side:`",
        Selector::Rest(_) => "`rest:`",
        Selector::Landmark(_) => "`landmark:`",
        Selector::Bone(_) => "`bone:`",
        Selector::Goal(_) => "`goal:`",
        Selector::Bridge(_) => "`bridge:`",
        Selector::Phase { .. } => "`phase:`",
        Selector::PlanSet(_) => "`set:`",
        Selector::Entry => "`entry`",
        Selector::Destination => "`destination`",
        Selector::Not(_) | Selector::All(_) | Selector::Union(_) => "an operator",
    }
}

impl Selector {
    /// Why each atom that does not belong in `domain` does not; empty when the selector fits.
    pub fn domain_violations(&self, domain: Domain) -> Vec<String> {
        use DomainKind as K;
        let mut out = Vec::new();
        for (atom, _) in self.atoms() {
            let k = domain.kind;
            let ok = match atom {
                Selector::Any | Selector::Id(_) => true,
                Selector::Family(_) => matches!(k, K::Posture | K::PostureOrDestination | K::ExitPosture | K::Origin | K::Node),
                Selector::Group(_) | Selector::Girdle(_) => matches!(k, K::Support | K::Contact | K::Control | K::Resource),
                Selector::Side(s) => {
                    *s != Side::Center && matches!(k, K::Support | K::Contact | K::Control | K::Resource)
                        || *s == Side::Center && matches!(k, K::Control | K::Resource)
                }
                Selector::Rest(_) => k == K::Contact,
                Selector::Landmark(_) | Selector::Bone(_) => matches!(k, K::Control | K::Resource),
                Selector::Goal(_) => k == K::Resource,
                Selector::Bridge(_) | Selector::Phase { .. } => k == K::Origin,
                Selector::PlanSet(_) => domain.in_relationship && matches!(k, K::Support | K::Contact | K::Control),
                Selector::Entry => k == K::ExitPosture,
                Selector::Destination => domain.in_relationship && k == K::PostureOrDestination,
                Selector::Not(_) | Selector::All(_) | Selector::Union(_) => true,
            };
            if !ok {
                out.push(format!("{} (`{atom}`) cannot be used here: this field selects {}", atom_class(atom), domain_words(domain)));
            }
        }
        out
    }
}

fn domain_words(d: Domain) -> &'static str {
    match d.kind {
        DomainKind::Posture => "postures (`*`, a posture id, `family:`)",
        DomainKind::PostureOrDestination => "postures (`*`, a posture id, `family:`, and `destination` inside a relationship)",
        DomainKind::ExitPosture => "postures (`*`, a posture id, `family:`, and `entry`)",
        DomainKind::Origin => "states (postures, nodes, `family:`, `bridge:`, `phase:`)",
        DomainKind::Node => "performances (`*`, a node id, `family:`)",
        DomainKind::Support => "supports (an id, `@group`, `girdle:`, `side:`, and `set:` inside a relationship)",
        DomainKind::Contact => "supports and rests (supports, `rest:`)",
        DomainKind::Control => "controls (an id, `@group`, `girdle:`, `side:`, `landmark:`, `bone:`)",
        DomainKind::Resource => "controls, supports, groups, `root`, `posture` and `goal:` resources",
    }
}

// ------------------------------------------------------------------ resolution

/// What a resolution returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// Support effector control ids, in support order (rear girdle first, left before right).
    Supports,
    /// Chain control ids.
    Chains,
    /// Any control id.
    Controls,
    /// Support effector ids and `rest:<id>` entries.
    Contacts,
    /// Everything the selector names: controls, `landmark:<id>`, `bone:<id>`, `goal:<name>`, `posture`.
    Resources,
}

/// The facts a selector is resolved against: the articulation and the rest patch ids of the graph.
pub struct ResolveEnv<'a> {
    pub art: &'a Articulation,
    /// Rest ids the graph's postures define (`rest:` atoms resolve to these).
    pub rests: BTreeSet<String>,
}

impl<'a> ResolveEnv<'a> {
    pub fn new(art: &'a Articulation) -> ResolveEnv<'a> {
        ResolveEnv { art, rests: BTreeSet::new() }
    }
    pub fn with_rests<I: IntoIterator<Item = String>>(mut self, rests: I) -> ResolveEnv<'a> {
        self.rests.extend(rests);
        self
    }
}

/// An atom that selected nothing on this body, with what would have selected something.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Unmatched {
    pub atom: String,
    pub why: String,
    pub alternatives: Vec<String>,
}

/// The ids a selector selects on a body, and the atoms that selected nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Resolved {
    pub ids: Vec<String>,
    pub unmatched: Vec<Unmatched>,
}

impl Resolved {
    /// `Ok(ids)` when every positive atom selected something and the result is not empty;
    /// otherwise `graph.selector_unbound` naming the valid alternatives.
    pub fn strict(self, selector: &Selector) -> Result<Vec<String>> {
        if self.unmatched.is_empty() && !self.ids.is_empty() {
            return Ok(self.ids);
        }
        let mut subjects = vec![selector.to_string()];
        let mut hints = Vec::new();
        let mut why = Vec::new();
        for u in &self.unmatched {
            why.push(format!("`{}`: {}", u.atom, u.why));
            if !u.alternatives.is_empty() {
                hints.push(format!("for `{}` the valid choices include {}", u.atom, u.alternatives.join(", ")));
            }
            subjects.push(u.atom.clone());
        }
        let message = if why.is_empty() {
            format!("selector `{selector}` selects nothing on this body")
        } else {
            format!("selector `{selector}` does not bind: {}", why.join("; "))
        };
        let mut e = OntogenError::new("graph.selector_unbound", message).subjects(subjects);
        if !hints.is_empty() {
            e = e.hint(hints.join("; "));
        }
        Err(e)
    }
}

fn support_order(art: &Articulation) -> Vec<String> {
    let mut v: Vec<(u32, u8, &str)> = art
        .supports
        .iter()
        .map(|s| {
            (
                s.girdle,
                match s.side {
                    Side::Left => 0u8,
                    Side::Right => 1,
                    Side::Center => 2,
                },
                s.effector.as_str(),
            )
        })
        .collect();
    v.sort();
    v.into_iter().map(|(_, _, e)| e.to_string()).collect()
}

fn alternatives(ids: &[String], wanted: &str) -> Vec<String> {
    let words = wanted.replace('*', "");
    nearest_ids(ids, &words, 5)
}

/// The index into `Articulation::girdles` of the girdle `g` names. Girdles are indexed from the
/// front here (`girdle:0` is the foremost) and from the rear in the articulation.
pub fn girdle_index(art: &Articulation, g: GirdleRef) -> Option<usize> {
    let n = art.girdles.len();
    match g {
        GirdleRef::Last => (n > 0).then_some(0),
        GirdleRef::Index(i) => (i as usize).lt(&n).then(|| n - 1 - i as usize),
    }
}

struct Eval<'a> {
    env: &'a ResolveEnv<'a>,
    universe: BTreeSet<String>,
    unmatched: Vec<Unmatched>,
}

impl Eval<'_> {
    fn miss(&mut self, neg: bool, atom: &Selector, why: String, alts: Vec<String>) -> BTreeSet<String> {
        if !neg {
            let u = Unmatched { atom: atom.to_string(), why, alternatives: alts };
            if !self.unmatched.contains(&u) {
                self.unmatched.push(u);
            }
        }
        BTreeSet::new()
    }

    fn eval(&mut self, sel: &Selector, neg: bool) -> BTreeSet<String> {
        let art = self.env.art;
        match sel {
            Selector::Not(i) => {
                let inner = self.eval(i, !neg);
                self.universe.difference(&inner).cloned().collect()
            }
            Selector::All(v) => {
                let mut it = v.iter();
                let Some(first) = it.next() else { return self.universe.clone() };
                let mut acc = self.eval(first, neg);
                for s in it {
                    let x = self.eval(s, neg);
                    acc = acc.intersection(&x).cloned().collect();
                }
                acc
            }
            Selector::Union(v) => v.iter().flat_map(|s| self.eval(s, neg)).collect(),
            Selector::Any => self.universe.clone(),
            Selector::Id(pat) => {
                let mut out: BTreeSet<String> = art.controls.iter().filter(|c| glob(pat, &c.id)).map(|c| c.id.clone()).collect();
                if glob(pat, "posture") {
                    out.insert("posture".to_string());
                }
                if out.is_empty() {
                    let ids: Vec<String> = art.controls.iter().map(|c| c.id.clone()).collect();
                    let alts = alternatives(&ids, pat);
                    return self.miss(neg, sel, format!("no control or support has the id `{pat}`"), alts);
                }
                out
            }
            Selector::Family(f) => self.miss(neg, sel, format!("`family:{f}` selects postures, not parts of the body"), Vec::new()),
            Selector::Group(g) => {
                let ids: BTreeSet<String> = art.group(g).iter().filter(|id| art.control(id).is_some()).cloned().collect();
                if ids.is_empty() {
                    let names: Vec<String> = art.groups.iter().filter(|(_, v)| !v.is_empty()).map(|(k, _)| format!("@{k}")).collect();
                    return self.miss(neg, sel, format!("this body has no group `{g}`"), names);
                }
                ids
            }
            Selector::Girdle(g) => match girdle_index(art, *g).and_then(|i| art.girdles.get(i)) {
                Some(girdle) => girdle.supports.iter().cloned().collect(),
                None => {
                    let n = art.girdles.len();
                    let mut alts: Vec<String> = (0..n).map(|i| format!("girdle:{i}")).collect();
                    if n > 0 {
                        alts.push("girdle:last".to_string());
                    }
                    let why = if n == 0 { "this body has no girdles".to_string() } else { format!("this body has {n} girdle(s), indexed from the front") };
                    self.miss(neg, sel, why, alts)
                }
            },
            Selector::Side(s) => {
                let out: BTreeSet<String> = art.controls.iter().filter(|c| c.side == *s).map(|c| c.id.clone()).collect();
                if out.is_empty() {
                    return self.miss(neg, sel, "no control is on that side".to_string(), Vec::new());
                }
                out
            }
            Selector::Rest(r) => {
                if self.env.rests.contains(r) {
                    BTreeSet::from([format!("rest:{r}")])
                } else {
                    let alts: Vec<String> = self.env.rests.iter().map(|r| format!("rest:{r}")).collect();
                    self.miss(neg, sel, format!("no posture of the graph has a rest `{r}`"), alts)
                }
            }
            Selector::Landmark(l) => {
                if art.landmarks.contains_key(l) {
                    BTreeSet::from([format!("landmark:{l}")])
                } else {
                    let ids: Vec<String> = art.landmarks.keys().cloned().collect();
                    let alts = alternatives(&ids, l).into_iter().map(|a| format!("landmark:{a}")).collect();
                    self.miss(neg, sel, format!("this body has no landmark `{l}`"), alts)
                }
            }
            Selector::Bone(b) => {
                let bones: BTreeSet<&String> = art.controls.iter().flat_map(|c| c.bones.iter()).collect();
                if bones.contains(b) {
                    BTreeSet::from([format!("bone:{b}")])
                } else {
                    let ids: Vec<String> = bones.into_iter().cloned().collect();
                    let alts = alternatives(&ids, b).into_iter().map(|a| format!("bone:{a}")).collect();
                    self.miss(neg, sel, format!("no control of this body drives a bone `{b}`"), alts)
                }
            }
            Selector::Goal(g) => BTreeSet::from([format!("goal:{g}")]),
            Selector::Bridge(_) | Selector::Phase { .. } => {
                self.miss(neg, sel, "an origin names a running bridge, not a part of the body".to_string(), Vec::new())
            }
            Selector::PlanSet(_) => self.miss(neg, sel, "a plan set is known only to the synthesis that plans it".to_string(), Vec::new()),
            Selector::Entry | Selector::Destination => self.miss(neg, sel, "this atom names a state, not a part of the body".to_string(), Vec::new()),
        }
    }
}

impl Selector {
    /// The ids this selector selects on the body, filtered to `want`. Atoms that select nothing
    /// are listed with their valid alternatives in [`Resolved::unmatched`]; they are a binding
    /// reason, not a failure.
    pub fn resolve(&self, env: &ResolveEnv<'_>, want: Want) -> Resolved {
        let art = env.art;
        let mut universe: BTreeSet<String> = art.controls.iter().map(|c| c.id.clone()).collect();
        universe.extend(env.rests.iter().map(|r| format!("rest:{r}")));
        let mut ev = Eval { env, universe, unmatched: Vec::new() };
        let set = ev.eval(self, false);
        let supports: Vec<String> = support_order(art).into_iter().filter(|id| set.contains(id)).collect();
        let ids: Vec<String> = match want {
            Want::Supports => supports,
            Want::Chains => art.chains.iter().filter(|c| set.contains(&c.control)).map(|c| c.control.clone()).collect(),
            Want::Controls | Want::Resources => {
                let mut ids = supports;
                ids.extend(art.controls.iter().filter(|c| set.contains(&c.id) && art.support(&c.id).is_none()).map(|c| c.id.clone()));
                if want == Want::Resources {
                    ids.extend(set.iter().filter(|id| art.control(id).is_none()).cloned());
                }
                ids
            }
            Want::Contacts => {
                let mut ids = supports;
                ids.extend(set.iter().filter(|id| id.starts_with("rest:")).cloned());
                ids
            }
        };
        Resolved { ids, unmatched: ev.unmatched }
    }
}
