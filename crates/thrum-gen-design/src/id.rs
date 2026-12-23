//! Stable semantic identifiers (docs/design-ir.md, section 2).
//!
//! Every identifier is validated when it is constructed or deserialized, so a value of one of
//! these types is always well formed.

use serde::{Deserialize, Serialize};
use std::fmt;
use thrum_gen_core::{content_hash, Side};

/// A malformed identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdError {
    /// Which identifier type rejected the value (`part id`, `relation id`, ...).
    pub kind: &'static str,
    pub value: String,
    pub reason: String,
}

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a valid {}: {}", self.value, self.kind, self.reason)
    }
}
impl std::error::Error for IdError {}

fn id_error(kind: &'static str, value: &str, reason: impl Into<String>) -> IdError {
    IdError { kind, value: value.to_string(), reason: reason.into() }
}

/// `[a-z][a-z0-9_]*`.
fn is_word(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some('a'..='z')) && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

/// A word, or a run of digits (`toe.2`).
fn is_atom(s: &str) -> bool {
    is_word(s) || (!s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
}

const SIDE_LEFT: &str = "left";
const SIDE_RIGHT: &str = "right";

/// Semantic part path: lowercase segments joined by `/`, each segment one or more `.`-separated
/// atoms (`limb.fore.left/paw/toe.2`). A segment starts with a word; `left`/`right` may only be
/// the last atom of a segment and appear at most once in the path (descendants of a paired part
/// inherit its side). Ids never contain geometry-dependent indices.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PartId(String);

impl PartId {
    pub fn new(s: impl Into<String>) -> Result<PartId, IdError> {
        let s = s.into();
        const KIND: &str = "part id";
        if s.is_empty() {
            return Err(id_error(KIND, &s, "it is empty"));
        }
        let mut sides = 0;
        for segment in s.split('/') {
            if segment.is_empty() {
                return Err(id_error(KIND, &s, "it has an empty segment"));
            }
            let atoms: Vec<&str> = segment.split('.').collect();
            if !is_word(atoms[0]) {
                return Err(id_error(KIND, &s, format!("segment `{segment}` must start with a lowercase word")));
            }
            for (i, atom) in atoms.iter().enumerate() {
                if !is_atom(atom) {
                    return Err(id_error(KIND, &s, format!("`{atom}` is not a lowercase word or a number")));
                }
                if *atom == SIDE_LEFT || *atom == SIDE_RIGHT {
                    if i == 0 {
                        return Err(id_error(KIND, &s, format!("segment `{segment}` names a side without a part")));
                    }
                    if i + 1 != atoms.len() {
                        return Err(id_error(KIND, &s, format!("side `.{atom}` must be the last atom of segment `{segment}`")));
                    }
                    sides += 1;
                }
            }
        }
        if sides > 1 {
            return Err(id_error(KIND, &s, "a path names its side at most once"));
        }
        Ok(PartId(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// Last segment (`toe.2` for `limb.fore.left/paw/toe.2`).
    pub fn leaf(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// The kind of part this is: its leaf without the side suffix (`eye` for `head/eye.left`,
    /// `lid.upper` for `head/eye.left/lid.upper`). Module schemas list parameters by part kind.
    pub fn kind(&self) -> &str {
        let leaf = self.leaf();
        leaf.strip_suffix(".left").or_else(|| leaf.strip_suffix(".right")).unwrap_or(leaf)
    }

    /// The path prefix one segment up, `None` for a single-segment id. This is the naming
    /// parent; the structural parent is given by relations.
    pub fn path_parent(&self) -> Option<PartId> {
        self.0.rsplit_once('/').map(|(p, _)| PartId(p.to_string()))
    }

    /// Append a segment.
    pub fn child(&self, segment: &str) -> Result<PartId, IdError> {
        PartId::new(format!("{}/{segment}", self.0))
    }

    /// True when `self` is `other` or lies under it in the path hierarchy.
    pub fn is_within(&self, other: &PartId) -> bool {
        self.0 == other.0 || (self.0.starts_with(&other.0) && self.0.as_bytes().get(other.0.len()) == Some(&b'/'))
    }

    pub fn side(&self) -> Side {
        for segment in self.segments() {
            if segment.ends_with(".left") {
                return Side::Left;
            }
            if segment.ends_with(".right") {
                return Side::Right;
            }
        }
        Side::Center
    }

    /// The counterpart on the other side, `None` for centre parts.
    pub fn mirrored(&self) -> Option<PartId> {
        let mut changed = false;
        let segments: Vec<String> = self
            .segments()
            .map(|seg| {
                if let Some(stem) = seg.strip_suffix(".left") {
                    changed = true;
                    format!("{stem}.right")
                } else if let Some(stem) = seg.strip_suffix(".right") {
                    changed = true;
                    format!("{stem}.left")
                } else {
                    seg.to_string()
                }
            })
            .collect();
        changed.then(|| PartId(segments.join("/")))
    }
}

impl TryFrom<String> for PartId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        PartId::new(s)
    }
}
impl TryFrom<&str> for PartId {
    type Error = IdError;
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        PartId::new(s)
    }
}
impl From<PartId> for String {
    fn from(p: PartId) -> String {
        p.0
    }
}
impl fmt::Display for PartId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `"<kind>:<a>-><b>"`: a relation is identified by its kind and its two ends. Part ids cannot
/// contain `:`, `-` or `>`, so the text form parses back unambiguously.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelationId {
    kind: String,
    a: PartId,
    b: PartId,
}

impl RelationId {
    /// `kind` is a relation kind's snake_case name (`attached_to`).
    pub fn new(kind: &str, a: &PartId, b: &PartId) -> Result<RelationId, IdError> {
        if !is_word(kind) {
            return Err(id_error("relation id", kind, "the kind must be a snake_case word"));
        }
        Ok(RelationId { kind: kind.to_string(), a: a.clone(), b: b.clone() })
    }
    pub fn parse(s: &str) -> Result<RelationId, IdError> {
        const KIND: &str = "relation id";
        let (kind, ends) = s.split_once(':').ok_or_else(|| id_error(KIND, s, "expected `<kind>:<a>-><b>`"))?;
        let (a, b) = ends.split_once("->").ok_or_else(|| id_error(KIND, s, "expected `<kind>:<a>-><b>`"))?;
        let a = PartId::new(a).map_err(|e| id_error(KIND, s, e.reason))?;
        let b = PartId::new(b).map_err(|e| id_error(KIND, s, e.reason))?;
        RelationId::new(kind, &a, &b).map_err(|e| id_error(KIND, s, e.reason))
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn a(&self) -> &PartId {
        &self.a
    }
    pub fn b(&self) -> &PartId {
        &self.b
    }
}

impl TryFrom<String> for RelationId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        RelationId::parse(&s)
    }
}
impl From<RelationId> for String {
    fn from(r: RelationId) -> String {
        r.to_string()
    }
}
impl fmt::Display for RelationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}->{}", self.kind, self.a, self.b)
    }
}

