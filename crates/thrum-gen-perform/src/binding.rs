//! Binding of a performance's names against an articulation (docs/motion-ir.md section 11).

use serde::{Deserialize, Serialize};
use thrum_gen_core::Severity;
use thrum_gen_motion::{Performance, Requirement};
use thrum_gen_rig::{match_channels, Articulation, ControlKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingClass {
    Exact,
    Adapted,
    Degraded,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    SignatureChanged,
    MissingControl,
    MissingComponent,
    MissingLandmark,
    UnreachableTarget,
    AbsoluteUnits,
    RangeExceeded,
    MirrorLost,
    SupportCountChanged,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingIssue {
    pub kind: IssueKind,
    /// The authored element (source, pose key, constraint, dynamic, policy or requirement).
    pub element: String,
    /// The name that did not bind as authored.
    pub name: String,
    pub reason: String,
    pub severity: Severity,
    /// True for an unmet `Requirement`, which makes the binding `invalid`.
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingReport {
    pub class: BindingClass,
    /// The signature and proportion key the performance was authored against, when recorded.
    pub authored_signature: Option<String>,
    pub authored_proportion_key: Option<String>,
    pub signature: String,
    pub proportion_key: String,
    pub issues: Vec<BindingIssue>,
}

impl BindingReport {
    pub fn issues_of(&self, kind: IssueKind) -> impl Iterator<Item = &BindingIssue> {
        self.issues.iter().filter(move |i| i.kind == kind)
    }
}

/// Binds names and collects issues.
pub(crate) struct Binder<'a> {
    pub art: &'a Articulation,
    pub issues: Vec<BindingIssue>,
}

impl<'a> Binder<'a> {
    pub fn new(art: &'a Articulation) -> Binder<'a> {
        Binder { art, issues: Vec::new() }
    }

    fn push(&mut self, kind: IssueKind, element: &str, name: &str, reason: String, severity: Severity) {
        let issue = BindingIssue { kind, element: element.to_string(), name: name.to_string(), reason, severity, required: false };
        if !self.issues.contains(&issue) {
            self.issues.push(issue);
        }
    }

    /// An exact channel id; a missing control or component is an issue.
    pub fn channel(&mut self, element: &str, channel: &str) -> Option<String> {
        if self.art.channel(channel).is_some() {
            return Some(channel.to_string());
        }
        self.missing_channel(element, channel);
        None
    }

    fn missing_channel(&mut self, element: &str, channel: &str) {
        let control = channel.rsplit_once(':').map_or(channel, |(c, _)| c);
        if self.art.control(control).is_some() {
            self.push(IssueKind::MissingComponent, element, channel, format!("control `{control}` has no component named in `{channel}`"), Severity::Warning);
        } else {
            self.push(IssueKind::MissingControl, element, channel, format!("the body has no control `{control}`"), Severity::Warning);
        }
    }

    /// The channels a pattern matches; a pattern that matches nothing is an issue.
    pub fn pattern(&mut self, element: &str, pattern: &str) -> Vec<String> {
        let found = match_channels(self.art, pattern);
        if found.is_empty() {
            if pattern.contains('*') || pattern.starts_with('@') {
                self.push(IssueKind::MissingControl, element, pattern, format!("the pattern `{pattern}` matches no channel"), Severity::Warning);
            } else {
                self.missing_channel(element, pattern);
            }
        }
        found
    }

    /// A control id.
    pub fn control(&mut self, element: &str, id: &str) -> Option<usize> {
        match self.art.controls.iter().position(|c| c.id == id) {
            Some(i) => Some(i),
            None => {
                self.push(IssueKind::MissingControl, element, id, format!("the body has no control `{id}`"), Severity::Warning);
                None
            }
        }
    }

    /// Effector controls named by a selector (`@supports`, an id or an id pattern).
    pub fn effectors(&mut self, element: &str, selector: &str) -> Vec<String> {
        let found: Vec<String> = thrum_gen_rig::match_controls(self.art, selector)
            .into_iter()
            .filter(|id| self.art.control(id).is_some_and(|c| c.kind == ControlKind::Effector))
            .collect();
        if found.is_empty() {
            self.push(IssueKind::MissingControl, element, selector, format!("`{selector}` names no effector"), Severity::Warning);
        }
        found
    }

    /// A landmark name (`bone:<id>` resolves to any bone).
    pub fn landmark(&mut self, element: &str, name: &str) -> bool {
        if self.art.landmarks.contains_key(name) {
            return true;
        }
        self.push(IssueKind::MissingLandmark, element, name, format!("the body has no landmark `{name}`"), Severity::Warning);
        false
    }

    /// A value outside its component's range (informational).
    pub fn range(&mut self, element: &str, channel: &str, value: f32) {
        if let Some((_, k)) = self.art.channel(channel) {
            if value < k.min - 1e-6 || value > k.max + 1e-6 {
                self.push(IssueKind::RangeExceeded, element, channel, format!("{value} lies outside {}..{}", k.min, k.max), Severity::Info);
            }
        }
    }

    /// The requirements of the performance; an unmet one makes the binding invalid.
    pub fn requirements(&mut self, perf: &Performance) {
        for r in &perf.binding.requires {
            let (kind, name, reason) = match r {
                Requirement::Control { id } => {
                    if self.art.control(id).is_some() {
                        continue;
                    }
                    (IssueKind::MissingControl, id.clone(), format!("the performance requires control `{id}`"))
                }
                Requirement::Role { role, min } => {
                    let have = self.art.group(role).len() as u32;
                    if have >= *min {
                        continue;
                    }
                    let kind = if role == "supports" { IssueKind::SupportCountChanged } else { IssueKind::MissingControl };
                    (kind, role.clone(), format!("the performance requires {min} of group `{role}`, the body has {have}"))
                }
            };
            self.issues.push(BindingIssue { kind, element: "binding".into(), name, reason, severity: Severity::Error, required: true });
        }
    }

    /// The report: the class from the signatures and the issues.
    pub fn report(self, perf: &Performance) -> BindingReport {
        let art = self.art;
        let mut issues = self.issues;
        let sig_changed = perf.binding.signature.as_ref().is_some_and(|s| *s != art.signature);
        let prop_changed = perf.binding.proportion_key.as_ref().is_some_and(|p| *p != art.proportion_key);
        if sig_changed {
            issues.insert(
                0,
                BindingIssue {
                    kind: IssueKind::SignatureChanged,
                    element: "binding".into(),
                    name: art.signature.clone(),
                    reason: format!("authored against signature `{}`, the body has `{}`", perf.binding.signature.as_deref().unwrap_or(""), art.signature),
                    severity: Severity::Warning,
                    required: false,
                },
            );
        }
        let class = if issues.iter().any(|i| i.required) {
            BindingClass::Invalid
        } else if sig_changed || issues.iter().any(|i| i.severity >= Severity::Warning) {
            BindingClass::Degraded
        } else if prop_changed {
            BindingClass::Adapted
        } else {
            BindingClass::Exact
        };
        BindingReport {
            class,
            authored_signature: perf.binding.signature.clone(),
            authored_proportion_key: perf.binding.proportion_key.clone(),
            signature: art.signature.clone(),
            proportion_key: art.proportion_key.clone(),
            issues,
        }
    }
}
