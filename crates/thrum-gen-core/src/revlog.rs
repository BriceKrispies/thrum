//! The generic append-only revision log shared by motion and deform documents.
//!
//! A document holds a base and a [`RevisionLog`]. Each [`Revision`] records the operations an
//! author wrote (`ops`) and the primitive operations they expanded to when the revision was
//! applied (`expanded`); replay applies only `expanded`, so it never depends on the code that
//! expanded the authored operations. Branch heads name the revision a branch ends at; the
//! effective chain of a branch walks `parent` links from its head to the root, and a revision
//! holding a rollback continues the walk at the rollback's target instead of its parent.
//!
//! Integrity failures are [`OntogenError`]s whose codes start with a prefix the document kind
//! supplies (`motion.`, `deform.`): `<prefix>revision_id`, `revision_seq`, `revision_parent`,
//! `revision_head`, `revision_rollback`, `revision_conflict` and `revision_reason`.
//!
//! Revision ids hash the canonical JSON of the revision's content in the document form of
//! [`canonical_document_bytes`], which writes every `f32` in its shortest form.

use crate::canonical::{canonical_value_bytes, hash_bytes, ContentHash};
use crate::error::{OntogenError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// The branch a new log starts on.
pub const MAIN_BRANCH: &str = "main";

/// Number of hex digits in a revision id.
const ID_DIGITS: usize = 16;

/// `rev-` followed by 16 lowercase hex digits: the leading digits of the content hash of the
/// revision's fields. [`RevisionId::root`] (all zeros) names the base before any revision.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RevisionId(String);

impl RevisionId {
    pub fn parse(s: &str) -> Result<RevisionId> {
        let ok = s.strip_prefix("rev-").is_some_and(|h| h.len() == ID_DIGITS && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        if ok {
            Ok(RevisionId(s.to_string()))
        } else {
            Err(OntogenError::new("revlog.id", format!("`{s}` is not a revision id"))
                .subject(s)
                .hint("a revision id is `rev-` followed by 16 lowercase hex digits"))
        }
    }
    /// The base before any revision, as a rollback target or a branch point.
    pub fn root() -> RevisionId {
        RevisionId(format!("rev-{}", "0".repeat(ID_DIGITS)))
    }
    pub fn is_root(&self) -> bool {
        self.0.bytes().skip(4).all(|b| b == b'0')
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// The id of `content`: the first 16 hex digits of its document content hash.
    pub fn of<T: Serialize>(content: &T) -> Result<RevisionId> {
        Ok(RevisionId(format!("rev-{}", document_content_hash(content)?.short(ID_DIGITS))))
    }
}
impl TryFrom<String> for RevisionId {
    type Error = OntogenError;
    fn try_from(s: String) -> Result<Self> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    Human,
    Agent,
    Tool,
}

/// Who wrote a revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Author {
    pub kind: AuthorKind,
    pub name: String,
}

impl Author {
    pub fn new(kind: AuthorKind, name: &str) -> Author {
        Author { kind, name: name.to_string() }
    }
}

/// What the log needs to know about an operation: whether it is a rollback, and to where.
pub trait RevisionOp {
    /// The revision this operation rolls back to, when it is a rollback.
    fn rollback_target(&self) -> Option<&RevisionId>;
}

/// One recorded revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision<Op> {
    /// Hash of (parent, seq, ops, expanded, reason, author, addresses).
    pub id: RevisionId,
    pub parent: Option<RevisionId>,
    /// The revision's index in the log.
    pub seq: u32,
    pub author: Author,
    /// Why the revision was made; never empty.
    pub reason: String,
    /// Finding or observation ids this revision responds to.
    pub addresses: Vec<String>,
    /// The operations as authored.
    pub ops: Vec<Op>,
    /// The primitive operations `ops` expanded to when the revision was applied.
    pub expanded: Vec<Op>,
}

#[derive(Serialize)]
struct RevisionContent<'a, Op: Serialize> {
    parent: &'a Option<RevisionId>,
    seq: u32,
    ops: &'a [Op],
    expanded: &'a [Op],
    reason: &'a str,
    author: &'a Author,
    addresses: &'a [String],
}