/// Number of hex digits kept in hash-derived ids (64 bits).
const HASH_DIGITS: usize = 16;

fn parse_hashed(kind: &'static str, prefix: &str, s: &str) -> Result<String, IdError> {
    let hex = s.strip_prefix(prefix).and_then(|r| r.strip_prefix('-')).ok_or_else(|| id_error(kind, s, format!("expected `{prefix}-<hex>`")))?;
    if hex.len() != HASH_DIGITS || !hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return Err(id_error(kind, s, format!("expected {HASH_DIGITS} lowercase hex digits after `{prefix}-`")));
    }
    Ok(s.to_string())
}

/// Identifier of a design revision: `rev-<16 hex>`, the content hash of
/// `(parent, seq, ops, reason)` (docs/design-ir.md, section 9).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RevisionId(String);

impl RevisionId {
    const PREFIX: &'static str = "rev";
    pub fn parse(s: &str) -> Result<RevisionId, IdError> {
        parse_hashed("revision id", Self::PREFIX, s).map(RevisionId)
    }
    /// Id of the canonical JSON of `content`. Fails only when `content` holds a non-finite number.
    pub fn of<T: Serialize>(content: &T) -> thrum_gen_core::Result<RevisionId> {
        Ok(RevisionId(format!("{}-{}", Self::PREFIX, content_hash(content)?.short(HASH_DIGITS))))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// The design before any revision, as a rollback target: `rev-0000000000000000`. No content
    /// hashes to it in practice, and it never appears as a revision of a log.
    pub fn root() -> RevisionId {
        RevisionId(format!("{}-{}", Self::PREFIX, "0".repeat(HASH_DIGITS)))
    }
    pub fn is_root(&self) -> bool {
        *self == RevisionId::root()
    }
}
impl TryFrom<String> for RevisionId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        RevisionId::parse(&s)
    }
}
impl From<RevisionId> for String {
    fn from(r: RevisionId) -> String {
        r.0
    }
}
impl fmt::Display for RevisionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a finding is about: a part, a relation, or the design as a whole.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    Part(PartId),
    Relation(RelationId),
    Design,
}

impl fmt::Display for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Subject::Part(p) => write!(f, "part {p}"),
            Subject::Relation(r) => write!(f, "relation {r}"),
            Subject::Design => f.write_str("the design"),
        }
    }
}