/// The fields of a revision an author supplies; parent, seq and id are filled in by [`append`].
#[derive(Clone, Debug, PartialEq)]
pub struct NewRevision<Op> {
    pub author: Author,
    pub reason: String,
    pub addresses: Vec<String>,
    pub ops: Vec<Op>,
    pub expanded: Vec<Op>,
}

impl<Op: Serialize + RevisionOp> Revision<Op> {
    /// The id the given fields hash to.
    pub fn compute_id(parent: &Option<RevisionId>, seq: u32, new: &NewRevision<Op>) -> Result<RevisionId> {
        RevisionId::of(&RevisionContent {
            parent,
            seq,
            ops: &new.ops,
            expanded: &new.expanded,
            reason: &new.reason,
            author: &new.author,
            addresses: &new.addresses,
        })
    }

    /// A revision with its id computed from its fields.
    pub fn new(parent: Option<RevisionId>, seq: u32, new: NewRevision<Op>) -> Result<Revision<Op>> {
        let id = Self::compute_id(&parent, seq, &new)?;
        Ok(Revision { id, parent, seq, author: new.author, reason: new.reason, addresses: new.addresses, ops: new.ops, expanded: new.expanded })
    }

    /// The id recomputed from the stored fields.
    pub fn recompute_id(&self) -> Result<RevisionId> {
        RevisionId::of(&RevisionContent {
            parent: &self.parent,
            seq: self.seq,
            ops: &self.ops,
            expanded: &self.expanded,
            reason: &self.reason,
            author: &self.author,
            addresses: &self.addresses,
        })
    }

    /// The rollback target of this revision, when its ops hold a rollback.
    pub fn rollback_target(&self) -> Option<&RevisionId> {
        self.ops.iter().find_map(RevisionOp::rollback_target)
    }
}

/// Revisions, branch heads and the active branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionLog<Op> {
    /// Append-only.
    pub revisions: Vec<Revision<Op>>,
    /// Branch name -> head revision. Empty until the first revision or branch.
    pub heads: BTreeMap<String, RevisionId>,
    /// The branch commands use by default.
    pub active: String,
}

impl<Op> Default for RevisionLog<Op> {
    fn default() -> Self {
        RevisionLog { revisions: Vec::new(), heads: BTreeMap::new(), active: MAIN_BRANCH.to_string() }
    }
}

impl<Op> RevisionLog<Op> {
    /// The head of `branch`: `None` for a branch with no revisions yet (the active branch of an
    /// unrevised log, or a branch whose head is the root).
    pub fn head(&self, branch: &str) -> Option<&RevisionId> {
        self.heads.get(branch).filter(|h| !h.is_root())
    }
}

fn err(prefix: &str, rule: &str, message: impl Into<String>) -> OntogenError {
    OntogenError::new(&format!("{prefix}{rule}"), message)
}

/// True when `target` is `from` or reachable from it through `parent` links.
fn reaches<Op>(log: &RevisionLog<Op>, index: &BTreeMap<RevisionId, usize>, target: &RevisionId, from: Option<&RevisionId>) -> bool {
    let mut at = from;
    while let Some(id) = at {
        if id == target {
            return true;
        }
        match index.get(id) {
            Some(&i) => at = log.revisions[i].parent.as_ref(),
            None => return false,
        }
    }
    false
}

/// Check the log's integrity and return each revision's index by id.
///
/// Checks: ids recompute from their fields and are unique, `seq` equals the index, parents name
/// earlier revisions, reasons are not empty, a rollback is the only op of its revision and
/// targets the root or an ancestor of its parent, heads name revisions (or the root), and
/// `active` names a branch once there are heads.
pub fn check_log<Op: Serialize + RevisionOp>(log: &RevisionLog<Op>, prefix: &str) -> Result<BTreeMap<RevisionId, usize>> {
    let mut index: BTreeMap<RevisionId, usize> = BTreeMap::new();
    for (i, rev) in log.revisions.iter().enumerate() {
        if rev.seq as usize != i {
            return Err(err(prefix, "revision_seq", format!("revision `{}` has seq {} at index {i}", rev.id, rev.seq)).subject(rev.id.as_str()));
        }
        let expected = rev
            .recompute_id()
            .map_err(|e| err(prefix, "revision_id", format!("revision `{}` cannot be hashed: {}", rev.id, e.message)).subject(rev.id.as_str()))?;
        if rev.id != expected {
            return Err(err(prefix, "revision_id", format!("revision `{}` hashes to `{expected}`", rev.id))
                .subject(rev.id.as_str())
                .hint("a revision's fields were edited after it was recorded"));
        }
        if rev.id.is_root() || index.contains_key(&rev.id) {
            return Err(err(prefix, "revision_id", format!("revision id `{}` is used twice", rev.id)).subject(rev.id.as_str()));
        }
        if rev.reason.trim().is_empty() {
            return Err(err(prefix, "revision_reason", format!("revision `{}` has no reason", rev.id)).subject(rev.id.as_str()));
        }
        if let Some(parent) = &rev.parent {
            if !index.contains_key(parent) {
                return Err(err(prefix, "revision_parent", format!("revision `{}` names parent `{parent}`, which is not an earlier revision", rev.id))
                    .subject(rev.id.as_str())
                    .subject(parent.as_str()));
            }
        }
        check_rollback(log, &index, &rev.ops, rev.parent.as_ref(), rev.id.as_str(), prefix)?;
        index.insert(rev.id.clone(), i);
    }
    for (name, head) in &log.heads {
        if !head.is_root() && !index.contains_key(head) {
            return Err(err(prefix, "revision_head", format!("branch `{name}` names head `{head}`, which is not a revision"))
                .subject(name.as_str())
                .subject(head.as_str()));
        }
    }
    if !log.heads.is_empty() && !log.heads.contains_key(&log.active) {
        return Err(err(prefix, "revision_head", format!("the active branch `{}` has no head", log.active)).subject(log.active.as_str()));
    }
    Ok(index)
}

fn check_rollback<Op: RevisionOp>(
    log: &RevisionLog<Op>,
    index: &BTreeMap<RevisionId, usize>,
    ops: &[Op],
    parent: Option<&RevisionId>,
    subject: &str,
    prefix: &str,
) -> Result<()> {
    let Some(to) = ops.iter().find_map(RevisionOp::rollback_target) else {
        return Ok(());
    };
    if ops.len() != 1 {
        return Err(err(prefix, "revision_rollback", format!("revision `{subject}` holds a rollback beside other operations"))
            .subject(subject)
            .hint("a rollback must be the only operation of its revision"));
    }
    if !to.is_root() && !reaches(log, index, to, parent) {
        return Err(err(prefix, "revision_rollback", format!("revision `{subject}` rolls back to `{to}`, which is not an ancestor on its branch"))
            .subject(subject)
            .subject(to.as_str()));
    }
    Ok(())
}

/// Indices of the revisions that make up `branch`, oldest first.
///
/// An unrevised log has an empty chain on its active branch. A revision holding a rollback is
/// not itself part of the chain: the walk continues at its target.
pub fn effective_chain<Op: Serialize + RevisionOp>(log: &RevisionLog<Op>, branch: &str, prefix: &str) -> Result<Vec<usize>> {
    let index = check_log(log, prefix)?;
    let head = match log.heads.get(branch) {
        Some(h) => h,
        None if log.heads.is_empty() && branch == log.active => return Ok(Vec::new()),
        None => return Err(err(prefix, "revision_head", format!("no branch `{branch}`")).subject(branch)),
    };
    let mut chain = Vec::new();
    let mut at = (!head.is_root()).then_some(head);
    // Parents and rollback targets are always earlier revisions, so the walk ends; the bound is
    // a guard against a log that passed the checks above but is still malformed.
    let mut steps = 0usize;
    while let Some(id) = at {
        steps += 1;
        let Some(&i) = index.get(id) else {
            return Err(err(prefix, "revision_parent", format!("revision `{id}` is missing")).subject(id.as_str()));
        };
        if steps > log.revisions.len() + 1 {
            return Err(err(prefix, "revision_parent", "the revision chain does not end").subject(id.as_str()));
        }
        let rev = &log.revisions[i];
        match rev.rollback_target() {
            Some(to) => at = (!to.is_root()).then_some(to),
            None => {
                chain.push(i);
                at = rev.parent.as_ref();
            }
        }
    }
    chain.reverse();
    Ok(chain)
}