/// Stable identifier of an issue: `iss-<16 hex>`, the content hash of `(validator id, subject)`,
/// so the same problem keeps its id across regenerations and revisions.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct IssueId(String);

impl IssueId {
    const PREFIX: &'static str = "iss";
    pub fn parse(s: &str) -> Result<IssueId, IdError> {
        parse_hashed("issue id", Self::PREFIX, s).map(IssueId)
    }
    pub fn of(validator: &str, subject: &Subject) -> IssueId {
        // Strings and ids only: canonical hashing cannot meet a non-finite number here.
        let hash = content_hash(&(validator, subject)).expect("a validator id and a subject always hash");
        IssueId(format!("{}-{}", Self::PREFIX, hash.short(HASH_DIGITS)))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for IssueId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        IssueId::parse(&s)
    }
}
impl From<IssueId> for String {
    fn from(r: IssueId) -> String {
        r.0
    }
}
impl fmt::Display for IssueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An impression the design should convey (`juvenile`, `heavy`, ...): an open, validated word.
/// Profiles may define impressions beyond [`Impression::BUILTIN`]; the built-in set is the
/// vocabulary every profile and agent can rely on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Impression(String);

impl Impression {
    pub const BUILTIN: [&'static str; 12] =
        ["curious", "nervous", "playful", "heavy", "fragile", "athletic", "juvenile", "ancient", "elegant", "awkward", "gentle", "bold"];

    pub fn new(s: impl Into<String>) -> Result<Impression, IdError> {
        let s = s.into();
        if !is_word(&s) {
            return Err(id_error("impression", &s, "expected a lowercase word (`[a-z][a-z0-9_]*`)"));
        }
        Ok(Impression(s))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn is_builtin(&self) -> bool {
        Self::BUILTIN.contains(&self.0.as_str())
    }
}
impl TryFrom<String> for Impression {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Impression::new(s)
    }
}
impl From<Impression> for String {
    fn from(i: Impression) -> String {
        i.0
    }
}
impl fmt::Display for Impression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Id of a construction module: `.`-separated words (`vertebrate_limb`, `ear.floppy`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ModuleId(String);

impl ModuleId {
    pub fn new(s: impl Into<String>) -> Result<ModuleId, IdError> {
        let s = s.into();
        if s.is_empty() || !s.split('.').all(is_word) {
            return Err(id_error("module id", &s, "expected `.`-separated lowercase words"));
        }
        Ok(ModuleId(s))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for ModuleId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        ModuleId::new(s)
    }
}
impl From<ModuleId> for String {
    fn from(m: ModuleId) -> String {
        m.0
    }
}
impl fmt::Display for ModuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A pattern over part ids, used by profiles: `/`-separated segments where a segment is `**`
/// (any number of segments, including none) or a glob in which `*` matches any run of characters
/// within the segment. `head/eye.*` matches both eyes; `limb.*/paw` both paws; `**/claw.*` every
/// claw.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PartPattern(String);

impl PartPattern {
    pub fn new(s: impl Into<String>) -> Result<PartPattern, IdError> {
        let s = s.into();
        let ok = !s.is_empty()
            && s.split('/').all(|seg| {
                seg == "**" || (!seg.is_empty() && !seg.contains("**") && seg.chars().all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | '*')))
            });
        if !ok {
            return Err(id_error("part pattern", &s, "expected `/`-separated globs over lowercase words, `*` and `**`"));
        }
        Ok(PartPattern(s))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn matches(&self, part: &PartId) -> bool {
        let pattern: Vec<&str> = self.0.split('/').collect();
        let path: Vec<&str> = part.segments().collect();
        match_segments(&pattern, &path)
    }
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| match_segments(rest, &path[skip..])),
        Some((glob, rest)) => !path.is_empty() && match_glob(glob.as_bytes(), path[0].as_bytes()) && match_segments(rest, &path[1..]),
    }
}

fn match_glob(glob: &[u8], text: &[u8]) -> bool {
    match glob.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|skip| match_glob(rest, &text[skip..])),
        Some((c, rest)) => text.first() == Some(c) && match_glob(rest, &text[1..]),
    }
}