/// Append a revision to `branch` and move its head. With `expected_head` set, the branch's
/// current head (the root when it has no revisions) must equal it (`revision_conflict`).
pub fn append<Op: Serialize + RevisionOp>(
    log: &mut RevisionLog<Op>,
    branch: &str,
    expected_head: Option<&RevisionId>,
    new: NewRevision<Op>,
    prefix: &str,
) -> Result<RevisionId> {
    let index = check_log(log, prefix)?;
    let current = match log.heads.get(branch) {
        Some(h) => h.clone(),
        None if log.heads.is_empty() && branch == log.active => RevisionId::root(),
        None => return Err(err(prefix, "revision_head", format!("no branch `{branch}`")).subject(branch)),
    };
    if let Some(expected) = expected_head {
        if *expected != current {
            return Err(err(prefix, "revision_conflict", format!("branch `{branch}` is at `{current}`, not `{expected}`"))
                .subject(branch)
                .subject(current.as_str())
                .hint("resolve the branch again and re-form the revision against its current head"));
        }
    }
    if new.reason.trim().is_empty() {
        return Err(err(prefix, "revision_reason", "a revision needs a reason").hint("say why the change is made"));
    }
    let parent = (!current.is_root()).then_some(current);
    check_rollback(log, &index, &new.ops, parent.as_ref(), branch, prefix)?;
    let seq = log.revisions.len() as u32;
    let rev = Revision::new(parent, seq, new)?;
    let id = rev.id.clone();
    log.revisions.push(rev);
    log.heads.insert(branch.to_string(), id.clone());
    Ok(id)
}

fn valid_branch_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-/".contains(&b))
}

/// Add branch `name` with its head at `from` (a revision of the log, or the root).
pub fn branch<Op: Serialize + RevisionOp>(log: &mut RevisionLog<Op>, name: &str, from: &RevisionId, prefix: &str) -> Result<()> {
    let index = check_log(log, prefix)?;
    if !valid_branch_name(name) {
        return Err(err(prefix, "revision_head", format!("`{name}` is not a branch name"))
            .subject(name)
            .hint("branch names use lowercase letters, digits and `_ . - /`"));
    }
    if log.heads.contains_key(name) || (log.heads.is_empty() && name == log.active) {
        return Err(err(prefix, "revision_head", format!("branch `{name}` already exists")).subject(name));
    }
    if !from.is_root() && !index.contains_key(from) {
        return Err(err(prefix, "revision_head", format!("`{from}` is not a revision of this log")).subject(from.as_str()));
    }
    if log.heads.is_empty() {
        let active = log.active.clone();
        log.heads.insert(active, RevisionId::root());
    }
    log.heads.insert(name.to_string(), from.clone());
    Ok(())
}

/// Make `name` the active branch.
pub fn adopt<Op>(log: &mut RevisionLog<Op>, name: &str, prefix: &str) -> Result<()> {
    if log.heads.contains_key(name) || (log.heads.is_empty() && name == log.active) {
        log.active = name.to_string();
        Ok(())
    } else {
        Err(err(prefix, "revision_head", format!("no branch `{name}`")).subject(name))
    }
}

fn normalise_numbers(v: &mut Value) {
    match v {
        Value::Number(n) => {
            if n.is_f64() {
                if let Some(f) = n.as_f64() {
                    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                        *v = Value::from(f as i64);
                    }
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalise_numbers),
        Value::Object(m) => m.values_mut().for_each(normalise_numbers),
        _ => {}
    }
}

/// The JSON value of a document in its canonical number form: each `f32` written in the
/// shortest decimal that reads back as the same `f32` (`0.1`, not `0.10000000149011612`), and
/// every integral number, negative zero included, written as an integer (`0`, `35`).
///
/// [`crate::canonical::canonical_bytes`] widens `f32` to `f64` before printing; documents whose
/// numbers are authored `f32` values use this form instead.
pub fn canonical_document_value<T: Serialize>(v: &T) -> Result<Value> {
    let text = serde_json::to_string(v)?;
    let mut value: Value = serde_json::from_str(&text)?;
    normalise_numbers(&mut value);
    Ok(value)
}

/// Canonical bytes of a document in the number form of [`canonical_document_value`].
pub fn canonical_document_bytes<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    canonical_value_bytes(&canonical_document_value(v)?)
}

/// Content hash of a document in the number form of [`canonical_document_value`].
pub fn document_content_hash<T: Serialize>(v: &T) -> Result<ContentHash> {
    Ok(hash_bytes(&canonical_document_bytes(v)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    enum TestOp {
        Set { v: i32 },
        Rollback { to: RevisionId },
    }
    impl RevisionOp for TestOp {
        fn rollback_target(&self) -> Option<&RevisionId> {
            match self {
                TestOp::Rollback { to } => Some(to),
                TestOp::Set { .. } => None,
            }
        }
    }

    const P: &str = "test.";

    fn new(ops: Vec<TestOp>) -> NewRevision<TestOp> {
        NewRevision { author: Author::new(AuthorKind::Tool, "t"), reason: "r".into(), addresses: vec![], expanded: ops.clone(), ops }
    }
    fn set(v: i32) -> NewRevision<TestOp> {
        new(vec![TestOp::Set { v }])
    }
    fn values(log: &RevisionLog<TestOp>, branch: &str) -> Vec<i32> {
        effective_chain(log, branch, P)
            .unwrap()
            .into_iter()
            .flat_map(|i| log.revisions[i].expanded.clone())
            .map(|op| match op {
                TestOp::Set { v } => v,
                TestOp::Rollback { .. } => -1,
            })
            .collect()
    }

    #[test]
    fn appended_revisions_form_the_chain_in_order() {
        let mut log = RevisionLog::default();
        assert!(effective_chain(&log, MAIN_BRANCH, P).unwrap().is_empty());
        let a = append(&mut log, MAIN_BRANCH, None, set(1), P).unwrap();
        let b = append(&mut log, MAIN_BRANCH, Some(&a), set(2), P).unwrap();
        assert_eq!(values(&log, MAIN_BRANCH), vec![1, 2]);
        assert_eq!(log.revisions[1].parent.as_ref(), Some(&a));
        assert_eq!(log.head(MAIN_BRANCH), Some(&b));
        assert!(b.as_str().starts_with("rev-") && b.as_str().len() == 20);
    }

    #[test]
    fn rollback_continues_the_walk_at_its_target() {
        let mut log = RevisionLog::default();
        let a = append(&mut log, MAIN_BRANCH, None, set(1), P).unwrap();
        append(&mut log, MAIN_BRANCH, None, set(2), P).unwrap();
        append(&mut log, MAIN_BRANCH, None, new(vec![TestOp::Rollback { to: a }]), P).unwrap();
        append(&mut log, MAIN_BRANCH, None, set(3), P).unwrap();
        assert_eq!(values(&log, MAIN_BRANCH), vec![1, 3]);
        append(&mut log, MAIN_BRANCH, None, new(vec![TestOp::Rollback { to: RevisionId::root() }]), P).unwrap();
        assert!(values(&log, MAIN_BRANCH).is_empty());
    }

    #[test]
    fn rollback_rules_are_enforced() {
        let mut log = RevisionLog::default();
        let a = append(&mut log, MAIN_BRANCH, None, set(1), P).unwrap();
        let e = append(&mut log, MAIN_BRANCH, None, new(vec![TestOp::Rollback { to: a.clone() }, TestOp::Set { v: 2 }]), P).unwrap_err();
        assert_eq!(e.code, "test.revision_rollback");
        branch(&mut log, "alt", &RevisionId::root(), P).unwrap();
        let e = append(&mut log, "alt", None, new(vec![TestOp::Rollback { to: a }]), P).unwrap_err();
        assert_eq!(e.code, "test.revision_rollback");
    }

    #[test]
    fn a_stale_expected_head_is_a_conflict_and_changes_nothing() {
        let mut log = RevisionLog::default();
        let a = append(&mut log, MAIN_BRANCH, Some(&RevisionId::root()), set(1), P).unwrap();
        append(&mut log, MAIN_BRANCH, Some(&a), set(2), P).unwrap();
        let before = log.clone();
        let e = append(&mut log, MAIN_BRANCH, Some(&a), set(3), P).unwrap_err();
        assert_eq!(e.code, "test.revision_conflict");
        assert_eq!(log, before);
    }

    #[test]
    fn branches_do_not_see_each_other() {
        let mut log = RevisionLog::default();
        let a = append(&mut log, MAIN_BRANCH, None, set(1), P).unwrap();
        branch(&mut log, "alt", &a, P).unwrap();
        append(&mut log, "alt", None, set(5), P).unwrap();
        append(&mut log, MAIN_BRANCH, None, set(2), P).unwrap();
        assert_eq!(values(&log, MAIN_BRANCH), vec![1, 2]);
        assert_eq!(values(&log, "alt"), vec![1, 5]);
        assert_eq!(branch(&mut log, "alt", &a, P).unwrap_err().code, "test.revision_head");
        adopt(&mut log, "alt", P).unwrap();
        assert_eq!(log.active, "alt");
        assert_eq!(adopt(&mut log, "nope", P).unwrap_err().code, "test.revision_head");
    }

    #[test]
    fn tampered_logs_are_refused_with_the_matching_code() {
        let mut log = RevisionLog::default();
        append(&mut log, MAIN_BRANCH, None, set(1), P).unwrap();
        append(&mut log, MAIN_BRANCH, None, set(2), P).unwrap();

        let mut edited = log.clone();
        edited.revisions[0].ops = vec![TestOp::Set { v: 9 }];
        assert_eq!(check_log(&edited, P).unwrap_err().code, "test.revision_id");

        let mut reseq = log.clone();
        reseq.revisions[1].seq = 5;
        assert_eq!(check_log(&reseq, P).unwrap_err().code, "test.revision_seq");

        let mut swapped = log.clone();
        swapped.revisions.swap(0, 1);
        swapped.revisions[0].seq = 0;
        swapped.revisions[1].seq = 1;
        // Ids no longer recompute after the seq edit, so rebuild them to isolate the parent rule.
        for r in swapped.revisions.iter_mut() {
            r.id = r.recompute_id().unwrap();
        }
        assert_eq!(check_log(&swapped, P).unwrap_err().code, "test.revision_parent");

        let mut headless = log.clone();
        headless.heads.insert(MAIN_BRANCH.into(), RevisionId::parse("rev-00000000000000ff").unwrap());
        assert_eq!(check_log(&headless, P).unwrap_err().code, "test.revision_head");

        let mut inactive = log;
        inactive.active = "other".into();
        assert_eq!(check_log(&inactive, P).unwrap_err().code, "test.revision_head");
    }

    #[test]
    fn revision_ids_parse_strictly() {
        assert!(RevisionId::parse("rev-0123456789abcdef").is_ok());
        assert!(RevisionId::parse("rev-0123456789ABCDEF").is_err());
        assert!(RevisionId::parse("rev-0123").is_err());
        assert!(RevisionId::root().is_root());
        let parsed: std::result::Result<RevisionId, _> = serde_json::from_str("\"bad\"");
        assert!(parsed.is_err());
    }

    #[test]
    fn document_form_writes_shortest_f32_and_plain_zero() {
        assert_eq!(canonical_document_bytes(&0.1f32).unwrap(), b"0.1");
        assert_eq!(canonical_document_bytes(&-0.0f32).unwrap(), b"0");
        assert_eq!(canonical_document_bytes(&vec![1.0f32, 2.5, -6.0]).unwrap(), b"[1,2.5,-6]");
        assert_ne!(crate::canonical::canonical_bytes(&0.1f32).unwrap(), b"0.1");
    }
}