impl TryFrom<String> for PartPattern {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        PartPattern::new(s)
    }
}
impl From<PartPattern> for String {
    fn from(p: PartPattern) -> String {
        p.0
    }
}
impl fmt::Display for PartPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(s: &str) -> PartId {
        PartId::new(s).unwrap()
    }

    #[test]
    fn part_ids_from_the_contract_are_accepted() {
        for s in [
            "body",
            "body/trunk/ribcage",
            "head/cheek.left",
            "head/eye.left/lid.upper",
            "limb.fore.left",
            "limb.fore.left/paw/toe.2",
            "limb.fore.left/paw/claw.2",
            "tail/tip",
            "head/ear.right/root",
        ] {
            assert!(PartId::new(s).is_ok(), "{s} must be a valid part id");
        }
    }

    #[test]
    fn malformed_part_ids_are_rejected_with_the_reason() {
        for (s, why) in [
            ("", "empty"),
            ("Head", "word"),
            ("head//muzzle", "empty segment"),
            ("head/", "empty segment"),
            ("/head", "empty segment"),
            ("2/head", "start with"),
            ("head/eye.left.upper", "last atom"),
            ("left", "side without"),
            ("limb.left/paw.right", "at most once"),
            ("head-muzzle", "word"),
            ("head/eye..left", "word"),
            ("head muzzle", "word"),
        ] {
            let err = PartId::new(s).expect_err(s);
            assert!(err.reason.contains(why), "{s}: expected the reason to mention `{why}`, got `{}`", err.reason);
        }
        let parsed: Result<PartId, _> = serde_json::from_str("\"Body\"");
        assert!(parsed.is_err(), "deserializing validates too");
    }

    #[test]
    fn part_id_navigation_and_sides() {
        let toe = part("limb.fore.left/paw/toe.2");
        assert_eq!(toe.leaf(), "toe.2");
        assert_eq!(toe.path_parent(), Some(part("limb.fore.left/paw")));
        assert_eq!(part("body").path_parent(), None);
        assert_eq!(toe.side(), Side::Left);
        assert_eq!(toe.mirrored(), Some(part("limb.fore.right/paw/toe.2")));
        assert_eq!(part("head/muzzle").mirrored(), None);
        assert!(toe.is_within(&part("limb.fore.left")));
        assert!(!part("limb.fore.leftish").is_within(&part("limb.fore.left")));
        assert!(!part("head2").is_within(&part("head")));
        assert!(part("head") < part("head/muzzle"), "ids order as strings");
    }

    #[test]
    fn relation_ids_round_trip_through_text() {
        let id = RelationId::new("attached_to", &part("head/ear.left"), &part("head")).unwrap();
        assert_eq!(id.to_string(), "attached_to:head/ear.left->head");
        assert_eq!(RelationId::parse(&id.to_string()).unwrap(), id);
        assert!(RelationId::parse("attached_to:head/ear.left").is_err());
        assert!(RelationId::parse("Attached:head->body").is_err());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<RelationId>(&json).unwrap(), id);
    }

    #[test]
    fn issue_ids_are_stable_and_depend_on_validator_and_subject() {
        let s = Subject::Part(part("head/muzzle"));
        let a = IssueId::of("profile.curvature.exponent", &s);
        assert_eq!(a, IssueId::of("profile.curvature.exponent", &s.clone()));
        assert_ne!(a, IssueId::of("profile.curvature.plane", &s));
        assert_ne!(a, IssueId::of("profile.curvature.exponent", &Subject::Part(part("head"))));
        assert!(a.as_str().starts_with("iss-") && a.as_str().len() == 20);
        assert_eq!(IssueId::parse(a.as_str()).unwrap(), a);
        assert!(IssueId::parse("iss-XYZ").is_err());
    }

    #[test]
    fn impressions_and_modules_are_validated_words() {
        assert!(Impression::new("juvenile").unwrap().is_builtin());
        assert!(!Impression::new("sleepy").unwrap().is_builtin());
        assert!(Impression::new("Juvenile").is_err());
        assert!(Impression::new("very-old").is_err());
        assert!(ModuleId::new("ear.floppy").is_ok());
        assert!(ModuleId::new("ear..floppy").is_err());
        assert!(ModuleId::new("").is_err());
    }

    #[test]
    fn part_patterns_match_segments_and_globs() {
        let eyes = PartPattern::new("head/eye.*").unwrap();
        assert!(eyes.matches(&part("head/eye.left")));
        assert!(!eyes.matches(&part("head/eye.left/lid.upper")));
        assert!(!eyes.matches(&part("head/ear.left")));
        let claws = PartPattern::new("**/claw.*").unwrap();
        assert!(claws.matches(&part("limb.fore.left/paw/claw.2")));
        assert!(!claws.matches(&part("limb.fore.left/paw")));
        let paws = PartPattern::new("limb.*/paw").unwrap();
        assert!(paws.matches(&part("limb.hind.right/paw")));
        assert!(PartPattern::new("head/***").is_err());
        assert!(PartPattern::new("Head").is_err());
    }
}
